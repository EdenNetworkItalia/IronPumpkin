//! The consume event and the conditions of `Stats.ITEM_USED`.

use std::sync::Arc;
use std::sync::atomic::{AtomicUsize, Ordering};

use pumpkin_data::{
    dimension::Dimension, entity::EntityType, item::Item, item_stack::ItemStack,
    statistic::StatisticCategory,
};
use pumpkin_inventory::Inventory;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::java::server::play::{SInteract, SUseItem};
use pumpkin_util::{Hand, math::vector2::Vector2, math::vector3::Vector3};
use tempfile::TempDir;

use super::Player;
use crate::entity::{EntityBase, ai::test_support, r#type::from_type};
use crate::plugin::{
    BoxFuture, Cancellable, EventPriority, EventRwHandler,
    api::events::player::player_item_consume::PlayerItemConsumeEvent,
};
use crate::server::Server;
use crate::world::World;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const POS: Vector3<f64> = Vector3::new(8.5, 64.0, 8.5);

struct Scene {
    _folder: TempDir,
    server: Arc<Server>,
    world: Arc<World>,
    player: Arc<Player>,
    _peer: tokio::io::DuplexStream,
}

async fn scene(name: &str) -> Result<Scene, Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    world.level.loaded_chunks.insert(
        Vector2::new(0, 0),
        pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
    );
    let (player, peer) = test_support::java_sound_recipient(&server, &world, name)?;
    player.set_client_loaded(true);
    player.get_entity().set_pos(POS);
    Ok(Scene {
        _folder: folder,
        server,
        world,
        player,
        _peer: peer,
    })
}

impl Scene {
    fn spawn(&self, entity_type: &'static EntityType, offset: f64) -> Arc<dyn EntityBase> {
        let entity = from_type(
            entity_type,
            POS + Vector3::new(0.0, 0.0, offset),
            &self.world,
            uuid::Uuid::new_v4(),
        );
        assert!(self.world.spawn_entity(entity.clone()));
        entity
    }

    fn used(&self, item: &Item) -> i32 {
        self.player
            .get_stat(StatisticCategory::Used, i32::from(item.id))
    }

    fn use_item(&self) {
        let packet = SUseItem {
            hand: VarInt(0),
            sequence: VarInt(1),
            yaw: 0.0,
            pitch: 0.0,
        };
        self.player
            .client
            .java()
            .expect("a Java client")
            .handle_use_item(&self.player, &packet, &self.server);
    }

    fn tick(&self) {
        self.player
            .living_entity
            .tick(self.player.as_ref(), &self.server);
    }
}

/// Counts the consume events and runs `on_event` on each.
struct Consumes {
    count: AtomicUsize,
    on_event: fn(&mut PlayerItemConsumeEvent),
}

impl EventRwHandler<PlayerItemConsumeEvent> for Consumes {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerItemConsumeEvent,
    ) -> BoxFuture<'a, ()> {
        self.count.fetch_add(1, Ordering::Relaxed);
        (self.on_event)(event);
        Box::pin(async {})
    }
}

fn consumes(server: &Server, on_event: fn(&mut PlayerItemConsumeEvent)) -> Arc<Consumes> {
    let handler = Arc::new(Consumes {
        count: AtomicUsize::new(0),
        on_event,
    });
    server
        .plugin_manager
        .register_blocking::<PlayerItemConsumeEvent, _>(
            handler.clone(),
            EventPriority::Normal,
            None,
        );
    handler
}

fn count(handler: &Consumes) -> usize {
    handler.count.load(Ordering::Relaxed)
}

/// A hungry player with 3 bread in the hand that starts to eat.
fn eat_bread(scene: &Scene) {
    scene.player.hunger_manager.set_level(10);
    scene
        .player
        .inventory()
        .set_stack(0, ItemStack::new(3, &Item::BREAD));
    scene.use_item();
    assert!(
        scene
            .player
            .living_entity
            .item_use_time
            .load(Ordering::Relaxed)
            > 1,
        "the player does not eat"
    );
}

fn bread_and_food(scene: &Scene) -> (u8, u8) {
    (
        scene.player.inventory().held_item().item_count,
        scene.player.hunger_manager.level.load(),
    )
}

/// `NeoForge` `LivingEntityUseItemEvent.Finish`: a use that finishes nothing fires nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_thrown_snowball_fires_no_consume_event() -> TestResult {
    let scene = scene("Thrower").await?;
    let events = consumes(&scene.server, |_| {});
    scene
        .player
        .inventory()
        .set_stack(0, ItemStack::new(3, &Item::SNOWBALL));

    scene.use_item();

    assert_eq!(scene.player.inventory().held_item().item_count, 2);
    assert_eq!(count(&events), 0);
    scene.server.shutdown().await;
    Ok(())
}

/// Vanilla `LivingEntity.completeUsingItem`: the event comes with the last tick of the use.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn eating_fires_the_consume_event_once_at_the_finish() -> TestResult {
    let scene = scene("Eater").await?;
    let events = consumes(&scene.server, |_| {});
    eat_bread(&scene);
    let ticks = scene
        .player
        .living_entity
        .item_use_time
        .load(Ordering::Relaxed);

    for _ in 1..ticks {
        scene.tick();
    }
    assert_eq!((count(&events), bread_and_food(&scene)), (0, (3, 10)));

    scene.tick();

    assert_eq!((count(&events), bread_and_food(&scene)), (1, (2, 15)));
    assert_eq!(scene.used(&Item::BREAD), 1);
    scene.server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_released_use_fires_no_consume_event() -> TestResult {
    let scene = scene("Releaser").await?;
    let events = consumes(&scene.server, |_| {});
    eat_bread(&scene);
    scene.tick();

    scene.player.release_using_item();

    assert_eq!((count(&events), bread_and_food(&scene)), (0, (3, 10)));
    scene.server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_consume_changes_nothing_and_ends_the_use() -> TestResult {
    let scene = scene("Refused").await?;
    let events = consumes(&scene.server, |event| event.set_cancelled(true));
    eat_bread(&scene);
    scene
        .player
        .living_entity
        .item_use_time
        .store(1, Ordering::Relaxed);

    scene.tick();

    assert_eq!((count(&events), bread_and_food(&scene)), (1, (3, 10)));
    assert_eq!(scene.used(&Item::BREAD), 0);
    assert_eq!(
        scene
            .player
            .living_entity
            .item_use_time
            .load(Ordering::Relaxed),
        0
    );
    scene.server.shutdown().await;
    Ok(())
}

/// The handler moves the bread out of the hand: nothing is consumed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_consume_handler_that_moves_the_stack_makes_no_copy() -> TestResult {
    let scene = scene("Mover").await?;
    let events = consumes(&scene.server, |event| {
        let inventory = event.player.inventory();
        let stack = inventory.remove_stack(0);
        inventory.set_stack(20, stack);
    });
    eat_bread(&scene);
    scene
        .player
        .living_entity
        .item_use_time
        .store(1, Ordering::Relaxed);

    scene.tick();

    let inventory = scene.player.inventory();
    assert_eq!(count(&events), 1);
    assert!(inventory.get_stack(0).is_empty());
    assert_eq!(inventory.get_stack(20).item_count, 3);
    assert_eq!(scene.player.hunger_manager.level.load(), 10);
    scene.server.shutdown().await;
    Ok(())
}

fn interact(scene: &Scene, target: &Arc<dyn EntityBase>) {
    let packet = SInteract {
        entity_id: VarInt(target.get_entity().entity_id),
        r#type: VarInt(0),
        target_position: None,
        hand: Some(VarInt(0)),
        sneaking: false,
    };
    scene
        .player
        .client
        .java()
        .expect("a Java client")
        .handle_interact(&scene.player, &packet, &scene.server);
}

/// Vanilla `Player.interactOn` and `DyeItem.interactLivingEntity` award no `ITEM_USED`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dyed_sheep_counts_no_use_of_the_dye() -> TestResult {
    let scene = scene("Dyer").await?;
    let sheep = scene.spawn(&EntityType::SHEEP, 1.0);
    scene
        .player
        .inventory()
        .set_stack(0, ItemStack::new(3, &Item::RED_DYE));

    interact(&scene, &sheep);

    assert_eq!(
        scene
            .player
            .inventory()
            .get_stack_in_hand(Hand::Right)
            .item_count,
        2,
        "the sheep was not dyed"
    );
    assert_eq!(scene.used(&Item::RED_DYE), 0);
    scene.server.shutdown().await;
    Ok(())
}

/// Attacks `target` with one `item` in the hand. Returns the uses of the item.
fn uses_after_attack(scene: &Scene, item: &'static Item, target: &Arc<dyn EntityBase>) -> i32 {
    scene
        .player
        .inventory()
        .set_stack(0, ItemStack::new(1, item));
    scene.player.attack(target);
    scene.used(item)
}

/// Vanilla `ItemStack.hurtEnemy`: only an item with the `WEAPON` component, only on a
/// `LivingEntity`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn only_a_weapon_hit_on_a_living_entity_counts_a_use() -> TestResult {
    let scene = scene("Fighter").await?;
    let cow = scene.spawn(&EntityType::COW, 1.0);
    let crystal = scene.spawn(&EntityType::END_CRYSTAL, 2.0);
    let health = cow.get_living_entity().map(|cow| cow.health.load());

    assert_eq!(uses_after_attack(&scene, &Item::IRON_SWORD, &cow), 1);
    assert!(cow.get_living_entity().map(|cow| cow.health.load()) < health);
    assert_eq!(uses_after_attack(&scene, &Item::DIAMOND_SWORD, &crystal), 0);
    assert!(crystal.get_entity().is_removed(), "the crystal was not hit");
    let pig = scene.spawn(&EntityType::PIG, 3.0);
    assert_eq!(uses_after_attack(&scene, &Item::STICK, &pig), 0);
    scene.server.shutdown().await;
    Ok(())
}

/// Vanilla `Player.stabAttack` goes through `itemAttackInteraction`, so a spear stab counts.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spear_stab_counts_a_use() -> TestResult {
    let scene = scene("Spearman").await?;
    let cow = scene.spawn(&EntityType::COW, 3.0);
    // The player looks level, over a cow that stands on the same ground.
    cow.get_entity().set_pos(POS + Vector3::new(0.0, 0.5, 3.0));
    let spear = ItemStack::new(1, &Item::IRON_SPEAR);
    scene.player.inventory().set_stack(0, spear.clone());
    scene
        .player
        .last_attacked_ticks
        .store(100, Ordering::Release);
    let health = cow.get_living_entity().map(|cow| cow.health.load());

    scene
        .server
        .item_registry
        .on_spear_jab(&spear, &scene.player);

    assert!(cow.get_living_entity().map(|cow| cow.health.load()) < health);
    assert_eq!(scene.used(&Item::IRON_SPEAR), 1);
    scene.server.shutdown().await;
    Ok(())
}
