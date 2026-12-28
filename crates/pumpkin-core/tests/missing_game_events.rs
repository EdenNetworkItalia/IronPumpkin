//! The vanilla game events that Pumpkin did not emit (#220): entity death, hit ground, bounce,
//! lightning strike, container close, eat and drink, mount and dismount, and the
//! resonance of a sculk sensor. Each test records the events of a `GenericGameEvent` handler
//! (what `VanillaGameEvent` delivers to a mod) at its own x position, with the key, the id of the
//! cause and the affected block state. A test that needs an event at an exact position uses a
//! whole-number x, so that the events of the blocks around it (at block centers) do not match.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    sync::{
        Arc, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use pumpkin_core::{
    block::blocks::redstone::sculk_sensor::SculkSensorBlock,
    block::entities::lectern::LecternBlockEntity,
    block::viewer::change_viewers,
    entity::passive::copper_golem::CopperGolemEntity,
    entity::{EntityBase, r#type::from_type},
    entity::{
        ai::goal::{Goal, eat_grass::EatGrassGoal},
        passive::{tamable::TamableAnimal, wolf::WolfEntity},
    },
    plugin::{
        BoxFuture, EventHandler, EventPriority, Payload,
        inventory::inventory_open::InventoryOpenEvent,
        player::InventoryCloseEvent,
        world::{GenericGameEvent, PlayLevelSoundEventAtPosition},
    },
    server::Server,
    world::{World, sound::sound_holder_name},
};
use pumpkin_data::{
    Block, BlockStateId,
    block_properties::{ChestLikeProperties, ChestType, HorizontalFacing, LecternLikeProperties},
    damage::DamageType,
    data_component_impl::EquipmentSlot,
    entity::EntityType,
    item::Item,
    item_stack::ItemStack,
    screen::WindowType,
};
use pumpkin_inventory::Inventory;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_util::{GameMode, Hand};
use pumpkin_world::world::BlockFlags;

struct Blocking<E, F>(F, PhantomData<fn() -> E>);

impl<E, F> EventHandler<E> for Blocking<E, F>
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync,
{
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut E,
    ) -> BoxFuture<'a, ()> {
        (self.0)(event);
        Box::pin(async {})
    }
}

/// A game event as the handler sees it: the key, the id of the cause and the affected state.
type Seen = (String, Option<i32>, Option<BlockStateId>);

/// Records the game events at `x`, the position of the test.
fn watch(x: f64) -> Arc<Mutex<Vec<Seen>>> {
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let record = seen.clone();
    support::server()
        .plugin_manager
        .register_with::<GenericGameEvent, _>(
            Arc::new(Blocking(
                move |event: &mut GenericGameEvent| {
                    if event.position().x == x {
                        record.lock().unwrap().push((
                            event.event_key().to_owned(),
                            event
                                .cause
                                .as_ref()
                                .map(|cause| cause.get_entity().entity_id),
                            event.affected_state(),
                        ));
                    }
                },
                PhantomData,
            )),
            EventPriority::Normal,
            true,
            false,
        );
    seen
}

fn taken(seen: &Mutex<Vec<Seen>>) -> Vec<Seen> {
    std::mem::take(&mut *seen.lock().unwrap())
}

/// Loads the chunk of `pos` for the rest of the process and places `block` there.
fn place(world: &Arc<World>, pos: BlockPos, block: &Block) {
    let chunk = pos.chunk_position();
    {
        let mut loading = world.level.chunk_loading.lock().unwrap();
        loading.add_force_ticket(chunk);
        loading.send_change();
    };
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !world.level.is_chunk_loaded(&chunk) {
        assert!(Instant::now() < deadline, "the chunk of {pos} did not load");
        std::thread::sleep(Duration::from_millis(10));
    }
    world.set_block_state(&pos, block.default_state.id, BlockFlags::NOTIFY_ALL);
    assert_eq!(world.get_block(&pos).id, block.id);
}

/// Spawns `entity_type` at `position` in the shared world.
fn spawn(
    world: &Arc<World>,
    entity_type: &'static EntityType,
    position: Vector3<f64>,
) -> Arc<dyn EntityBase> {
    let entity = from_type(entity_type, position, world, uuid::Uuid::new_v4());
    world.spawn_entity(entity.clone());
    entity
}

/// `LightningBolt.tick` emits `lightning_strike` with the bolt as its cause, on the tick that
/// plays the thunder (life 2), after the lightning rod and the copper.
#[test]
fn a_lightning_bolt_emits_lightning_strike() {
    let _serial = support::serial();
    let world = support::world();
    let x = 32_000.0;
    place(&world, BlockPos::new(32_000, 99, 0), &Block::STONE);
    let bolt = spawn(
        &world,
        &EntityType::LIGHTNING_BOLT,
        Vector3::new(x, 100.0, 0.5),
    );
    let id = bolt.get_entity().entity_id;
    let seen = watch(x);

    bolt.tick(bolt.as_ref(), support::server());

    assert_eq!(
        taken(&seen),
        [("lightning_strike".to_owned(), Some(id), None)]
    );
}

/// A living entity that lands emits `hit_ground` with itself as the cause and the state of the
/// block under it, as `Entity.checkFallDamage`.
#[test]
fn a_landing_entity_emits_hit_ground_with_the_state_below() {
    let _serial = support::serial();
    let world = support::world();
    let x = 32_100.0;
    place(&world, BlockPos::new(32_100, 99, 0), &Block::STONE);
    let pig = spawn(&world, &EntityType::PIG, Vector3::new(x, 100.0, 0.5));
    let id = pig.get_entity().entity_id;
    let living = pig.get_living_entity().unwrap();
    let seen = watch(x);

    living.fall(pig.as_ref(), -2.0, false);
    assert!(
        taken(&seen).is_empty(),
        "a fall in the air is not a landing"
    );
    living.fall(pig.as_ref(), 0.0, true);

    assert_eq!(
        taken(&seen),
        [(
            "hit_ground".to_owned(),
            Some(id),
            Some(Block::STONE.default_state.id)
        )]
    );
}

/// An entity that a bouncing block throws back emits `bounce` with itself as the cause, and a
/// fall slower than gravity does not.
#[test]
fn a_bouncing_entity_emits_bounce() {
    let _serial = support::serial();
    let world = support::world();
    let x = 32_200.0;
    place(&world, BlockPos::new(32_200, 99, 0), &Block::SLIME_BLOCK);
    let pig = spawn(&world, &EntityType::PIG, Vector3::new(x, 100.0, 0.5));
    let id = pig.get_entity().entity_id;
    let seen = watch(x);

    land_on(pig.as_ref(), &Block::SLIME_BLOCK, -1.0);
    assert!(pig.get_entity().velocity.load().y > 0.0);
    assert_eq!(taken(&seen), [("bounce".to_owned(), Some(id), None)]);

    land_on(pig.as_ref(), &Block::SLIME_BLOCK, -0.05);
    assert!(
        taken(&seen).is_empty(),
        "a fall slower than gravity does not bounce"
    );
}

/// The `entity_die` events of `seen`, with their cause.
fn deaths(seen: &Mutex<Vec<Seen>>) -> Vec<Option<i32>> {
    taken(seen)
        .into_iter()
        .filter(|(key, ..)| key == "entity_die")
        .map(|(_, cause, _)| cause)
        .collect()
}

/// A living entity that dies emits `entity_die` with itself as the cause (`LivingEntity.die`),
/// and a player does too (`ServerPlayer.die`).
#[test]
fn a_dying_living_entity_emits_entity_die() {
    let _serial = support::serial();
    let world = support::world();
    let x = 32_300.0;
    let pig = spawn(&world, &EntityType::PIG, Vector3::new(x, 100.0, 0.5));
    let id = pig.get_entity().entity_id;
    let seen = watch(x);

    pig.damage(pig.as_ref(), f32::MAX, DamageType::GENERIC_KILL);
    assert_eq!(deaths(&seen), [Some(id)]);

    let x = 32_310.0;
    let player = support::player("DieEmit");
    player
        .living_entity
        .entity
        .set_pos(Vector3::new(x, 100.0, 0.5));
    let id = player.living_entity.entity.entity_id;
    let seen = watch(x);
    player.kill();
    assert_eq!(deaths(&seen), [Some(id)]);
}

/// `Entity.kill` of an entity that is not alive removes it, then emits `entity_die` with the
/// removed entity as the cause. An armor stand that a player breaks is its own cause too: vanilla
/// 26.4 `ArmorStand.kill(level, source)` keeps the source and calls `ArmorStand.kill(level)`.
#[test]
fn a_killed_entity_that_is_not_alive_emits_entity_die() {
    let _serial = support::serial();
    let world = support::world();
    let x = 32_400.0;
    let marker = spawn(&world, &EntityType::MARKER, Vector3::new(x, 100.0, 0.5));
    let id = marker.get_entity().entity_id;
    let seen = watch(x);
    marker.kill(marker.as_ref());
    assert!(world.get_entity_by_id(id).is_none());
    assert_eq!(deaths(&seen), [Some(id)]);

    let x = 32_410.0;
    let stand = spawn(
        &world,
        &EntityType::ARMOR_STAND,
        Vector3::new(x, 100.0, 0.5),
    );
    let stand_id = stand.get_entity().entity_id;
    let player = support::player("StandBreaker");
    let seen = watch(x);
    stand.damage_with_context(
        stand.as_ref(),
        1.0,
        DamageType::GENERIC_KILL,
        None,
        Some(player.as_ref()),
        Some(player.as_ref()),
    );
    assert!(stand.get_entity().is_removed());
    assert_eq!(deaths(&seen), [Some(stand_id)]);
}

/// The first viewer of a container block emits `container_open` and the last one
/// `container_close`, at the block center and with the viewer as the cause
/// (`ContainerOpenersCounter`).
#[test]
fn a_container_block_emits_open_and_close_with_the_viewer() {
    let _serial = support::serial();
    let world = support::world();
    let player = support::player("ChestViewer");
    let player_id = player.living_entity.entity.entity_id;

    for (index, block) in [&Block::CHEST, &Block::BARREL, &Block::SHULKER_BOX]
        .into_iter()
        .enumerate()
    {
        let x = 32_500 + 10 * index as i32;
        let pos = BlockPos::new(x, 100, 0);
        place(&world, pos, block);
        let container = world.get_block_entity(&pos).unwrap();
        let inventory = container.clone().get_inventory().unwrap();
        let seen = watch(f64::from(x) + 0.5);

        for (opening, event) in [(true, "container_open"), (false, "container_close")] {
            change_viewers(player.as_ref(), inventory.as_ref(), opening);
            container.tick(&world);
            assert_eq!(
                taken(&seen),
                [(event.to_owned(), Some(player_id), None)],
                "{}",
                block.name
            );
        }
    }
}

/// A shulker that closes emits `container_close` with itself as the cause (`Shulker.setRawPeekAmount`).
/// The shulker stands at the center of its block, as vanilla 26.4 `Shulker.setPos` snaps it.
#[test]
fn a_shulker_that_closes_emits_container_close() {
    let _serial = support::serial();
    let world = support::world();
    let x = 32_600.5;
    let shulker = spawn(&world, &EntityType::SHULKER, Vector3::new(x, 100.0, 0.5));
    let id = shulker.get_entity().entity_id;
    let shulker_entity = shulker
        .cast_any()
        .downcast_ref::<pumpkin_core::entity::mob::shulker::ShulkerEntity>()
        .unwrap();
    shulker_entity.set_raw_peek(100);
    let seen = watch(x);

    shulker_entity.set_raw_peek(0);

    assert_eq!(
        taken(&seen),
        [("container_close".to_owned(), Some(id), None)]
    );
}

/// A chest boat and a chest minecart emit `container_close` at the vehicle when a player closes
/// their screen, with the player as the cause (`stopOpen`).
#[test]
fn a_chest_vehicle_emits_container_close_with_the_viewer() {
    let _serial = support::serial();
    let world = support::world();
    let player = support::player("VehicleViewer");
    let player_id = player.living_entity.entity.entity_id;

    for (index, entity_type) in [&EntityType::OAK_CHEST_BOAT, &EntityType::CHEST_MINECART]
        .into_iter()
        .enumerate()
    {
        let x = 32_700.0 + 10.0 * index as f64;
        let vehicle = spawn(&world, entity_type, Vector3::new(x, 100.0, 0.5));
        player
            .living_entity
            .entity
            .set_pos(Vector3::new(x, 100.0, 2.0));
        let seen = watch(x);

        let opened = vehicle
            .cast_any()
            .downcast_ref::<pumpkin_core::entity::vehicle::boat::BoatEntity>()
            .map_or_else(
                || vehicle.interact(&player, &mut ItemStack::EMPTY.clone()),
                |boat| boat.open_custom_inventory_screen(&player),
            );
        assert!(opened);
        taken(&seen);
        player.on_handled_screen_closed();

        assert_eq!(
            taken(&seen),
            [("container_close".to_owned(), Some(player_id), None)],
            "{}",
            entity_type.resource_name
        );
    }
}

/// A mob that finishes eating or drinking emits `eat` or `drink` with itself as the cause
/// (`Consumable.onConsume`: `DRINK` for the drink animation, else `EAT`).
#[test]
fn a_consumed_item_emits_eat_or_drink() {
    let _serial = support::serial();
    let world = support::world();
    place(&world, BlockPos::new(32_800, 99, 0), &Block::STONE);

    for (index, (item, key)) in [(&Item::APPLE, "eat"), (&Item::POTION, "drink")]
        .into_iter()
        .enumerate()
    {
        let x = 32_800.0 + 10.0 * index as f64;
        let pig = spawn(&world, &EntityType::PIG, Vector3::new(x, 100.0, 0.5));
        let id = pig.get_entity().entity_id;
        let living = pig.get_living_entity().unwrap();
        // `LivingEntity.updatingUsingItem` stops the use of an item that is not in the hand.
        let stack = ItemStack::new(1, item);
        living.set_item_slot(pig.as_ref(), &EquipmentSlot::MAIN_HAND, stack.clone());
        living.set_active_hand(Hand::Right, stack, 1);
        let seen = watch(x);

        pig.tick(pig.as_ref(), support::server());

        let consumed: Vec<_> = taken(&seen)
            .into_iter()
            .filter(|(event, ..)| event == key)
            .collect();
        assert_eq!(consumed, [(key.to_owned(), Some(id), None)]);
    }
}

/// A passenger that mounts a vehicle emits `entity_mount` at the vehicle, with the passenger as
/// the cause (`startRiding`).
#[test]
fn a_rider_emits_entity_mount() {
    let _serial = support::serial();
    let world = support::world();
    let x = 32_900.0;
    place(&world, BlockPos::new(32_900, 99, 0), &Block::STONE);
    let boat = spawn(&world, &EntityType::OAK_BOAT, Vector3::new(x, 100.0, 0.5));
    let pig = spawn(&world, &EntityType::PIG, Vector3::new(x, 100.0, 0.5));
    let pig_id = pig.get_entity().entity_id;
    let seen = watch(x);

    boat.get_entity().add_passenger(boat.clone(), pig.clone());

    assert_eq!(
        taken(&seen),
        [("entity_mount".to_owned(), Some(pig_id), None)]
    );
}

/// A sculk sensor that activates with an amethyst block next to it emits `resonate_<frequency>`
/// at the amethyst block, with the source entity and the state of the block, and plays the
/// resonate sound with the pitch of the frequency (`SculkSensorBlock.tryResonateVibration`).
#[test]
fn an_activated_sculk_sensor_resonates_with_a_neighbouring_amethyst_block() {
    let _serial = support::serial();
    let world = support::world();
    let player = support::player("Resonator");
    let player_id = player.living_entity.entity.entity_id;
    let x = 33_000;
    let sensor = BlockPos::new(x, 100, 0);
    let amethyst = BlockPos::new(x + 1, 100, 0);
    place(&world, sensor, &Block::SCULK_SENSOR);
    place(&world, amethyst, &Block::AMETHYST_BLOCK);
    let seen = watch(f64::from(x) + 1.5);
    let sounds = Arc::new(Mutex::new(Vec::new()));
    let record = sounds.clone();
    support::server()
        .plugin_manager
        .register_with::<PlayLevelSoundEventAtPosition, _>(
            Arc::new(Blocking(
                move |event: &mut PlayLevelSoundEventAtPosition| {
                    if event.position.x == f64::from(x) + 1.5 {
                        record.lock().unwrap().push((
                            sound_holder_name(event.sound.as_ref().unwrap()),
                            event.original_pitch,
                        ));
                    }
                },
                PhantomData,
            )),
            EventPriority::Normal,
            true,
            false,
        );

    let block_entity = world.get_block_entity(&sensor).unwrap();
    let sensor_entity = block_entity
        .as_any()
        .downcast_ref::<pumpkin_core::block::entities::sculk_sensor::Sensor<false>>()
        .unwrap();
    let source: Arc<dyn EntityBase> = player;
    SculkSensorBlock::activate(&world, sensor_entity, 9, 7, Some(&source));

    assert_eq!(
        taken(&seen),
        [(
            "resonate_7".to_owned(),
            Some(player_id),
            Some(Block::AMETHYST_BLOCK.default_state.id)
        )]
    );
    // `RESONANCE_PITCH_BEND[7]`: note 10 of the tone map, 2^((10 - 12) / 12).
    assert_eq!(
        *sounds.lock().unwrap(),
        [("block.amethyst_block.resonate".to_owned(), 0.890_898_7)]
    );
}

/// Vanilla `Spider.finalizeSpawn` mounts the skeleton with `startRiding(this, false, false)`:
/// `sendEventAndTriggers` is false, so a jockey that spawns emits no `entity_mount`.
#[test]
fn a_spawned_jockey_emits_no_entity_mount() {
    let _serial = support::serial();
    let world = support::world();
    let x = 34_100.0;
    place(&world, BlockPos::new(34_100, 99, 0), &Block::STONE);
    let spider = from_type(
        &EntityType::SPIDER,
        Vector3::new(x, 100.0, 0.5),
        &world,
        uuid::Uuid::new_v4(),
    );
    let skeleton = from_type(
        &EntityType::SKELETON,
        Vector3::new(x, 100.0, 0.5),
        &world,
        uuid::Uuid::new_v4(),
    );
    spider
        .get_mob()
        .unwrap()
        .get_mob_entity()
        .add_pending_rider(skeleton.clone());
    let seen = watch(x);

    world.spawn_entity(spider.clone());
    assert!(skeleton.get_entity().has_vehicle(), "the jockey mounted");

    assert!(taken(&seen).is_empty());
}

/// `SkeletonTrapGoal` mounts the skeleton of the other horses with `startRiding(horse)`, which
/// sends the event.
#[test]
fn a_rider_that_vanilla_mounts_with_the_event_emits_entity_mount() {
    let _serial = support::serial();
    let world = support::world();
    let x = 34_150.0;
    place(&world, BlockPos::new(34_150, 99, 0), &Block::STONE);
    let horse = from_type(
        &EntityType::SKELETON_HORSE,
        Vector3::new(x, 100.0, 0.5),
        &world,
        uuid::Uuid::new_v4(),
    );
    let skeleton = from_type(
        &EntityType::SKELETON,
        Vector3::new(x, 100.0, 0.5),
        &world,
        uuid::Uuid::new_v4(),
    );
    let skeleton_id = skeleton.get_entity().entity_id;
    horse
        .get_mob()
        .unwrap()
        .get_mob_entity()
        .add_pending_rider_with_event(skeleton.clone());
    let seen = watch(x);

    world.spawn_entity(horse.clone());

    assert_eq!(
        taken(&seen),
        [("entity_mount".to_owned(), Some(skeleton_id), None)]
    );
}

/// `startRiding(vehicle, false, false)`, as a raid rider and the restored vehicle of a login,
/// emits no `entity_mount`.
#[test]
fn a_mount_without_the_event_flag_emits_no_entity_mount() {
    let _serial = support::serial();
    let world = support::world();
    let x = 34_160.0;
    place(&world, BlockPos::new(34_160, 99, 0), &Block::STONE);
    let boat = spawn(&world, &EntityType::OAK_BOAT, Vector3::new(x, 100.0, 0.5));
    let pig = spawn(&world, &EntityType::PIG, Vector3::new(x, 100.0, 0.5));
    let seen = watch(x);

    assert!(
        boat.get_entity()
            .add_passenger_without_event(boat.clone(), pig.clone())
    );

    assert!(pig.get_entity().has_vehicle());
    assert!(taken(&seen).is_empty());
}

/// Vanilla `Entity.checkFallDamage` emits `hit_ground` for every entity that lands with a fall
/// distance, a primed TNT included, once per landing.
#[test]
fn a_landing_entity_that_is_not_alive_emits_hit_ground() {
    let _serial = support::serial();
    let world = support::world();
    let x = 34_200.0;
    place(&world, BlockPos::new(34_200, 99, 0), &Block::STONE);
    let tnt = spawn(&world, &EntityType::TNT, Vector3::new(x, 100.0, 0.5));
    assert!(tnt.get_living_entity().is_none());
    let id = tnt.get_entity().entity_id;
    let seen = watch(x);

    tnt.check_fall_damage(tnt.as_ref(), -2.0, false);
    assert!(
        taken(&seen).is_empty(),
        "a fall in the air is not a landing"
    );
    tnt.check_fall_damage(tnt.as_ref(), 0.0, true);
    assert_eq!(
        taken(&seen),
        [(
            "hit_ground".to_owned(),
            Some(id),
            Some(Block::STONE.default_state.id)
        )]
    );

    tnt.check_fall_damage(tnt.as_ref(), 0.0, true);
    assert!(taken(&seen).is_empty(), "no fall distance, no landing");
}

/// Only the first and the last viewer emit, each with itself as the cause (vanilla
/// `incrementOpeners` and `decrementOpeners`).
#[test]
fn the_first_and_the_last_viewer_are_the_causes() {
    let _serial = support::serial();
    let world = support::world();
    let first = support::player("FirstViewer");
    let last = support::player("LastViewer");
    let ids = [&first, &last].map(|player| player.living_entity.entity.entity_id);
    let x = 34_300;
    let pos = BlockPos::new(x, 100, 0);
    place(&world, pos, &Block::CHEST);
    let container = world.get_block_entity(&pos).unwrap();
    let inventory = container.clone().get_inventory().unwrap();
    let seen = watch(f64::from(x) + 0.5);

    for (player, opening) in [
        (&first, true),
        (&last, true),
        (&first, false),
        (&last, false),
    ] {
        change_viewers(player.as_ref(), inventory.as_ref(), opening);
        container.tick(&world);
    }

    assert_eq!(
        taken(&seen),
        [
            ("container_open".to_owned(), Some(ids[0]), None),
            ("container_close".to_owned(), Some(ids[1]), None),
        ]
    );
}

/// The copper golem closes a chest with the golem as the cause (`CopperGolemAi` ->
/// `ChestBlockEntity.stopOpen(golem)`), also after a player closed the chest before.
#[test]
fn a_copper_golem_that_closes_a_chest_is_the_cause_of_container_close() {
    let _serial = support::serial();
    let world = support::world();
    let player = support::player("GolemChestViewer");
    let player_id = player.living_entity.entity.entity_id;
    let x = 34_350;
    let pos = BlockPos::new(x, 100, 0);
    place(&world, pos, &Block::CHEST);
    let container = world.get_block_entity(&pos).unwrap();
    let inventory = container.clone().get_inventory().unwrap();
    let golem = spawn(
        &world,
        &EntityType::COPPER_GOLEM,
        Vector3::new(f64::from(x) + 6.0, 100.0, 0.5),
    );
    let golem_id = golem.get_entity().entity_id;
    let golem_entity = golem
        .cast_any()
        .downcast_ref::<CopperGolemEntity>()
        .unwrap();
    let seen = watch(f64::from(x) + 0.5);

    change_viewers(player.as_ref(), inventory.as_ref(), true);
    golem_entity.open_chest(pos, inventory.clone());
    container.tick(&world);
    change_viewers(player.as_ref(), inventory.as_ref(), false);
    container.tick(&world);
    golem_entity.close_opened_chest();
    container.tick(&world);

    assert_eq!(
        taken(&seen),
        [
            ("container_open".to_owned(), Some(player_id), None),
            ("container_close".to_owned(), Some(golem_id), None),
        ]
    );
}

/// The item entities within three blocks of `x`.
fn items_near(world: &World, x: f64) -> usize {
    world
        .entities
        .load()
        .iter()
        .filter(|entity| {
            entity.get_entity().entity_type == &EntityType::ITEM
                && (entity.get_entity().pos.load().x - x).abs() < 3.0
        })
        .count()
}

/// The number of item entities near `x` each time `entity_die` fires at `x`.
fn items_when_it_dies(x: f64) -> Arc<Mutex<Vec<usize>>> {
    let counts: Arc<Mutex<Vec<usize>>> = Arc::default();
    let record = counts.clone();
    support::server()
        .plugin_manager
        .register_with::<GenericGameEvent, _>(
            Arc::new(Blocking(
                move |event: &mut GenericGameEvent| {
                    if event.event_key() == "entity_die" && event.position().x == x {
                        record.lock().unwrap().push(items_near(&event.world, x));
                    }
                },
                PhantomData,
            )),
            EventPriority::Normal,
            true,
            false,
        );
    counts
}

/// `ArmorStand.hurtServer` kills with `source.getEntity()`, the causing entity. A direct entity
/// without an owner (an arrow nobody shot) leaves it null, so the cause is the stand itself.
#[test]
fn an_armor_stand_killed_by_an_ownerless_direct_entity_is_its_own_cause() {
    let _serial = support::serial();
    let world = support::world();
    let x = 34_400.0;
    let stand = spawn(
        &world,
        &EntityType::ARMOR_STAND,
        Vector3::new(x, 100.0, 0.5),
    );
    let stand_id = stand.get_entity().entity_id;
    let arrow = spawn(
        &world,
        &EntityType::ARROW,
        Vector3::new(x + 5.0, 100.0, 0.5),
    );
    let seen = watch(x);

    stand.damage_with_context(
        stand.as_ref(),
        1.0,
        DamageType::GENERIC_KILL,
        None,
        Some(arrow.as_ref()),
        None,
    );
    assert!(stand.get_entity().is_removed());

    assert_eq!(deaths(&seen), [Some(stand_id)]);
}

/// `BlockAttachedEntity.hurtServer` kills with `source.getEntity()` (the causing entity only),
/// and `kill` emits `entity_die` before `dropItem`: the item frame and the painting have no item
/// entity yet when the event fires.
#[test]
fn a_block_attached_entity_emits_entity_die_with_its_own_cause_before_its_drop() {
    let _serial = support::serial();
    let world = support::world();
    for (index, entity_type) in [&EntityType::ITEM_FRAME, &EntityType::PAINTING]
        .into_iter()
        .enumerate()
    {
        let x = 34_450.0 + 20.0 * index as f64;
        place(&world, BlockPos::new(x as i32, 99, 0), &Block::STONE);
        let entity = spawn(&world, entity_type, Vector3::new(x, 100.0, 0.5));
        let id = entity.get_entity().entity_id;
        let arrow = spawn(
            &world,
            &EntityType::ARROW,
            Vector3::new(x + 8.0, 100.0, 0.5),
        );
        let seen = watch(x);
        let items = items_when_it_dies(x);

        entity.damage_with_context(
            entity.as_ref(),
            1.0,
            DamageType::GENERIC_KILL,
            None,
            Some(arrow.as_ref()),
            None,
        );
        assert!(entity.get_entity().is_removed());

        let name = entity_type.resource_name;
        assert_eq!(
            deaths(&seen),
            [Some(id)],
            "{name}: an arrow without an owner is no cause"
        );
        assert_eq!(
            *items.lock().unwrap(),
            [0],
            "{name}: the event precedes the drop"
        );
        assert!(items_near(&world, x) > 0, "{name}: the drop followed");
    }
}

/// `Entity.kill` of a minecart (`VehicleEntity.destroy`): the cause is the minecart, also after
/// its removal.
#[test]
fn a_killed_vehicle_is_the_cause_of_entity_die() {
    let _serial = support::serial();
    let world = support::world();
    let x = 34_500.0;
    let cart = spawn(&world, &EntityType::MINECART, Vector3::new(x, 100.0, 0.5));
    let id = cart.get_entity().entity_id;
    let seen = watch(x);

    cart.kill(cart.as_ref());
    assert!(cart.get_entity().is_removed());

    assert_eq!(deaths(&seen), [Some(id)]);
}

/// A broken leash knot emits `entity_die` with the knot itself as the cause, also when an
/// attacker breaks it: vanilla 26.4 `BlockAttachedEntity.kill(level, source)` keeps the source and
/// calls `Entity.kill(level)`, which emits the event from the knot.
#[test]
fn a_broken_leash_knot_emits_entity_die_with_itself() {
    let _serial = support::serial();
    let world = support::world();
    let player = support::player("KnotBreaker");

    let x = 34_550.0;
    let knot = spawn(&world, &EntityType::LEASH_KNOT, Vector3::new(x, 100.0, 0.5));
    let attacked_knot_id = knot.get_entity().entity_id;
    let seen = watch(x);
    knot.damage_with_context(
        knot.as_ref(),
        1.0,
        DamageType::GENERIC_KILL,
        None,
        Some(player.as_ref()),
        Some(player.as_ref()),
    );
    assert!(knot.get_entity().is_removed());
    assert_eq!(deaths(&seen), [Some(attacked_knot_id)]);

    let x = 34_560.0;
    let knot = spawn(&world, &EntityType::LEASH_KNOT, Vector3::new(x, 100.0, 0.5));
    let knot_id = knot.get_entity().entity_id;
    let seen = watch(x);
    knot.damage_with_context(
        knot.as_ref(),
        1.0,
        DamageType::GENERIC_KILL,
        None,
        None,
        None,
    );
    assert!(knot.get_entity().is_removed());
    assert_eq!(deaths(&seen), [Some(knot_id)]);
}

/// A sheep that eats grass emits `eat` with itself as the cause (`EatBlockGoal` -> `Mob.ate`).
#[test]
fn a_sheep_that_eats_grass_emits_eat() {
    let _serial = support::serial();
    let world = support::world();
    let x = 34_900.0;
    place(&world, BlockPos::new(34_900, 99, 0), &Block::GRASS_BLOCK);
    let sheep = spawn(&world, &EntityType::SHEEP, Vector3::new(x, 100.0, 0.5));
    let id = sheep.get_entity().entity_id;
    let mob = sheep.get_mob().unwrap();
    let seen = watch(x);

    let mut goal = EatGrassGoal::default();
    goal.start(mob);
    for _ in 0..60 {
        goal.tick(mob);
    }

    let eaten: Vec<_> = taken(&seen)
        .into_iter()
        .filter(|(event, ..)| event == "eat")
        .collect();
    assert_eq!(eaten, [("eat".to_owned(), Some(id), None)]);
}

/// `NeoForge` adds `EAT` to `TamableAnimal.feed`.
#[test]
fn feeding_a_tameable_animal_emits_eat() {
    let _serial = support::serial();
    let world = support::world();
    let x = 34_950.0;
    let wolf = spawn(&world, &EntityType::WOLF, Vector3::new(x, 100.0, 0.5));
    let id = wolf.get_entity().entity_id;
    let player = support::player("WolfFeeder");
    let wolf_entity = wolf.cast_any().downcast_ref::<WolfEntity>().unwrap();
    let seen = watch(x);

    wolf_entity.feed(&player, &mut ItemStack::new(1, &Item::BEEF), 1.0, 1.0);

    let eaten: Vec<_> = taken(&seen)
        .into_iter()
        .filter(|(event, ..)| event == "eat")
        .collect();
    assert_eq!(eaten, [("eat".to_owned(), Some(id), None)]);
}

/// A spectator that closes a chest vehicle emits `container_close` too: `MinecartChest.stopOpen`
/// and `AbstractChestBoat.stopOpen` have no spectator check.
#[test]
fn a_spectator_that_closes_a_chest_vehicle_emits_container_close() {
    let _serial = support::serial();
    let world = support::world();
    let player = support::player("SpectatorViewer");
    let player_id = player.living_entity.entity.entity_id;
    player.gamemode.store(GameMode::Spectator);

    for (index, entity_type) in [&EntityType::OAK_CHEST_BOAT, &EntityType::CHEST_MINECART]
        .into_iter()
        .enumerate()
    {
        let x = 35_100.0 + 10.0 * index as f64;
        let vehicle = spawn(&world, entity_type, Vector3::new(x, 100.0, 0.5));
        player
            .living_entity
            .entity
            .set_pos(Vector3::new(x, 100.0, 2.0));
        let seen = watch(x);

        let opened = vehicle
            .cast_any()
            .downcast_ref::<pumpkin_core::entity::vehicle::boat::BoatEntity>()
            .map_or_else(
                || vehicle.interact(&player, &mut ItemStack::EMPTY.clone()),
                |boat| boat.open_custom_inventory_screen(&player),
            );
        assert!(opened, "{}", entity_type.resource_name);
        taken(&seen);
        player.on_handled_screen_closed();

        assert_eq!(
            taken(&seen),
            [("container_close".to_owned(), Some(player_id), None)],
            "{}",
            entity_type.resource_name
        );
    }
}

/// A player emits `entity_die` before every other event of its death (`ServerPlayer.die`).
#[test]
fn a_dying_player_emits_entity_die_first() {
    let _serial = support::serial();
    let x = 35_200.0;
    let player = support::player("DieFirst");
    player
        .living_entity
        .entity
        .set_pos(Vector3::new(x, 100.0, 0.5));
    let seen = watch(x);

    player.kill();

    let keys: Vec<String> = taken(&seen).into_iter().map(|(key, ..)| key).collect();
    assert_eq!(
        keys.first().map(String::as_str),
        Some("entity_die"),
        "{keys:?}"
    );
}

/// A passenger that leaves a vehicle emits `entity_dismount` at the vehicle with the passenger as
/// the cause (`removeVehicle`). The mount of the setup posts no event, so the test does not
/// depend on the mount check.
#[test]
fn a_rider_that_leaves_emits_entity_dismount() {
    let _serial = support::serial();
    let world = support::world();
    let x = 32_950.0;
    place(&world, BlockPos::new(32_950, 99, 0), &Block::STONE);
    let boat = spawn(&world, &EntityType::OAK_BOAT, Vector3::new(x, 100.0, 0.5));
    let pig = spawn(&world, &EntityType::PIG, Vector3::new(x, 100.0, 0.5));
    let pig_id = pig.get_entity().entity_id;
    assert!(
        boat.get_entity()
            .add_passenger_without_event(boat.clone(), pig.clone())
    );
    let seen = watch(x);

    boat.get_entity().remove_passenger(pig_id);

    assert_eq!(
        taken(&seen),
        [("entity_dismount".to_owned(), Some(pig_id), None)]
    );
}

/// `Painting.dropItem` gives no item when `causedBy` is a player with infinite materials, and
/// `BlockAttachedEntity.hurtServer` passes `source.getEntity()`: the causing player, not the
/// painting. A creative player gets no drop, a survival player does.
#[test]
fn a_painting_that_a_creative_player_breaks_drops_no_item() {
    let _serial = support::serial();
    let world = support::world();
    let player = support::player("PaintingBreaker");

    for (index, (mode, drops)) in [(GameMode::Creative, false), (GameMode::Survival, true)]
        .into_iter()
        .enumerate()
    {
        let x = 36_000.0 + 20.0 * index as f64;
        place(&world, BlockPos::new(x as i32, 99, 0), &Block::STONE);
        let painting = spawn(&world, &EntityType::PAINTING, Vector3::new(x, 100.0, 0.5));
        player.gamemode.store(mode);

        painting.damage_with_context(
            painting.as_ref(),
            1.0,
            DamageType::GENERIC_KILL,
            None,
            Some(player.as_ref()),
            Some(player.as_ref()),
        );
        assert!(painting.get_entity().is_removed());

        assert_eq!(items_near(&world, x) > 0, drops, "{mode:?}");
    }
}

/// `Painting.dropItem` drops the painting only when the `entity_drops` game rule is on, and copies
/// the custom name of the painting onto the item.
#[test]
fn a_painting_drop_follows_the_entity_drops_rule_and_keeps_the_custom_name() {
    use pumpkin_core::entity::item::ItemEntity;
    use pumpkin_data::{
        data_component_impl::CustomNameImpl,
        game_rules::{GameRule, GameRuleValue},
    };
    use pumpkin_util::text::TextComponent;

    let _serial = support::serial();
    let world = support::world();
    let player = support::player("NamedPaintingBreaker");
    player.gamemode.store(GameMode::Survival);
    let name = TextComponent::text("Mona");

    for (index, (rule, named)) in [(false, true), (true, false), (true, true)]
        .into_iter()
        .enumerate()
    {
        let x = 36_700.0 + 20.0 * index as f64;
        place(&world, BlockPos::new(x as i32, 99, 0), &Block::STONE);
        let painting = spawn(&world, &EntityType::PAINTING, Vector3::new(x, 100.0, 0.5));
        if named {
            painting.get_entity().set_custom_name(name.clone());
        }
        assert!(world.set_game_rule(&GameRule::EntityDrops, GameRuleValue::Bool(rule)));

        painting.damage_with_context(
            painting.as_ref(),
            1.0,
            DamageType::GENERIC_KILL,
            None,
            Some(player.as_ref()),
            Some(player.as_ref()),
        );
        assert!(painting.get_entity().is_removed());

        let dropped: Vec<_> = world
            .entities
            .load()
            .iter()
            .filter(|entity| (entity.get_entity().pos.load().x - x).abs() < 3.0)
            .filter_map(|entity| {
                entity
                    .cast_any()
                    .downcast_ref::<ItemEntity>()
                    .map(|item| item.get_item_stack().lock().unwrap().clone())
            })
            .collect();
        assert_eq!(
            dropped.len(),
            usize::from(rule),
            "rule {rule}, named {named}"
        );
        if let Some(stack) = dropped.first() {
            assert_eq!(stack.get_item().id, Item::PAINTING.id);
            assert_eq!(
                stack
                    .get_data_component::<CustomNameImpl>()
                    .map(|c| &c.name),
                named.then_some(&name),
                "rule {rule}, named {named}"
            );
        }
    }
    assert!(world.set_game_rule(&GameRule::EntityDrops, GameRuleValue::Bool(true)));
}

/// `ShelfMushroomBlock.bounceOn` plays the bounce sound, and `Entity.restituteMovementAfterCollisions`
/// calls it only when the entity bounced, before `gameEvent(BOUNCE)`: a fall slower than gravity
/// is silent, and a bounce plays the sound first. Vanilla 26.4 `ShelfMushroomBlock.bounceOn`
/// plays the sound at the center of the block, the game event is at the entity.
#[test]
fn a_shelf_mushroom_plays_its_bounce_sound_only_on_a_bounce_and_before_the_event() {
    let _serial = support::serial();
    let world = support::world();
    let x = 36_100.0;
    let pig = spawn(&world, &EntityType::PIG, Vector3::new(x, 100.0, 0.5));
    let log: Arc<Mutex<Vec<String>>> = Arc::default();
    let manager = &support::server().plugin_manager;
    let record = log.clone();
    manager.register_with::<GenericGameEvent, _>(
        Arc::new(Blocking(
            move |event: &mut GenericGameEvent| {
                if event.position().x == x {
                    record.lock().unwrap().push(event.event_key().to_owned());
                }
            },
            PhantomData,
        )),
        EventPriority::Normal,
        true,
        false,
    );
    let record = log.clone();
    manager.register_with::<PlayLevelSoundEventAtPosition, _>(
        Arc::new(Blocking(
            move |event: &mut PlayLevelSoundEventAtPosition| {
                if event.position.x == x + 0.5 {
                    record
                        .lock()
                        .unwrap()
                        .push(sound_holder_name(event.sound.as_ref().unwrap()));
                }
            },
            PhantomData,
        )),
        EventPriority::Normal,
        true,
        false,
    );

    land_on(pig.as_ref(), &Block::SHELF_MUSHROOM, -0.05);
    assert!(
        log.lock().unwrap().is_empty(),
        "a fall slower than gravity makes no sound"
    );

    land_on(pig.as_ref(), &Block::SHELF_MUSHROOM, -1.0);
    assert_eq!(
        *log.lock().unwrap(),
        ["block.shelf_mushroom.bounce", "bounce"]
    );
}

/// Opens the screen of a chest boat or a chest minecart for `player`, as a player does.
fn open_chest_vehicle(
    vehicle: &Arc<dyn EntityBase>,
    player: &Arc<pumpkin_core::entity::player::Player>,
) -> bool {
    vehicle
        .cast_any()
        .downcast_ref::<pumpkin_core::entity::vehicle::boat::BoatEntity>()
        .map_or_else(
            || vehicle.interact(player, &mut ItemStack::EMPTY.clone()),
            |boat| boat.open_custom_inventory_screen(player),
        )
}

/// An `InventoryOpenEvent` that a handler cancels opens no screen, so it has no
/// `stopOpen` and emits no `container_close`, also after an earlier successful open of the same
/// chest vehicle (`ChestMenu.removed` -> `MinecartChest.stopOpen`, `AbstractChestBoat.stopOpen`).
#[test]
fn a_cancelled_open_of_a_chest_vehicle_emits_no_container_close() {
    let _serial = support::serial();
    let world = support::world();
    let viewer = support::player("VehicleOpener");
    let viewer_id = viewer.living_entity.entity.entity_id;
    let refused = support::player("CancelledOpener");
    let cancels = Arc::new(AtomicUsize::new(0));
    let count = cancels.clone();
    support::server()
        .plugin_manager
        .register_with::<InventoryOpenEvent, _>(
            Arc::new(Blocking(
                move |event: &mut InventoryOpenEvent| {
                    if event.player.gameprofile.name == "CancelledOpener" {
                        event.cancelled = true;
                        count.fetch_add(1, Ordering::Relaxed);
                    }
                },
                PhantomData,
            )),
            EventPriority::Normal,
            true,
            false,
        );

    for (index, entity_type) in [&EntityType::OAK_CHEST_BOAT, &EntityType::CHEST_MINECART]
        .into_iter()
        .enumerate()
    {
        let x = 36_200.0 + 10.0 * index as f64;
        let vehicle = spawn(&world, entity_type, Vector3::new(x, 100.0, 0.5));
        for player in [&viewer, &refused] {
            player
                .living_entity
                .entity
                .set_pos(Vector3::new(x, 100.0, 2.0));
        }
        let seen = watch(x);
        let name = entity_type.resource_name;

        assert!(open_chest_vehicle(&vehicle, &viewer), "{name}");
        taken(&seen);
        // A chest minecart reports a consumed interaction whether or not a screen opened.
        open_chest_vehicle(&vehicle, &refused);
        assert!(taken(&seen).is_empty(), "{name}: a cancel while open");

        viewer.on_handled_screen_closed();
        assert_eq!(
            taken(&seen),
            [("container_close".to_owned(), Some(viewer_id), None)],
            "{name}"
        );
        open_chest_vehicle(&vehicle, &refused);
        assert!(taken(&seen).is_empty(), "{name}: a cancel after a close");
    }
    assert_eq!(
        cancels.load(Ordering::Relaxed),
        4,
        "each open reached the handler"
    );
}

/// A chest vehicle that is removed while a screen is open still emits `container_close` where it
/// stood when the screen closes: `ChestMenu.removed` calls `stopOpen`, which reads `position()`
/// and has no `isRemoved` check (`MinecartChest.stopOpen`, `AbstractChestBoat.stopOpen`).
#[test]
fn a_chest_vehicle_removed_with_its_screen_open_emits_container_close_where_it_stood() {
    let _serial = support::serial();
    let world = support::world();
    let player = support::player("RemovedVehicleViewer");
    let player_id = player.living_entity.entity.entity_id;

    for (index, entity_type) in [&EntityType::OAK_CHEST_BOAT, &EntityType::CHEST_MINECART]
        .into_iter()
        .enumerate()
    {
        let x = 36_300.0 + 10.0 * index as f64;
        let vehicle = spawn(&world, entity_type, Vector3::new(x, 100.0, 0.5));
        player
            .living_entity
            .entity
            .set_pos(Vector3::new(x, 100.0, 2.0));
        let seen = watch(x);
        let name = entity_type.resource_name;
        assert!(open_chest_vehicle(&vehicle, &player), "{name}");
        taken(&seen);

        vehicle.get_entity().remove();
        drop(vehicle);
        player.on_handled_screen_closed();

        assert_eq!(
            taken(&seen),
            [("container_close".to_owned(), Some(player_id), None)],
            "{name}"
        );
    }
}

/// The server closes the screen of a chest vehicle that is removed or out of reach on the next
/// player tick, and `container_close` comes then, not when the client closes the screen
/// (`ServerPlayer.doTick` -> `AbstractContainerMenu.stillValid` ->
/// `ContainerEntity.isChestVehicleStillValid`: not removed, within the entity interaction range
/// plus 4 blocks of the bounding box).
#[test]
fn a_chest_vehicle_screen_closes_on_the_next_player_tick_when_the_vehicle_is_gone_or_far() {
    let _serial = support::serial();
    let world = support::world();
    let player = support::player("VehicleScreenTicker");
    let player_id = player.living_entity.entity.entity_id;
    let screen_open = || {
        player
            .current_screen_handler
            .lock()
            .unwrap()
            .lock()
            .unwrap()
            .window_type()
            .is_some()
    };

    for (index, entity_type) in [&EntityType::OAK_CHEST_BOAT, &EntityType::CHEST_MINECART]
        .into_iter()
        .enumerate()
    {
        let name = entity_type.resource_name;
        let x = 36_500.0 + 10.0 * index as f64;
        let player_at = |z: f64| {
            player
                .living_entity
                .entity
                .set_pos(Vector3::new(x, 100.0, z));
        };
        let vehicle = spawn(&world, entity_type, Vector3::new(x, 100.0, 0.5));
        let seen = watch(x);

        // In reach: the tick keeps the screen.
        player_at(2.0);
        assert!(open_chest_vehicle(&vehicle, &player), "{name}");
        taken(&seen);
        player.tick(support::server());
        assert!(screen_open(), "{name}: in reach");
        assert!(taken(&seen).is_empty(), "{name}: in reach");

        // Out of reach: the tick closes it and the vehicle emits the close.
        player_at(30.0);
        player.tick(support::server());
        assert!(!screen_open(), "{name}: far");
        assert_eq!(
            taken(&seen),
            [("container_close".to_owned(), Some(player_id), None)],
            "{name}: far"
        );

        // Removed: the same, at the place where the vehicle stood.
        player_at(2.0);
        assert!(open_chest_vehicle(&vehicle, &player), "{name}");
        taken(&seen);
        vehicle.get_entity().remove();
        player.tick(support::server());
        assert!(!screen_open(), "{name}: removed");
        assert_eq!(
            taken(&seen),
            [("container_close".to_owned(), Some(player_id), None)],
            "{name}: removed"
        );
    }
}

/// An item frame that drops or is picked keeps its styled custom name as the `custom_name`
/// component of the frame item (`ItemFrame.getFrameItemStackWithData` sets `CUSTOM_NAME` to the
/// component, not to its plain text).
#[test]
fn the_item_of_an_item_frame_keeps_its_styled_custom_name() {
    use pumpkin_core::entity::decoration::item_frame::ItemFrameEntity;
    use pumpkin_data::data_component_impl::CustomNameImpl;
    use pumpkin_util::text::{TextComponent, color::NamedColor};

    let _serial = support::serial();
    let world = support::world();
    let frame = spawn(
        &world,
        &EntityType::ITEM_FRAME,
        Vector3::new(37_600.0, 100.0, 0.5),
    );
    let name = TextComponent::text("Gallery").color_named(NamedColor::Gold);
    frame.get_entity().set_custom_name(name.clone());
    let frame = frame.cast_any().downcast_ref::<ItemFrameEntity>().unwrap();

    for (what, stack) in [
        ("the drop", frame.get_frame_item_stack_with_data()),
        ("the pick result", frame.get_pick_result()),
    ] {
        assert_eq!(stack.get_item().id, Item::ITEM_FRAME.id, "{what}");
        assert_eq!(
            stack
                .get_data_component::<CustomNameImpl>()
                .map(|c| &c.name),
            Some(&name),
            "{what}"
        );
    }
}

/// Whether `player` has a screen open, besides its own inventory.
fn has_open_screen(player: &pumpkin_core::entity::player::Player) -> bool {
    player
        .current_screen_handler
        .lock()
        .unwrap()
        .lock()
        .unwrap()
        .window_type()
        .is_some()
}

/// Opens the screen of the block at `pos` for `player`, as a right click does.
fn open_block_screen(
    world: &Arc<World>,
    player: &Arc<pumpkin_core::entity::player::Player>,
    block: &Block,
    pos: BlockPos,
) -> bool {
    let server = support::server();
    // A chest, a shulker box and an ender chest do not open under a solid block.
    world.set_block_state(
        &pos.up(),
        Block::AIR.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    server
        .block_registry
        .get_screen_handler_factory(block, player, &pos, server, world)
        .is_some_and(|factory| {
            player
                .open_handled_screen(factory.as_ref(), Some(pos))
                .is_some()
        })
}

/// Counts the `InventoryCloseEvent` of the player named `name`.
fn count_inventory_closes(name: &'static str) -> Arc<AtomicUsize> {
    let closes = Arc::new(AtomicUsize::new(0));
    let count = closes.clone();
    support::server()
        .plugin_manager
        .register_with::<InventoryCloseEvent, _>(
            Arc::new(Blocking(
                move |event: &mut InventoryCloseEvent| {
                    if event.player.gameprofile.name == name {
                        count.fetch_add(1, Ordering::Relaxed);
                    }
                },
                PhantomData,
            )),
            EventPriority::Normal,
            true,
            false,
        );
    closes
}

/// The server closes the screen of a block container that is gone, replaced or out of reach on
/// the next player tick (`ServerPlayer.doTick` -> `AbstractContainerMenu.stillValid` ->
/// `Container.stillValidBlockEntity`: the block entity at the position is the same object, and the
/// player is within the block interaction range plus 4 blocks). The close fires one
/// `InventoryCloseEvent`. A container that is still there emits `container_close` on its next
/// tick, as for a close by the client; a removed block entity emits none
/// (`ChestBlockEntity.stopOpen` and its siblings check `remove`).
#[test]
fn a_block_container_screen_closes_on_the_next_player_tick_when_the_block_is_gone_or_far() {
    let _serial = support::serial();
    let world = support::world();
    let player = support::player("BlockScreenTicker");
    let player_id = player.living_entity.entity.entity_id;
    let closes = count_inventory_closes("BlockScreenTicker");

    for (index, block) in [
        &Block::CHEST,
        &Block::BARREL,
        &Block::SHULKER_BOX,
        &Block::ENDER_CHEST,
    ]
    .into_iter()
    .enumerate()
    {
        let x = 37_000 + 10 * index as i32;
        let pos = BlockPos::new(x, 100, 0);
        let name = block.name;
        let player_at = |z: f64| {
            player
                .living_entity
                .entity
                .set_pos(Vector3::new(f64::from(x) + 0.5, 100.0, z));
        };
        place(&world, pos, block);
        let seen = watch(f64::from(x) + 0.5);
        let closed_before = closes.load(Ordering::Relaxed);

        // In reach: the tick keeps the screen.
        player_at(2.5);
        assert!(open_block_screen(&world, &player, block, pos), "{name}");
        player.tick(support::server());
        assert!(has_open_screen(&player), "{name}: in reach");
        assert_eq!(closes.load(Ordering::Relaxed), closed_before, "{name}");
        // The container sees the open on its tick, so the close shows on a later one.
        world.get_block_entity(&pos).unwrap().tick(&world);
        taken(&seen);

        // Out of reach: the tick closes it and the container emits the close.
        player_at(30.0);
        player.tick(support::server());
        assert!(!has_open_screen(&player), "{name}: far");
        assert_eq!(closes.load(Ordering::Relaxed), closed_before + 1, "{name}");
        world.get_block_entity(&pos).unwrap().tick(&world);
        assert_eq!(
            taken(&seen),
            [("container_close".to_owned(), Some(player_id), None)],
            "{name}: far"
        );

        // Broken: the same, and the removed block entity emits no close.
        player_at(2.5);
        assert!(open_block_screen(&world, &player, block, pos), "{name}");
        player.tick(support::server());
        assert!(has_open_screen(&player), "{name}: back in reach");
        world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
        player.tick(support::server());
        assert!(!has_open_screen(&player), "{name}: broken");
        assert_eq!(closes.load(Ordering::Relaxed), closed_before + 2, "{name}");
        assert!(taken(&seen).is_empty(), "{name}: broken");

        // Replaced by a new block of the same kind: not the same block entity.
        place(&world, pos, block);
        assert!(open_block_screen(&world, &player, block, pos), "{name}");
        world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
        place(&world, pos, block);
        player.tick(support::server());
        assert!(!has_open_screen(&player), "{name}: replaced");
        assert_eq!(closes.load(Ordering::Relaxed), closed_before + 3, "{name}");
        world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
    }
}

/// The screen of a double chest closes when either half is gone
/// (`CompoundContainer.stillValid`: both containers must be valid).
#[test]
fn a_double_chest_screen_closes_on_the_next_player_tick_when_one_half_is_broken() {
    let _serial = support::serial();
    let world = support::world();
    let player = support::player("DoubleChestTicker");
    let closes = count_inventory_closes("DoubleChestTicker");
    let left = BlockPos::new(37_100, 100, 0);
    let right = BlockPos::new(37_101, 100, 0);
    let chest = |chest_type| {
        let mut props = ChestLikeProperties::default(&Block::CHEST);
        props.facing = HorizontalFacing::North;
        props.r#type = chest_type;
        props.to_state_id(&Block::CHEST)
    };
    place(&world, left, &Block::STONE);
    world.set_block_state(&left, chest(ChestType::Left), BlockFlags::NOTIFY_ALL);
    world.set_block_state(&right, chest(ChestType::Right), BlockFlags::NOTIFY_ALL);
    player
        .living_entity
        .entity
        .set_pos(Vector3::new(37_101.0, 100.0, 2.5));

    for (broken, kept) in [(right, left), (left, right)] {
        assert!(open_block_screen(&world, &player, &Block::CHEST, kept));
        assert_eq!(
            player
                .current_screen_handler
                .lock()
                .unwrap()
                .lock()
                .unwrap()
                .window_type(),
            Some(WindowType::Generic9x6),
            "a double chest"
        );
        player.tick(support::server());
        assert!(has_open_screen(&player), "both halves in place");

        let closed_before = closes.load(Ordering::Relaxed);
        world.set_block_state(&broken, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
        player.tick(support::server());
        assert!(!has_open_screen(&player), "{broken} broken");
        assert_eq!(closes.load(Ordering::Relaxed), closed_before + 1);

        // The other half is a single chest now: rebuild the pair for the next round.
        world.set_block_state(&kept, chest(ChestType::Left), BlockFlags::NOTIFY_ALL);
        world.set_block_state(&broken, chest(ChestType::Right), BlockFlags::NOTIFY_ALL);
    }
}

/// The beacon is not in the list: its block entity has no inventory for the factory, so no beacon
/// screen opens at all.
///
/// The other block screens close under the rule of their menu: the block entity of a container
/// (`BaseContainerBlockEntity.stillValid`) or the block at the position
/// (`AbstractContainerMenu.stillValid(ContainerLevelAccess, Player, Block)`, `ItemCombinerMenu`
/// for the anvil and the smithing table), within the block interaction range plus 4 blocks.
#[test]
fn the_other_block_screens_close_on_the_next_player_tick_when_the_block_is_gone_or_far() {
    let _serial = support::serial();
    let world = support::world();
    let player = support::player("OtherScreenTicker");
    let closes = count_inventory_closes("OtherScreenTicker");

    for (index, block) in [
        &Block::CRAFTING_TABLE,
        &Block::ANVIL,
        &Block::CHIPPED_ANVIL,
        &Block::DAMAGED_ANVIL,
        &Block::ENCHANTING_TABLE,
        &Block::GRINDSTONE,
        &Block::LOOM,
        &Block::CARTOGRAPHY_TABLE,
        &Block::SMITHING_TABLE,
        &Block::STONECUTTER,
        &Block::FURNACE,
        &Block::SMOKER,
        &Block::BLAST_FURNACE,
        &Block::BREWING_STAND,
        &Block::HOPPER,
        &Block::DISPENSER,
        &Block::DROPPER,
        &Block::CRAFTER,
    ]
    .into_iter()
    .enumerate()
    {
        let x = 37_200 + 4 * index as i32;
        let pos = BlockPos::new(x, 100, 0);
        let name = block.name;
        let player_at = |z: f64| {
            player
                .living_entity
                .entity
                .set_pos(Vector3::new(f64::from(x) + 0.5, 100.0, z));
        };
        place(&world, pos, block);
        let closed_before = closes.load(Ordering::Relaxed);

        player_at(2.5);
        assert!(open_block_screen(&world, &player, block, pos), "{name}");
        player.tick(support::server());
        assert!(has_open_screen(&player), "{name}: in reach");

        player_at(30.0);
        player.tick(support::server());
        assert!(!has_open_screen(&player), "{name}: far");

        player_at(2.5);
        assert!(open_block_screen(&world, &player, block, pos), "{name}");
        world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
        player.tick(support::server());
        assert!(!has_open_screen(&player), "{name}: broken");
        assert_eq!(closes.load(Ordering::Relaxed), closed_before + 2, "{name}");
    }
}

/// The items of a crafting screen go back to the player when the server closes it
/// (`AbstractContainerMenu.removed` -> `clearContainer`).
#[test]
fn a_crafting_table_screen_that_the_server_closes_returns_its_items() {
    let _serial = support::serial();
    let world = support::world();
    let player = support::player("CraftingTableTicker");
    let pos = BlockPos::new(37_400, 100, 0);
    place(&world, pos, &Block::CRAFTING_TABLE);
    player
        .living_entity
        .entity
        .set_pos(Vector3::new(37_400.5, 100.0, 2.5));
    let count_diamonds = || {
        (0..player.inventory().size())
            .map(|slot| player.inventory().get_stack(slot))
            .filter(|stack| stack.item.id == Item::DIAMOND.id)
            .map(|stack| u32::from(stack.item_count))
            .sum::<u32>()
    };
    let before = count_diamonds();

    assert!(open_block_screen(
        &world,
        &player,
        &Block::CRAFTING_TABLE,
        pos
    ));
    let handler = player.current_screen_handler.lock().unwrap().clone();
    // Slot 0 is the result, slots 1 to 9 are the grid.
    let grid_slot = handler.lock().unwrap().get_behaviour().slots[1].clone();
    grid_slot.set_stack(ItemStack::new(3, &Item::DIAMOND));
    assert_eq!(count_diamonds(), before);
    world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
    player.tick(support::server());

    assert!(!has_open_screen(&player));
    assert_eq!(count_diamonds(), before + 3);
}

/// A lectern without its book has no valid screen (`LecternBlockEntity.stillValid`: the block
/// entity and `hasBook`).
#[test]
fn a_lectern_screen_closes_on_the_next_player_tick_when_the_book_is_gone() {
    let _serial = support::serial();
    let world = support::world();
    let player = support::player("LecternTicker");
    let pos = BlockPos::new(37_500, 100, 0);
    place(&world, pos, &Block::STONE);
    let mut props = LecternLikeProperties::default(&Block::LECTERN);
    props.has_book = true;
    world.set_block_state(
        &pos,
        props.to_state_id(&Block::LECTERN),
        BlockFlags::NOTIFY_ALL,
    );
    let lectern = Arc::downcast::<LecternBlockEntity>(world.get_block_entity(&pos).unwrap())
        .ok()
        .unwrap();
    lectern
        .clone()
        .book_inventory()
        .set_stack(0, ItemStack::new(1, &Item::WRITABLE_BOOK));
    player
        .living_entity
        .entity
        .set_pos(Vector3::new(37_500.5, 100.0, 2.5));

    assert!(open_block_screen(&world, &player, &Block::LECTERN, pos));
    player.tick(support::server());
    assert!(has_open_screen(&player), "with the book");

    lectern
        .book_inventory()
        .set_stack(0, ItemStack::EMPTY.clone());
    player.tick(support::server());
    assert!(!has_open_screen(&player), "without the book");
}

/// `EnderDragon.tickDeath` removes the dragon and then emits `entity_die` on the tick where
/// `dragonDeathTime` reaches 200. The event has the dragon as its cause and no earlier tick emits it.
#[test]
fn the_end_of_the_dragon_death_sequence_emits_entity_die() {
    let _serial = support::serial();
    let world = support::world();
    let x = 36_400.0;
    let dragon = spawn(
        &world,
        &EntityType::ENDER_DRAGON,
        Vector3::new(x, 100.0, 0.5),
    );
    let id = dragon.get_entity().entity_id;
    let seen = watch(x);
    // A dragon saved two ticks before the end of its death sequence.
    let mut nbt = pumpkin_nbt::compound::NbtCompound::new();
    nbt.put_int("DragonDeathTime", 198);
    dragon.read_custom_nbt(&nbt);
    dragon.get_living_entity().unwrap().set_health(0.0);

    dragon.tick(dragon.as_ref(), support::server());
    assert!(!dragon.get_entity().is_removed());
    assert!(deaths(&seen).is_empty(), "the sequence is not over");

    dragon.tick(dragon.as_ref(), support::server());
    assert!(dragon.get_entity().is_removed());
    assert_eq!(deaths(&seen), [Some(id)]);
}

/// The landing of vanilla 26.4 `Entity.move` on `block` at the vertical speed `speed`: a vertical
/// collision below the entity, then `Entity.restituteMovementAfterCollisions`.
fn land_on(entity: &dyn EntityBase, block: &'static Block, speed: f64) {
    entity
        .get_entity()
        .velocity
        .store(Vector3::new(0.0, speed, 0.0));
    entity
        .get_entity()
        .vertical_collision
        .store(true, std::sync::atomic::Ordering::Relaxed);
    pumpkin_core::entity::bouncy::restitute_movement_after_collisions(
        entity,
        block,
        block.default_state,
        false,
        false,
        true,
        Vector3::new(0.0, speed / 2.0, 0.0),
    );
}
