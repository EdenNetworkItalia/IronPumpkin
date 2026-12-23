//! `BlockEvent.FarmlandTrampleEvent`, `EntityEvent.EnteringSection` and
//! `EntityEvent.EntityConstructing` of `NeoForge` as Pumpkin events, against a server of the
//! support module.
//!
//! Each test works at its own position and filters its handlers by its own entities, because
//! the handlers stay registered on the shared server.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    clippy::panic,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use pumpkin_core::{
    block::RandomTickArgs,
    entity::{EntityBase, r#type::from_type},
    net::ClientPlatform,
    plugin::{
        BoxFuture, EventHandler, EventPriority, Payload,
        entity::entity_change_block::EntityChangeBlockEvent,
        level::{
            BlockEventFarmlandTrampleEvent, EntityEventEnteringSection,
            EntityEventEntityConstructing,
        },
    },
    server::Server,
};
use pumpkin_data::{Block, BlockStateId, entity::EntityType};
use pumpkin_protocol::{VarInt, java::server::play::SConfirmTeleport};
use pumpkin_util::{
    GameMode,
    math::{position::BlockPos, vector3::Vector3},
    permission::PermissionLvl,
};
use pumpkin_world::world::BlockFlags;
use uuid::Uuid;

type Log = Arc<Mutex<Vec<String>>>;

fn log() -> Log {
    Arc::new(Mutex::new(Vec::new()))
}

fn push(log: &Log, entry: impl Into<String>) {
    log.lock().unwrap().push(entry.into());
}

fn entries(log: &Log) -> Vec<String> {
    log.lock().unwrap().clone()
}

/// A blocking handler that runs a closure on the event.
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

/// Registers a blocking handler for `E` with priority `Normal` and without receive-canceled.
fn on<E, F>(handler: F)
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync + 'static,
{
    support::server().plugin_manager.register_with::<E, _>(
        Arc::new(Blocking(handler, PhantomData)),
        EventPriority::Normal,
        true,
        false,
    );
}

/// Loads the chunk of `pos` for the rest of the process.
fn load(pos: BlockPos) {
    let world = support::world();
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
}

/// Loads the chunk of `pos` and sets `pos` to `state`.
fn set(pos: BlockPos, state: BlockStateId) {
    load(pos);
    support::world().set_block_state(&pos, state, BlockFlags::empty());
}

/// A position of the test `slot`, out of the spawn protection and away from the other tests.
/// The blocks around it in x and z stay in one chunk.
fn spot(slot: i32) -> BlockPos {
    let spawn = support::world().get_spawn_location().0;
    let protection = i32::try_from(support::server().basic_config.spawn_protection).unwrap();
    let x = (spawn.0.x + protection + 32).div_euclid(16) * 16 + slot * 16 + 8;
    BlockPos::new(x, 120, 8)
}

fn center(pos: BlockPos) -> Vector3<f64> {
    Vector3::new(
        f64::from(pos.0.x) + 0.5,
        f64::from(pos.0.y),
        f64::from(pos.0.z) + 0.5,
    )
}

/// Creates an entity of `entity_type` at `pos` and spawns it.
fn spawn(entity_type: &'static EntityType, pos: Vector3<f64>) -> Arc<dyn EntityBase> {
    let entity = from_type(entity_type, pos, &support::world(), Uuid::new_v4());
    assert!(support::world().spawn_entity(entity.clone()));
    entity
}

fn id(entity: &Arc<dyn EntityBase>) -> i32 {
    entity.get_entity().entity_id
}

/// The top of farmland: 15/16 of a block.
const FARMLAND_HEIGHT: f64 = 0.9375;

/// Sets farmland at `pos` with air above it.
fn farmland(pos: BlockPos) {
    set(pos, Block::FARMLAND.default_state.id);
    set(pos.up(), Block::AIR.default_state.id);
}

/// Puts `entity` on the farmland at `pos` and lands it there from 10 blocks: the trample roll
/// passes for any random value below 9.5.
fn land(entity: &Arc<dyn EntityBase>, pos: BlockPos) {
    let world = support::world();
    entity
        .get_entity()
        .set_pos(center(pos).add_raw(0.0, FARMLAND_HEIGHT, 0.0));
    entity.get_entity().supporting_block_pos.store(Some(pos));
    world
        .block_registry
        .on_landed_upon(&Block::FARMLAND, &world, 10.0, entity.as_ref());
}

fn is_farmland(pos: BlockPos) -> bool {
    support::world().get_block(&pos) == &Block::FARMLAND
}

/// Logs the trample and change block events of the entity `entity_id`, and cancels the trample
/// when `cancel` is set.
fn log_trample(entity_id: i32, cancel: bool) -> Log {
    let seen = log();
    let trampled = seen.clone();
    on::<BlockEventFarmlandTrampleEvent, _>(move |event| {
        if event.entity.get_entity().entity_id == entity_id {
            push(
                &trampled,
                format!(
                    "trample {} {} {}",
                    event.pos,
                    event.state.id == Block::FARMLAND.default_state.id,
                    event.fall_distance
                ),
            );
            event.cancelled = cancel;
        }
    });
    let changed = seen.clone();
    on::<EntityChangeBlockEvent, _>(move |event| {
        if event.entity_id == entity_id {
            push(
                &changed,
                format!("change {} {}", event.block_pos, event.new_block),
            );
        }
    });
    seen
}

/// Sets the `mobGriefing` game rule.
fn set_mob_griefing(value: bool) {
    support::world().level_info.rcu(|info| {
        let mut info = (**info).clone();
        info.game_rules.mob_griefing = value;
        info
    });
}

/// A player out of the spawn protection tramples farmland: the trample event fires, the
/// farmland turns to dirt and the player stands on the dirt.
#[test]
fn a_player_tramples_farmland() {
    let _serial = support::serial();
    let pos = spot(0);
    farmland(pos);
    let player = support::player("Trampler");
    player.permission_lvl.store(PermissionLvl::Zero);
    let entity: Arc<dyn EntityBase> = player;
    let seen = log_trample(id(&entity), false);

    land(&entity, pos);

    assert_eq!(
        entries(&seen),
        [
            format!("trample {pos} true 10"),
            format!("change {pos} minecraft:dirt")
        ]
    );
    assert_eq!(support::world().get_block(&pos), &Block::DIRT);
    let feet = entity.get_entity().pos.load().y;
    assert!(
        (feet - f64::from(pos.0.y + 1)).abs() < 1.0E-9,
        "the player stands at y = {feet}"
    );
}

/// A mob tramples farmland when `mobGriefing` is on, and fires nothing when it is off.
#[test]
fn a_mob_tramples_farmland_only_with_mob_griefing() {
    let _serial = support::serial();
    let pos = spot(1);
    farmland(pos);
    let zombie = spawn(&EntityType::ZOMBIE, center(pos));
    let seen = log_trample(id(&zombie), false);

    set_mob_griefing(false);
    land(&zombie, pos);
    assert!(entries(&seen).is_empty(), "{:?}", entries(&seen));
    assert!(is_farmland(pos));

    set_mob_griefing(true);
    land(&zombie, pos);
    assert_eq!(
        entries(&seen),
        [
            format!("trample {pos} true 10"),
            format!("change {pos} minecraft:dirt")
        ]
    );
    assert_eq!(support::world().get_block(&pos), &Block::DIRT);
}

/// A mob too small for the size rule does not trample farmland and fires nothing.
#[test]
fn a_small_mob_does_not_trample_farmland() {
    let _serial = support::serial();
    let pos = spot(2);
    farmland(pos);
    set_mob_griefing(true);
    let chicken = spawn(&EntityType::CHICKEN, center(pos));
    let seen = log_trample(id(&chicken), false);

    land(&chicken, pos);

    assert!(entries(&seen).is_empty(), "{:?}", entries(&seen));
    assert!(is_farmland(pos));
}

/// A cancel of the trample event keeps the farmland, and `EntityChangeBlockEvent` does not fire.
#[test]
fn cancel_farmland_trample_event() {
    let _serial = support::serial();
    let pos = spot(3);
    farmland(pos);
    set_mob_griefing(true);
    let zombie = spawn(&EntityType::ZOMBIE, center(pos));
    let seen = log_trample(id(&zombie), true);

    land(&zombie, pos);

    assert_eq!(entries(&seen), [format!("trample {pos} true 10")]);
    assert!(is_farmland(pos));
}

/// `EnteringSection` fires when an entity of the world moves into another section, with the
/// packed old and new sections; a move inside a section, or a move of an entity outside the
/// world, fires nothing.
#[test]
fn one_event_per_fire_site_entering_section() {
    let pos = spot(4);
    load(pos);
    let pig = spawn(&EntityType::PIG, center(pos));
    let outside = from_type(
        &EntityType::PIG,
        center(pos),
        &support::world(),
        Uuid::new_v4(),
    );
    let ids = [id(&pig), id(&outside)];
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<EntityEventEnteringSection, _>(move |event| {
        let entity_id = event.entity.get_entity().entity_id;
        if ids.contains(&entity_id) {
            let (old, new) = (event.old_pos(), event.new_pos());
            push(
                &seen_by_handler,
                format!(
                    "{entity_id} {},{},{} -> {},{},{} {}",
                    old.x,
                    old.y,
                    old.z,
                    new.x,
                    new.y,
                    new.z,
                    event.did_chunk_change()
                ),
            );
        }
    });
    let section_x = pos.0.x >> 4;
    let start = center(pos);

    pig.get_entity().set_pos(start.add_raw(0.0, 2.0, 0.0));
    pig.get_entity().set_pos(start.add_raw(0.0, 8.0, 0.0));
    pig.get_entity().set_pos(start.add_raw(16.0, 8.0, 0.0));
    outside.get_entity().set_pos(start.add_raw(0.0, 8.0, 0.0));

    let pig_id = id(&pig);
    assert_eq!(
        entries(&seen),
        [
            format!("{pig_id} {section_x},7,0 -> {section_x},8,0 false"),
            format!("{pig_id} {section_x},8,0 -> {},8,0 true", section_x + 1),
        ]
    );
}

/// `EntityConstructing` fires once per entity, at the end of its constructor, and the changes of
/// a handler stay on the entity.
#[test]
fn one_event_per_entity_entity_constructing() {
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<EntityEventEntityConstructing, _>(move |event| {
        if event.entity.entity_type == &EntityType::ARMADILLO {
            push(
                &seen_by_handler,
                format!(
                    "{} {}",
                    event.entity.entity_id,
                    event
                        .entity
                        .tick_count
                        .load(std::sync::atomic::Ordering::Relaxed)
                ),
            );
            event
                .entity
                .scoreboard_tags
                .lock()
                .unwrap()
                .insert("constructed".to_owned());
        }
    });
    let pos = center(spot(5));

    let first = from_type(
        &EntityType::ARMADILLO,
        pos,
        &support::world(),
        Uuid::new_v4(),
    );
    let second = from_type(
        &EntityType::ARMADILLO,
        pos,
        &support::world(),
        Uuid::new_v4(),
    );

    assert_eq!(
        entries(&seen),
        [format!("{} 0", id(&first)), format!("{} 0", id(&second))]
    );
    assert!(
        first
            .get_entity()
            .scoreboard_tags
            .lock()
            .unwrap()
            .contains("constructed")
    );
}

/// Vanilla `FarmlandBlock.turnToDirt` in the random tick: dry farmland turns to dirt and pushes
/// the entity on it up onto the dirt.
#[test]
fn dry_farmland_turns_to_dirt_and_pushes_the_entity_up() {
    let pos = spot(6);
    farmland(pos);
    let pig = spawn(
        &EntityType::PIG,
        center(pos).add_raw(0.0, FARMLAND_HEIGHT, 0.0),
    );
    let world = support::world();

    random_tick_farmland(pos);

    assert_eq!(world.get_block(&pos), &Block::DIRT);
    let feet = pig.get_entity().pos.load().y;
    assert!(
        (feet - f64::from(pos.0.y + 1)).abs() < 1.0E-9,
        "the pig stands at y = {feet}"
    );
}

/// Runs the random tick of the farmland at `pos`.
fn random_tick_farmland(pos: BlockPos) {
    let world = support::world();
    support::server()
        .block_registry
        .get_pumpkin_block(Block::FARMLAND.id)
        .unwrap()
        .random_tick(RandomTickArgs {
            world: &world,
            block: &Block::FARMLAND,
            state_id: world.get_block_state_id(&pos),
            position: &pos,
        });
}

/// Vanilla `Block.pushEntitiesUp` reads `getEntities(null, box)`, which skips spectators: a
/// spectator on farmland that turns to dirt stays where it is.
#[test]
fn a_spectator_on_farmland_that_turns_to_dirt_is_not_pushed_up() {
    let _serial = support::serial();
    let pos = spot(7);
    farmland(pos);
    let player = support::player("Ghost");
    player.gamemode.store(GameMode::Spectator);
    let feet = f64::from(pos.0.y) + FARMLAND_HEIGHT;
    player
        .get_entity()
        .set_pos(center(pos).add_raw(0.0, FARMLAND_HEIGHT, 0.0));

    random_tick_farmland(pos);

    assert_eq!(support::world().get_block(&pos), &Block::DIRT);
    let after = player.get_entity().pos.load().y;
    assert!(
        (after - feet).abs() < 1.0E-9,
        "the spectator moved from y = {feet} to y = {after}"
    );
}

/// Vanilla `Shapes.collide` moves an entity up only onto the top of the dirt: an entity whose
/// feet are below the farmland block, with its box through the added part, does not move.
#[test]
fn an_entity_with_its_feet_below_the_farmland_is_not_pushed_up() {
    let pos = spot(8);
    farmland(pos);
    let feet = f64::from(pos.0.y) - 1.0;
    let zombie = spawn(&EntityType::ZOMBIE, center(pos).add_raw(0.0, -1.0, 0.0));
    let top = zombie.get_entity().bounding_box.load().max.y;
    assert!(top > f64::from(pos.0.y) + FARMLAND_HEIGHT, "box top {top}");

    random_tick_farmland(pos);

    assert_eq!(support::world().get_block(&pos), &Block::DIRT);
    let after = zombie.get_entity().pos.load().y;
    assert!(
        (after - feet).abs() < 1.0E-9,
        "the zombie moved from y = {feet} to y = {after}"
    );
}

/// A player in the spawn protection does not trample farmland and fires nothing; an operator of
/// level 4 is out of the protection and tramples it.
#[test]
fn a_player_in_the_spawn_protection_does_not_trample_farmland() {
    let _serial = support::serial();
    let spawn = support::world().get_spawn_location().0;
    let pos = BlockPos::new(spawn.0.x, 120, spawn.0.z);
    farmland(pos);
    let player = support::player("Visitor");
    player.permission_lvl.store(PermissionLvl::Zero);
    let entity: Arc<dyn EntityBase> = player.clone();
    let seen = log_trample(id(&entity), false);

    land(&entity, pos);
    assert!(entries(&seen).is_empty(), "{:?}", entries(&seen));
    assert!(is_farmland(pos));

    player.permission_lvl.store(PermissionLvl::Four);
    land(&entity, pos);
    assert_eq!(
        entries(&seen),
        [
            format!("trample {pos} true 10"),
            format!("change {pos} minecraft:dirt")
        ]
    );
    assert_eq!(support::world().get_block(&pos), &Block::DIRT);
}

/// Spawns `count` pigs far from the other tests, so the entity index of the world is large.
fn crowd(count: usize, base: Vector3<f64>) -> Vec<Arc<dyn EntityBase>> {
    (0..count)
        .map(|i| {
            let (x, z) = ((i % 64) as f64 * 3.0, (i / 64) as f64 * 3.0);
            spawn(&EntityType::PIG, base.add_raw(x, 0.0, z))
        })
        .collect()
}

/// Moves `count` new pigs that are not in the world into another section, and spawns each one
/// after its move, as the chunk entity load does. Returns the time of the loop.
fn move_then_spawn(count: usize, base: Vector3<f64>) -> Duration {
    let start = Instant::now();
    for i in 0..count {
        let pig = from_type(
            &EntityType::PIG,
            Vector3::default(),
            &support::world(),
            Uuid::new_v4(),
        );
        pig.get_entity()
            .set_pos(base.add_raw(-64.0 - (i % 32) as f64, 0.0, -64.0));
        assert!(support::world().spawn_entity(pig));
    }
    start.elapsed()
}

/// `EnteringSection` fires only for an entity in a world, as the `EntityInLevelCallback` of
/// vanilla: the move of an entity that is not in a world yet does not search the entities of
/// the world. The time of the loop with a handler stays close to the time without one.
#[test]
fn a_section_change_of_an_entity_outside_the_world_does_not_search_the_world() {
    const LOADS: usize = 400;
    let base = Vector3::new(100_000.5, 70.0, 100_000.5);
    let _crowd = crowd(4000, base);
    move_then_spawn(LOADS, base);
    let without = move_then_spawn(LOADS, base);
    on::<EntityEventEnteringSection, _>(|_event| {});
    let with = move_then_spawn(LOADS, base);
    assert!(
        with < without * 4 + Duration::from_millis(100),
        "{LOADS} moves and spawns take {with:?} with a handler and {without:?} without one"
    );
}

/// The confirm of a teleport sets the position of the player without the lock of the awaited
/// teleport: an `EnteringSection` handler of that move can teleport the player again. The
/// confirm carries the id of the last teleport, as vanilla 26.4
/// `ServerGamePacketListenerImpl.handleAcceptTeleportPacket` accepts only `awaitingTeleport`.
#[test]
fn an_entering_section_handler_teleports_the_player_of_a_teleport_confirm() {
    let _serial = support::serial();
    let pos = spot(9);
    load(pos);
    let player = support::player("Jumper");
    let start = center(pos);
    player.get_entity().set_pos(start);
    let confirmed = start.add_raw(0.0, 32.0, 0.0);
    let again = start.add_raw(0.0, 64.0, 0.0);
    let teleport_id = VarInt(player.start_teleport(confirmed));

    let player_id = player.get_entity().entity_id;
    let teleported = Arc::new(AtomicBool::new(false));
    let once = teleported.clone();
    on::<EntityEventEnteringSection, _>(move |event| {
        if event.entity.get_entity().entity_id == player_id && !once.swap(true, Ordering::SeqCst) {
            event
                .entity
                .get_player()
                .unwrap()
                .request_teleport(again, 0.0, 0.0);
        }
    });

    let (done, finished) = std::sync::mpsc::channel();
    let confirming = player.clone();
    std::thread::spawn(move || {
        let ClientPlatform::Java(client) = confirming.client.as_ref() else {
            panic!("the test player is a Java player");
        };
        client.handle_confirm_teleport(
            &confirming,
            &SConfirmTeleport {
                teleport_id,
                position: confirmed,
                yaw: 0.0,
                pitch: 0.0,
            },
        );
        done.send(()).unwrap();
    });

    finished
        .recv_timeout(support::SLOW_RUNNER)
        .expect("the teleport confirm did not return");
    assert!(teleported.load(Ordering::SeqCst));
    assert_eq!(player.get_entity().pos.load(), again);
    let awaited = player.awaiting_teleport.lock().unwrap().map(|(_, to)| to);
    assert_eq!(awaited, Some(again));
}
