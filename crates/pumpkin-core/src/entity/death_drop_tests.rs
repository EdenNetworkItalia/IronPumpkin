//! Death drops of players and mobs against vanilla `dropAllDeathLoot`.

use std::sync::{Arc, Mutex, PoisonError};
use std::time::Duration;

use pumpkin_data::{
    Block, damage::DamageType, data_component_impl::EquipmentSlot, dimension::Dimension,
    entity::EntityType, item::Item, item_stack::ItemStack, statistic::StatisticCategory,
};
use pumpkin_inventory::{
    Inventory,
    crafting::crafting_screen_handler::CraftingTableScreenHandler,
    generic_container_screen_handler::create_generic_9x3,
    player::player_inventory::PlayerInventory,
    screen_handler::{InventoryPlayer, ScreenHandler, ScreenHandlerFactory, SharedScreenHandler},
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::{
    GameMode,
    math::{position::BlockPos, vector2::Vector2, vector3::Vector3},
    text::TextComponent,
};
use tempfile::TempDir;

use crate::block::entities::chest::ChestBlockEntity;
use crate::entity::{
    Entity, EntityBase,
    ai::test_support,
    experience_orb::ExperienceOrbEntity,
    mob::{Mob, MobEntity, enderman::EndermanEntity, pillager::PillagerEntity},
    player::Player,
    r#type::from_type,
};
use crate::plugin::{
    BoxFuture, Cancellable, EventPriority, EventRwHandler, Payload,
    api::events::{
        block::sculk_bloom::SculkBloomEvent,
        entity::entity_death::PlayerDeathEvent,
        living::{LivingDropsEvent, LivingExperienceDropEvent},
        player::{
            player_change_world::PlayerChangeWorldEvent, player_teleport::PlayerTeleportEvent,
        },
    },
};
use crate::server::Server;
use crate::world::{BlockFlags, World};

type TestResult = Result<(), Box<dyn std::error::Error>>;

const POS: Vector3<f64> = Vector3::new(8.5, 64.0, 8.5);

struct Scene {
    _folder: TempDir,
    server: Arc<Server>,
    world: Arc<World>,
}

/// An item on the ground: item id, count, position and velocity.
type Dropped = (u16, u8, Vector3<f64>, Vector3<f64>);

async fn scene() -> Result<Scene, Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    world.level.loaded_chunks.insert(
        Vector2::new(0, 0),
        pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
    );
    Ok(Scene {
        _folder: folder,
        server,
        world,
    })
}

impl Scene {
    fn player(
        &self,
        name: &str,
    ) -> Result<(Arc<Player>, tokio::io::DuplexStream), Box<dyn std::error::Error>> {
        let (player, peer) = test_support::java_sound_recipient(&self.server, &self.world, name)?;
        player.set_client_loaded(true);
        player.get_entity().set_pos(POS);
        Ok((player, peer))
    }

    fn spawn(&self, entity_type: &'static EntityType) -> Arc<dyn EntityBase> {
        let entity = from_type(entity_type, POS, &self.world, uuid::Uuid::new_v4());
        assert!(self.world.spawn_entity(entity.clone()));
        entity
    }

    fn game_rules(&self, change: impl FnOnce(&mut pumpkin_world::world_info::LevelData)) {
        let mut data = (**self.world.level_info.load()).clone();
        change(&mut data);
        self.world.level_info.store(Arc::new(data));
    }

    fn items(&self) -> Vec<Dropped> {
        let mut items: Vec<_> = self
            .world
            .entities
            .load()
            .iter()
            .filter_map(|entity| {
                let item = entity.get_item_entity()?;
                let stack = item
                    .get_item_stack()
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                let entity = entity.get_entity();
                Some((
                    stack.item.id,
                    stack.item_count,
                    entity.pos.load(),
                    entity.velocity.load(),
                ))
            })
            .collect();
        items.sort_unstable_by_key(|item| (item.0, item.1));
        items
    }

    fn item_counts(&self) -> Vec<(u16, u8)> {
        self.items()
            .into_iter()
            .map(|item| (item.0, item.1))
            .collect()
    }

    fn experience_orbs(&self) -> usize {
        self.world
            .entities
            .load()
            .iter()
            .filter(|entity| entity.cast_any().is::<ExperienceOrbEntity>())
            .count()
    }

    fn dropped_experience(&self) -> u32 {
        self.world
            .entities
            .load()
            .iter()
            .filter_map(|entity| entity.cast_any().downcast_ref::<ExperienceOrbEntity>())
            .map(ExperienceOrbEntity::experience_amount)
            .sum()
    }

    async fn respawn(&self, player: &Arc<Player>) {
        let _ = tokio::time::timeout(
            Duration::from_secs(10),
            self.world.respawn_player(player, false),
        )
        .await;
    }

    fn on<E: Payload + Send + Sync + 'static>(
        &self,
        handler: impl Fn(&mut E) + Send + Sync + 'static,
    ) {
        self.server.plugin_manager.register_blocking::<E, _>(
            Arc::new(Handler(Box::new(handler))),
            EventPriority::Normal,
            None,
        );
    }
}

struct Handler<E>(Box<dyn Fn(&mut E) + Send + Sync>);

impl<E: Payload + Send + Sync + 'static> EventRwHandler<E> for Handler<E> {
    fn handle<'a>(&'a self, _server: &'a Arc<Server>, event: &'a mut E) -> BoxFuture<'a, ()> {
        (self.0)(event);
        Box::pin(async {})
    }
}

/// 5 diamonds in the hand, a helmet on and 10 levels.
fn equip(player: &Player) {
    player
        .inventory()
        .set_stack(0, ItemStack::new(5, &Item::DIAMOND));
    player
        .inventory()
        .entity_equipment
        .lock()
        .unwrap()
        .put(&EquipmentSlot::HEAD, ItemStack::new(1, &Item::IRON_HELMET));
    player.set_experience(10, 0.0, 0);
}

fn equipped() -> Vec<(u16, u8)> {
    let mut items = vec![(Item::DIAMOND.id, 5), (Item::IRON_HELMET.id, 1)];
    items.sort_unstable();
    items
}

fn carried(player: &Player) -> Vec<(u16, u8)> {
    let inventory = player.inventory();
    let mut items: Vec<_> = inventory
        .main_inventory
        .read()
        .unwrap_or_else(PoisonError::into_inner)
        .iter()
        .filter(|stack| !stack.is_empty())
        .map(|stack| (stack.item.id, stack.item_count))
        .collect();
    items.extend(
        inventory
            .entity_equipment
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .equipment
            .values()
            .filter(|stack| !stack.is_empty())
            .map(|stack| (stack.item.id, stack.item_count)),
    );
    items.sort_unstable();
    items
}

fn levels(player: &Player) -> i32 {
    player
        .experience_level
        .load(std::sync::atomic::Ordering::Relaxed)
}

/// Vanilla `LivingEntity.createItemStackToDrop(stack, true, false)`: at the eyes minus 0.3, a
/// pickup delay of 40, a random horizontal velocity up to 0.5 and 0.2 up, and no statistic.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_death_throws_the_stacks_from_the_eyes() -> TestResult {
    for listens in [false, true] {
        let scene = scene().await?;
        let listed = Arc::new(Mutex::new(Vec::new()));
        if listens {
            let listed = listed.clone();
            scene.on::<LivingDropsEvent>(move |event| {
                let mut listed = listed.lock().unwrap();
                listed.extend(event.drops.iter().map(|drop| {
                    (
                        drop.stack.item.id,
                        drop.stack.item_count,
                        drop.position,
                        drop.velocity,
                    )
                }));
                listed.sort_unstable_by_key(|item: &Dropped| (item.0, item.1));
            });
        }
        let (player, _peer) = scene.player("Mortal")?;
        equip(&player);
        let eyes = POS.y + player.get_entity().get_eye_height() - 0.3;

        player.kill();

        let items = scene.items();
        assert_eq!(scene.item_counts(), equipped(), "listens: {listens}");
        for (_, _, position, velocity) in &items {
            assert_eq!((position.x, position.z), (POS.x, POS.z));
            assert!((position.y - eyes).abs() < 1e-6, "{position:?}");
            assert!((velocity.y - 0.2).abs() < 1e-6, "{velocity:?}");
            assert!(velocity.x.hypot(velocity.z) <= 0.5 + 1e-6, "{velocity:?}");
        }
        for entity in scene.world.entities.load().iter() {
            if let Some(item) = entity.clone().get_item_entity() {
                assert_eq!(item.get_pickup_delay(), 40, "listens: {listens}");
            }
        }
        for item in [&Item::DIAMOND, &Item::IRON_HELMET] {
            let dropped = player.get_stat(StatisticCategory::Dropped, i32::from(item.id));
            assert_eq!(dropped, 0, "listens: {listens}");
        }
        if listens {
            assert_eq!(*listed.lock().unwrap(), items);
        }
        scene.server.shutdown().await;
    }
    Ok(())
}

/// Vanilla `ServerPlayer.die` and `restoreFrom`: a spectator drops nothing and keeps its
/// inventory and experience.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_spectator_keeps_its_items_through_death_and_respawn() -> TestResult {
    let scene = scene().await?;
    let (player, _peer) = scene.player("Ghost")?;
    player.gamemode.store(GameMode::Spectator);
    equip(&player);

    player.kill();

    assert!(player.living_entity.health.load() <= 0.0);
    assert_eq!((scene.items(), scene.experience_orbs()), (Vec::new(), 0));
    scene.respawn(&player).await;
    assert_eq!(carried(&player), equipped());
    assert_eq!(levels(&player), 10);
    scene.server.shutdown().await;
    Ok(())
}

/// A handler of `PlayerDeathEvent` sets `keep_inventory` against the game rule `rule`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_death_event_decides_what_the_player_keeps() -> TestResult {
    for rule in [false, true] {
        let scene = scene().await?;
        scene.game_rules(|data| data.game_rules.keep_inventory = rule);
        let seen = Arc::new(Mutex::new(None));
        let sink = seen.clone();
        scene.on::<PlayerDeathEvent>(move |event| {
            *sink.lock().unwrap() = Some(event.keep_inventory);
            event.keep_inventory = !rule;
        });
        let (player, _peer) = scene.player("Decided")?;
        equip(&player);

        player.kill();

        assert_eq!(*seen.lock().unwrap(), Some(rule));
        let keeps = !rule;
        let dropped = if keeps { Vec::new() } else { equipped() };
        assert_eq!(scene.item_counts(), dropped, "rule: {rule}");
        assert_eq!(scene.experience_orbs() == 0, keeps, "rule: {rule}");
        scene.respawn(&player).await;
        let kept = if keeps { equipped() } else { Vec::new() };
        assert_eq!(carried(&player), kept, "rule: {rule}");
        assert_eq!(levels(&player), if keeps { 10 } else { 0 }, "rule: {rule}");
        scene.server.shutdown().await;
    }
    Ok(())
}

/// The orbs have the `dropped_exp` that the event has after all handlers. A value that no handler
/// changed follows the player and `keep_inventory` after the handlers.
/// A player drops experience without a player hit and with `mob_drops` off, as in vanilla.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_death_event_decides_the_dropped_experience() -> TestResult {
    type Handle = fn(&mut PlayerDeathEvent);
    let cases: [(&str, bool, &[Handle], u32); 7] = [
        ("unchanged", false, &[|_| {}], 70),
        ("set", false, &[|event| event.dropped_exp = 33], 33),
        (
            "two handlers",
            false,
            &[
                |event| event.dropped_exp += 5,
                |event| event.dropped_exp += 7,
            ],
            82,
        ),
        ("none", false, &[|event| event.dropped_exp = 0], 0),
        ("negative", false, &[|event| event.dropped_exp = -5], 0),
        (
            "rule dropped",
            true,
            &[|event| event.keep_inventory = false],
            70,
        ),
        (
            "levels taken",
            false,
            &[|event| event.player.set_experience(0, 0.0, 0)],
            0,
        ),
    ];
    for (case, rule, handlers, expected) in cases {
        let scene = scene().await?;
        scene.game_rules(|data| {
            data.game_rules.keep_inventory = rule;
            data.game_rules.mob_drops = false;
        });
        let initial = Arc::new(Mutex::new(Vec::new()));
        let sink = initial.clone();
        scene.on::<PlayerDeathEvent>(move |event| sink.lock().unwrap().push(event.dropped_exp));
        for handler in handlers {
            scene.on::<PlayerDeathEvent>(*handler);
        }
        let drop_events = Arc::new(Mutex::new(Vec::new()));
        let sink = drop_events.clone();
        scene.on::<LivingExperienceDropEvent>(move |event| {
            sink.lock().unwrap().push(event.dropped_experience);
        });
        let (player, _peer) = scene.player("Rewarded")?;
        equip(&player);

        player.kill();

        let before = if rule { 0 } else { 70 };
        assert_eq!(*initial.lock().unwrap(), [before], "{case}");
        let amount = i32::try_from(expected)?;
        assert_eq!(*drop_events.lock().unwrap(), [amount], "{case}");
        assert_eq!(scene.dropped_experience(), expected, "{case}");
        scene.respawn(&player).await;
        assert_eq!(levels(&player), 0, "{case}");
        scene.server.shutdown().await;
    }
    Ok(())
}

/// A player that keeps its levels drops no experience, whatever `dropped_exp` says, so no
/// experience exists twice.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_that_keeps_its_levels_drops_no_experience() -> TestResult {
    for (case, rule, spectator) in [
        ("game rule", true, false),
        ("handler", false, false),
        ("spectator", false, true),
    ] {
        let scene = scene().await?;
        scene.game_rules(|data| data.game_rules.keep_inventory = rule);
        scene.on::<PlayerDeathEvent>(move |event| {
            event.keep_inventory |= !spectator;
            event.dropped_exp = 33;
        });
        let (player, _peer) = scene.player("Keeper")?;
        equip(&player);
        if spectator {
            player.gamemode.store(GameMode::Spectator);
        }

        player.kill();

        assert_eq!(scene.dropped_experience(), 0, "{case}");
        scene.respawn(&player).await;
        assert_eq!(levels(&player), 10, "{case}");
        scene.server.shutdown().await;
    }
    Ok(())
}

/// A sculk catalyst takes the experience of a death in place of the orbs, and none that the player
/// keeps.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_sculk_catalyst_takes_no_experience_that_the_player_keeps() -> TestResult {
    for keeps in [false, true] {
        let scene = scene().await?;
        scene.game_rules(|data| data.game_rules.keep_inventory = false);
        scene.world.set_block_state(
            &BlockPos::new(8, 62, 8),
            Block::SCULK_CATALYST.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        scene.on::<PlayerDeathEvent>(move |event| event.keep_inventory = keeps);
        let charges = Arc::new(Mutex::new(Vec::new()));
        let sink = charges.clone();
        scene.on::<SculkBloomEvent>(move |event| sink.lock().unwrap().push(event.charge));
        let (player, _peer) = scene.player("Absorbed")?;
        equip(&player);

        player.kill();

        let expected: &[i32] = if keeps { &[] } else { &[70] };
        assert_eq!(*charges.lock().unwrap(), expected, "{keeps}");
        assert_eq!(scene.dropped_experience(), 0, "{keeps}");
        scene.respawn(&player).await;
        assert_eq!(levels(&player), if keeps { 10 } else { 0 }, "{keeps}");
        scene.server.shutdown().await;
    }
    Ok(())
}

/// Vanilla `ServerPlayer.restoreFrom` with `restoreAll`: a player that did not die keeps
/// everything.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_respawn_of_a_living_player_keeps_its_items_and_experience() -> TestResult {
    let scene = scene().await?;
    scene.game_rules(|data| data.game_rules.keep_inventory = false);
    let (player, _peer) = scene.player("Returns")?;
    equip(&player);

    let _ = tokio::time::timeout(
        Duration::from_secs(10),
        scene.world.respawn_player(&player, true),
    )
    .await;

    assert_eq!(carried(&player), equipped());
    assert_eq!(levels(&player), 10);
    scene.server.shutdown().await;
    Ok(())
}

/// A dead player leaves and joins again: the respawn still follows the decision of its death.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dead_player_that_joins_again_respawns_with_what_its_death_kept() -> TestResult {
    for rule in [false, true] {
        let scene = scene().await?;
        scene.game_rules(|data| data.game_rules.keep_inventory = rule);
        scene.on::<PlayerDeathEvent>(move |event| event.keep_inventory = !rule);
        let (player, _peer) = scene.player("Leaver")?;
        equip(&player);
        player.kill();
        let mut saved = NbtCompound::new();
        EntityBase::write_nbt(player.as_ref(), &mut saved);

        let (joined, _peer) = scene.player("Leaver2")?;
        EntityBase::read_nbt_non_mut(joined.as_ref(), &saved);
        assert!(joined.living_entity.health.load() <= 0.0);
        scene.respawn(&joined).await;

        let kept = if rule { Vec::new() } else { equipped() };
        assert_eq!(carried(&joined), kept, "rule: {rule}");
        assert_eq!(levels(&joined), if rule { 0 } else { 10 }, "rule: {rule}");
        scene.server.shutdown().await;
    }
    Ok(())
}

/// A leave can cut a death short after its decision, so the file of a living player can have one.
/// It belongs to no death.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_living_player_reads_no_death_decision() -> TestResult {
    let scene = scene().await?;
    scene.game_rules(|data| data.game_rules.keep_inventory = true);
    let (player, _peer) = scene.player("Cut")?;
    equip(&player);
    player.death_keeps_inventory.store(Some(false));
    let mut saved = NbtCompound::new();
    EntityBase::write_nbt(player.as_ref(), &mut saved);

    let (joined, _peer) = scene.player("Cut2")?;
    EntityBase::read_nbt_non_mut(joined.as_ref(), &saved);
    scene.respawn(&joined).await;

    assert_eq!(carried(&joined), equipped());
    assert_eq!(levels(&joined), 10);
    scene.server.shutdown().await;
    Ok(())
}

/// A cancelled `PlayerDeathEvent` drops nothing, so no experience either.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_death_event_drops_nothing() -> TestResult {
    let scene = scene().await?;
    scene.on::<PlayerDeathEvent>(|event| {
        event.dropped_exp = 33;
        event.set_cancelled(true);
    });
    let (player, _peer) = scene.player("Saved")?;
    equip(&player);

    player.kill();

    assert_eq!((scene.items(), scene.experience_orbs()), (Vec::new(), 0));
    assert_eq!(carried(&player), equipped());
    scene.server.shutdown().await;
    Ok(())
}

fn kill_mob(mob: &Arc<dyn EntityBase>) {
    let Some(living) = mob.get_living_entity() else {
        panic!("not a living entity");
    };
    living.damage(mob.as_ref(), 1000.0, DamageType::OUT_OF_WORLD);
}

/// Vanilla `Pillager` drops nothing of its inventory.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_pillager_drops_nothing_of_its_inventory() -> TestResult {
    let scene = scene().await?;
    let pillager = scene.spawn(&EntityType::PILLAGER);
    let Some(inner) = pillager.cast_any().downcast_ref::<PillagerEntity>() else {
        panic!("not a pillager");
    };
    assert!(
        inner
            .add_to_inventory(ItemStack::new(7, &Item::ARROW))
            .is_none()
    );

    kill_mob(&pillager);

    assert!(
        scene
            .item_counts()
            .iter()
            .all(|(item, _)| *item != Item::ARROW.id)
    );
    scene.server.shutdown().await;
    Ok(())
}

/// A killer whose `killedEntity` refuses every kill.
struct Refuses(MobEntity);

impl Mob for Refuses {
    fn get_mob_entity(&self) -> &MobEntity {
        &self.0
    }

    fn killed_entity(&self, _killed: &dyn EntityBase) -> bool {
        false
    }
}

/// Vanilla `Enderman.dropCustomDeathLoot` runs inside `dropAllDeathLoot`, which a refused kill
/// skips.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_enderman_drops_its_block_only_with_its_death_loot() -> TestResult {
    for refused in [false, true] {
        let scene = scene().await?;
        let enderman = scene.spawn(&EntityType::ENDERMAN);
        let Some(inner) = enderman.cast_any().downcast_ref::<EndermanEntity>() else {
            panic!("not an enderman");
        };
        inner.set_carried_block(Some(Block::GRASS_BLOCK.default_state.id));
        let killer: Arc<dyn EntityBase> = Arc::new(Refuses(MobEntity::new(Entity::new(
            scene.world.clone(),
            POS,
            &EntityType::ZOMBIE,
        ))));
        let killer = refused.then_some(killer.as_ref());

        let Some(living) = enderman.get_living_entity() else {
            panic!("not a living entity");
        };
        living.on_death(DamageType::MOB_ATTACK, killer, killer);

        let dropped = scene
            .item_counts()
            .into_iter()
            .filter(|(item, _)| *item == Item::GRASS_BLOCK.id)
            .count();
        assert_eq!(dropped, usize::from(!refused), "refused: {refused}");
        scene.server.shutdown().await;
    }
    Ok(())
}

/// Vanilla `CopperGolem.dropEquipment` drops the preserved equipment at every death.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_copper_golem_drops_its_preserved_item_once() -> TestResult {
    for mob_drops in [false, true] {
        let scene = scene().await?;
        scene.game_rules(|data| data.game_rules.mob_drops = mob_drops);
        let golem = scene.spawn(&EntityType::COPPER_GOLEM);
        let Some(mob) = golem.get_mob() else {
            panic!("not a mob");
        };
        let mob = mob.get_mob_entity();
        mob.set_item_slot(&EquipmentSlot::MAIN_HAND, ItemStack::new(3, &Item::DIAMOND));
        mob.set_guaranteed_drop(&EquipmentSlot::MAIN_HAND);

        kill_mob(&golem);

        let diamonds: Vec<_> = scene
            .item_counts()
            .into_iter()
            .filter(|(item, _)| *item == Item::DIAMOND.id)
            .collect();
        assert_eq!(diamonds, [(Item::DIAMOND.id, 3)], "mob_drops: {mob_drops}");
        scene.server.shutdown().await;
    }
    Ok(())
}

/// The first slot of the crafting grid, in the inventory screen and in a crafting table.
const GRID: usize = 1;

type Screen = Arc<Mutex<dyn ScreenHandler>>;

fn own_screen(player: &Player) -> Screen {
    player.player_screen_handler.clone()
}

fn current_screen(player: &Player) -> Screen {
    player
        .current_screen_handler
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone()
}

fn has_own_screen(player: &Player) -> bool {
    std::ptr::addr_eq(
        Arc::as_ptr(&current_screen(player)),
        Arc::as_ptr(&player.player_screen_handler),
    )
}

/// Puts `cursor` on the cursor and `grid` in the crafting grid of `screen`.
fn hold_in(screen: &Screen, cursor: ItemStack, grid: ItemStack) {
    let screen = screen.lock().unwrap_or_else(PoisonError::into_inner);
    let behaviour = screen.get_behaviour();
    *behaviour
        .cursor_stack
        .lock()
        .unwrap_or_else(PoisonError::into_inner) = cursor;
    behaviour.slots[GRID].set_stack(grid);
}

/// What the cursor and the crafting grid of `screen` hold.
fn held_in(screen: &Screen) -> Vec<(u16, u8)> {
    let screen = screen.lock().unwrap_or_else(PoisonError::into_inner);
    let behaviour = screen.get_behaviour();
    let cursor = behaviour
        .cursor_stack
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    [cursor, behaviour.slots[GRID].get_stack()]
        .into_iter()
        .filter(|stack| !stack.is_empty())
        .map(|stack| (stack.item.id, stack.item_count))
        .collect()
}

/// Opens a crafting table with 2 gold ingots on the cursor and 3 coal in the grid, or puts them
/// on the inventory screen. With a table, the grid of the inventory screen holds an iron ingot.
/// Returns what the open screen and the inventory screen hold, each sorted.
fn hold_stacks(scene: &Scene, player: &Arc<Player>, table: bool) -> [Vec<(u16, u8)>; 2] {
    if table {
        hold_in(
            &own_screen(player),
            ItemStack::EMPTY.clone(),
            ItemStack::new(1, &Item::IRON_INGOT),
        );
        player.increment_screen_handler_sync_id();
        let handler = CraftingTableScreenHandler::new(
            player
                .screen_handler_sync_id
                .load(std::sync::atomic::Ordering::Relaxed),
            player.inventory(),
            Some(scene.server.recipe_manager.clone()),
        );
        player.open_handled_screen_direct(
            Arc::new(Mutex::new(handler)),
            &TextComponent::text("Table"),
        );
        assert!(!has_own_screen(player));
    }
    hold_in(
        &current_screen(player),
        ItemStack::new(2, &Item::GOLD_INGOT),
        ItemStack::new(3, &Item::COAL),
    );
    let mut open = held_in(&current_screen(player));
    open.sort_unstable();
    let own = if table {
        held_in(&own_screen(player))
    } else {
        Vec::new()
    };
    [open, own]
}

fn sorted(lists: &[Vec<(u16, u8)>]) -> Vec<(u16, u8)> {
    let mut items = lists.concat();
    items.sort_unstable();
    items
}

/// Nothing is on the screens, and the inventory screen is the open one.
fn assert_screens_closed(player: &Player, case: &str) {
    assert!(has_own_screen(player), "{case}");
    assert_eq!(held_in(&own_screen(player)), [], "{case}");
}

impl Scene {
    async fn bedrock_player(&self) -> Result<Arc<Player>, Box<dyn std::error::Error>> {
        use crate::net::{
            ClientPlatform, GameProfile, PlayerConfig, bedrock::nethernet::test_client,
        };
        let client = test_client(&self.server).await?;
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Bedrock(client.clone())),
            GameProfile {
                id: uuid::Uuid::new_v4(),
                name: "Bedrock".to_owned(),
                properties: arc_swap::ArcSwap::default(),
                profile_actions: None,
            },
            PlayerConfig::default(),
            &self.world,
            GameMode::Survival,
        ));
        client.set_player(player.clone());
        self.world.add_player(&player)?;
        player.set_client_loaded(true);
        player.get_entity().set_pos(POS);
        Ok(player)
    }
}

/// `Player.remove` of the respawn runs `inventoryMenu.removed` and `doCloseContainer`: a player
/// removed as killed drops what the cursor and the crafting grids hold, also with
/// `keepInventory`. `ServerPlayer.die` closes nothing.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_respawn_drops_what_the_screens_held() -> TestResult {
    for bedrock in [false, true] {
        for keep in [false, true] {
            for table in [false, true] {
                let case = format!("bedrock {bedrock}, keepInventory {keep}, table {table}");
                let scene = scene().await?;
                scene.game_rules(|data| data.game_rules.keep_inventory = keep);
                let (player, _peer) = if bedrock {
                    (scene.bedrock_player().await?, None)
                } else {
                    let (player, peer) = scene.player("Respawner")?;
                    (player, Some(peer))
                };
                let [open, own] = hold_stacks(&scene, &player, table);

                player.kill();
                assert_eq!(has_own_screen(&player), !table, "{case}");
                assert_eq!(sorted(&[held_in(&current_screen(&player))]), open, "{case}");
                assert_eq!(scene.item_counts(), [], "{case}");
                scene.respawn(&player).await;

                let dropped = sorted(&[open, own]);
                assert_eq!(scene.item_counts(), dropped, "{case}");
                assert_eq!(carried(&player), [], "{case}");
                assert_screens_closed(&player, &case);
                // The close packet of the client arrives after the respawn.
                player.on_handled_screen_closed();
                assert_eq!(scene.item_counts(), dropped, "{case}");
                assert_eq!(carried(&player), [], "{case}");
            }
        }
    }
    Ok(())
}

/// The client closes its screen itself when it sees its player dead. `handleContainerClose` then
/// runs on a player that is not removed yet: the stacks of the open screen go into the inventory
/// of the dead player, which the respawn keeps only with `keepInventory`. The respawn closes the
/// inventory screen.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_close_of_a_dead_client_gives_back_into_the_inventory_once() -> TestResult {
    for keep in [false, true] {
        for table in [false, true] {
            let case = format!("keepInventory {keep}, table {table}");
            let scene = scene().await?;
            scene.game_rules(|data| data.game_rules.keep_inventory = keep);
            let (player, _peer) = scene.player("Closer")?;
            let [open, own] = hold_stacks(&scene, &player, table);

            player.kill();
            player.on_handled_screen_closed();
            assert_eq!(carried(&player), open, "{case}");
            scene.respawn(&player).await;

            assert_eq!(scene.item_counts(), own, "{case}");
            let kept = if keep { open } else { Vec::new() };
            assert_eq!(carried(&player), kept, "{case}");
            assert_screens_closed(&player, &case);
        }
    }
    Ok(())
}

/// The close packet of the client and the respawn run at the same time: each stack goes once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_close_beside_the_respawn_makes_no_copy() -> TestResult {
    let scene = scene().await?;
    scene.game_rules(|data| data.game_rules.keep_inventory = true);
    for round in 0..20 {
        let (player, _peer) = scene.player(&format!("Racer{round}"))?;
        let [open, _] = hold_stacks(&scene, &player, round % 2 == 0);
        player.kill();
        let before = scene.item_counts();

        let closer = player.clone();
        let close = tokio::task::spawn_blocking(move || closer.on_handled_screen_closed());
        scene.respawn(&player).await;
        close.await?;

        // What this round dropped, and what the player kept.
        let mut after = scene.item_counts();
        for item in before {
            let at = after.iter().position(|other| *other == item);
            after.remove(at.ok_or("an item of an earlier round left the world")?);
        }
        let own = if round % 2 == 0 {
            vec![(Item::IRON_INGOT.id, 1)]
        } else {
            Vec::new()
        };
        assert_eq!(
            sorted(&[after, carried(&player)]),
            sorted(&[open, own]),
            "round {round}"
        );
    }
    Ok(())
}

/// A second world with the chunk of [`POS`].
fn arena(scene: &Scene) -> Result<Arc<World>, Box<dyn std::error::Error>> {
    let _runtime = scene.server.runtime.enter();
    let world =
        scene
            .server
            .try_create_world_with_seed("arena".into(), Dimension::OVERWORLD, None)?;
    world.level.loaded_chunks.insert(
        Vector2::new(0, 0),
        pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
    );
    Ok(world)
}

/// The one funnel of portals, commands and plugin teleports into another world.
async fn move_to(player: &Arc<Player>, world: &Arc<World>) {
    let _ = tokio::time::timeout(
        Duration::from_secs(10),
        player.teleport_world(world.clone(), POS, None, None),
    )
    .await;
}

/// `ServerPlayer.teleport` removes the player with `CHANGED_DIMENSION`: `Player.remove` closes
/// its screens, and what they hold goes back into the inventory.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dimension_change_puts_the_screen_stacks_back() -> TestResult {
    for bedrock in [false, true] {
        for table in [false, true] {
            let case = format!("bedrock {bedrock}, table {table}");
            let scene = scene().await?;
            let arena = arena(&scene)?;
            let (player, _peer) = if bedrock {
                (scene.bedrock_player().await?, None)
            } else {
                let (player, peer) = scene.player("Traveler")?;
                (player, Some(peer))
            };
            let [open, own] = hold_stacks(&scene, &player, table);
            let held = sorted(&[open, own]);

            move_to(&player, &arena).await;

            assert!(Arc::ptr_eq(&player.world(), &arena), "{case}");
            assert_screens_closed(&player, &case);
            assert_eq!(carried(&player), held, "{case}");
            assert_eq!(scene.item_counts(), [], "{case}");
            // The close packet of the client arrives after the move.
            player.on_handled_screen_closed();
            assert_eq!(carried(&player), held, "{case}");
        }
    }
    Ok(())
}

/// A cancelled move and a teleport inside the world remove no player: the screen stays open.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_move_within_the_world_keeps_the_screen_open() -> TestResult {
    for case in ["change world cancelled", "teleport cancelled", "same world"] {
        let scene = scene().await?;
        let arena = arena(&scene)?;
        match case {
            "change world cancelled" => {
                scene.on::<PlayerChangeWorldEvent>(|event| event.set_cancelled(true));
            }
            "teleport cancelled" => {
                scene.on::<PlayerTeleportEvent>(|event| event.set_cancelled(true));
            }
            _ => {}
        }
        let (player, _peer) = scene.player("Stayer")?;
        let [open, _] = hold_stacks(&scene, &player, true);
        let target = if case == "same world" {
            &scene.world
        } else {
            &arena
        };

        move_to(&player, target).await;

        assert!(Arc::ptr_eq(&player.world(), &scene.world), "{case}");
        assert!(!has_own_screen(&player), "{case}");
        assert_eq!(sorted(&[held_in(&current_screen(&player))]), open, "{case}");
        assert_eq!(carried(&player), [], "{case}");
    }
    Ok(())
}

struct ChestScreen(Arc<ChestBlockEntity>);

impl ScreenHandlerFactory for ChestScreen {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        Some(Arc::new(Mutex::new(create_generic_9x3(
            sync_id,
            player_inventory,
            self.0.clone(),
            player,
        ))))
    }

    fn get_display_name(&self) -> TextComponent {
        TextComponent::text("Chest")
    }
}

/// The chest of the old world stays open for a second player, and each diamond stays once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dimension_change_leaves_a_shared_chest_to_the_other_player() -> TestResult {
    let scene = scene().await?;
    let arena = arena(&scene)?;
    let position = BlockPos::new(8, 64, 9);
    let chest = Arc::new(ChestBlockEntity::new(position));
    scene.world.set_block_state(
        &position,
        Block::CHEST.default_state.id,
        BlockFlags::empty(),
    );
    scene.world.add_block_entity(chest.clone());
    let (leaver, _leaver_peer) = scene.player("Leaver")?;
    let (stayer, _stayer_peer) = scene.player("Keeper")?;
    for player in [&leaver, &stayer] {
        player.open_handled_screen(&ChestScreen(chest.clone()), Some(position));
    }
    // 4 diamonds on the cursor of the leaver, 6 in the chest.
    hold_in(
        &current_screen(&leaver),
        ItemStack::new(4, &Item::DIAMOND),
        ItemStack::new(6, &Item::DIAMOND),
    );
    assert_eq!(chest.get_viewer_count(), 2);

    move_to(&leaver, &arena).await;

    assert!(has_own_screen(&leaver));
    assert_eq!(carried(&leaver), [(Item::DIAMOND.id, 4)]);
    assert!(!has_own_screen(&stayer));
    assert_eq!(held_in(&current_screen(&stayer)), [(Item::DIAMOND.id, 6)]);
    assert_eq!(chest.get_viewer_count(), 1);
    assert_eq!(carried(&stayer), []);
    assert_eq!(scene.item_counts(), []);
    Ok(())
}
