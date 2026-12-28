//! The chunk sets of a player: the chunks that load at the server view distance, with their
//! entities, the chunks that the server sends at the client view distance, and the vanilla
//! spawning chunks, where natural spawning, inhabited time and thunder run. The server of this
//! binary runs at view and simulation distance 10, the vanilla defaults.
#![expect(clippy::unwrap_used, reason = "a test fails on the first error")]

mod support;

use std::{
    num::NonZero,
    sync::{Arc, atomic::Ordering::Relaxed},
    thread::sleep,
    time::{Duration, Instant},
};

use pumpkin_config::AdvancedConfiguration;
use pumpkin_core::{
    entity::{EntityBase, player::Player, r#type::from_type},
    net::PlayerConfig,
    world::{World, chunker},
};
use pumpkin_data::{
    entity::EntityType,
    game_rules::{GameRule, GameRuleValue},
};
use pumpkin_util::{
    GameMode,
    math::{vector2::Vector2, vector3::Vector3},
};
use pumpkin_world::{chunk_system::ChunkLoading, cylindrical_chunk_iterator::Cylindrical};

const SERVER_VIEW_DISTANCE: u8 = 10;

const fn configure(advanced: &mut AdvancedConfiguration) {
    let distance = NonZero::new(SERVER_VIEW_DISTANCE).unwrap();
    advanced.networking.java.view_distance = distance;
    advanced.networking.java.simulation_distance = distance;
}

fn world() -> Arc<World> {
    let _ = support::CONFIGURE.set(configure);
    support::world()
}

/// Joins a player with the client view distance `view_distance` and adds its chunk tickets.
fn player(name: &str, view_distance: u8) -> Arc<Player> {
    let world = world();
    let player = support::player(name);
    player.config.store(Arc::new(PlayerConfig {
        view_distance: NonZero::new(view_distance).unwrap(),
        ..PlayerConfig::default()
    }));
    chunker::update_position(&player);
    world.update_active_chunks();
    player
}

fn remove(player: &Arc<Player>) {
    let world = world();
    support::RUNTIME.block_on(world.remove_player(player, false));
    player.clean_up_chunk_tickets();
    world.update_active_chunks();
}

/// Waits until `done` holds, and lets the world see the loaded chunk changes meanwhile.
fn wait_until(what: &str, mut done: impl FnMut(&World) -> bool) {
    let world = world();
    let deadline = Instant::now() + support::SLOW_RUNNER;
    loop {
        world.update_active_chunks();
        if done(&world) {
            return;
        }
        assert!(Instant::now() < deadline, "{what}");
        sleep(Duration::from_millis(10));
    }
}

fn wait_until_loaded(chunks: &[Vector2<i32>]) {
    wait_until("the chunks did not load", |world| {
        chunks
            .iter()
            .all(|chunk| world.level.is_chunk_loaded(chunk))
    });
}

/// Waits until `chunks` tick. Vanilla `ChunkMap.prepareTickingChunk`: a chunk starts to tick when
/// its neighbours are loaded and its post-processing marks ran.
fn wait_until_ticking(chunks: &[Vector2<i32>]) {
    wait_until("the marks of the chunks did not run", |world| {
        chunks.iter().all(|chunk| {
            world
                .level
                .read_chunk_sync(chunk, |chunk| {
                    chunk.post_processing.lock().unwrap().is_empty()
                })
                .unwrap_or(false)
        })
    });
    // A chunk without marks can be in the map before its load notice.
    world().update_active_chunks();
}

/// Waits until `chunk` and the `entity` in it are out of the memory. The records of the entities stay
/// there until a save has written them.
fn wait_until_unloaded(chunk: Vector2<i32>, entity: uuid::Uuid) {
    let saved = world();
    wait_until("the chunk of the pig did not unload", |world| {
        if world.level.is_chunk_loaded(&chunk) || world.get_entity_by_uuid(entity).is_some() {
            return false;
        }
        support::RUNTIME.block_on(saved.save()).unwrap();
        world.level.clean_entity_chunks([chunk]);
        world.level.get_entity_chunk_sync(&chunk).is_none()
    });
}

/// Moves `player` to the center of chunk `chunk` and updates its chunk tickets.
fn teleport(player: &Arc<Player>, chunk: Vector2<i32>) {
    let entity = player.get_entity();
    entity.set_pos(Vector3::new(
        f64::from(chunk.x * 16 + 8),
        200.0,
        f64::from(chunk.y * 16 + 8),
    ));
    entity.chunk_pos.store(chunk);
    chunker::update_position(player);
    world().update_active_chunks();
}

/// The loading ticket levels at `chunk`.
fn tickets(world: &World, chunk: Vector2<i32>) -> Vec<i8> {
    world
        .level
        .chunk_loading
        .lock()
        .unwrap()
        .ticket
        .get(&chunk)
        .cloned()
        .unwrap_or_default()
}

fn set_thunderstorm(world: &World, on: bool) {
    world
        .weather
        .lock()
        .unwrap()
        .set_weather_parameters(world, 0, 6000, on, on);
}

fn is_spawning_chunk(world: &World, chunk: Vector2<i32>) -> bool {
    world
        .collect_spawning_chunks()
        .iter()
        .any(|(pos, ..)| *pos == chunk)
}

/// Vanilla loads every player at the server view distance (`DistanceManager
/// .updatePlayerTickets`) and sends the chunks within the clamped client view distance
/// (`ChunkMap.getPlayerViewDistance`).
#[test]
fn a_player_loads_at_the_server_view_distance_and_receives_the_client_view_distance() {
    let _serial = support::serial();
    let world = world();
    let player = player("SmallView", 2);
    let center = player.get_entity().chunk_pos.load();

    assert!(
        player.watched_section.load() == Cylindrical::new(center, NonZero::new(2).unwrap()),
        "the sent set follows the client view distance"
    );
    // Vanilla `PLAYER_LOADING` at level 31 (entity ticking, FULL - 2) on every chunk within the
    // view distance. The simulation ticket of vanilla does not load, so the player holds no
    // other ticket.
    let view_level = ChunkLoading::get_level_from_view_distance(SERVER_VIEW_DISTANCE + 2);
    let entity_ticking = ChunkLoading::FULL_CHUNK_LEVEL - 2;
    assert_eq!(
        view_level,
        entity_ticking - i8::try_from(SERVER_VIEW_DISTANCE).unwrap()
    );
    assert_eq!(tickets(&world, center), [view_level]);
    let loading = world.level.chunk_loading.lock().unwrap();
    let level = |dx: i32, dz: i32| {
        loading
            .pos_level
            .get(&center.add_raw(dx, dz))
            .copied()
            .unwrap_or(ChunkLoading::MAX_LEVEL)
    };
    let view = i32::from(SERVER_VIEW_DISTANCE);
    for (dx, dz) in [(view, 0), (-view, view), (3, -view)] {
        assert_eq!(level(dx, dz), entity_ticking, "entity ticking at {dx} {dz}");
        assert_eq!(
            level(dx + dx.signum(), dz + dz.signum()),
            entity_ticking + 1,
            "block ticking"
        );
    }
    for (dx, dz) in [(view + 2, 0), (-view - 2, view + 2), (3, -view - 2)] {
        assert_eq!(
            level(dx, dz),
            ChunkLoading::FULL_CHUNK_LEVEL,
            "full at {dx} {dz}"
        );
    }
    assert!(level(view + 3, 0) > ChunkLoading::FULL_CHUNK_LEVEL);
    drop(loading);

    remove(&player);
    assert!(tickets(&world, center).is_empty());
}

/// Vanilla adds inhabited time only in the spawning chunks (`ServerChunkCache
/// .tickSpawningChunk`), so a forced chunk with no player near stays at its inhabited time.
#[test]
fn a_forced_chunk_without_a_player_gains_no_inhabited_time() {
    let _serial = support::serial();
    let world = world();
    let chunk = Vector2::new(40, 40);
    world.set_chunk_forced(chunk, true);
    wait_until_ticking(&[chunk]);
    assert!(world.active_chunks.read().unwrap().contains(&chunk));
    let data = world.level.loaded_chunks.get(&chunk).unwrap().clone();
    let before = data.inhabited_time.load(Relaxed);

    world.tick_chunks();
    world.tick_chunks();

    assert_eq!(data.inhabited_time.load(Relaxed), before);
    world.set_chunk_forced(chunk, false);
    world.update_active_chunks();
}

#[test]
fn a_chunk_near_a_player_gains_inhabited_time_each_tick() {
    let _serial = support::serial();
    let world = world();
    let player = player("Inhabitant", 10);
    let center = player.get_entity().chunk_pos.load();
    let near = center.add_raw(2, -1);
    wait_until_ticking(&[near]);
    let data = world.level.loaded_chunks.get(&near).unwrap().clone();
    let before = data.inhabited_time.load(Relaxed);

    world.tick_chunks();
    world.tick_chunks();

    assert_eq!(data.inhabited_time.load(Relaxed), before + 2);
    remove(&player);
}

/// A forced chunk is entity ticking, but with no player near it is no spawning chunk: vanilla
/// runs no thunder (`tickSpawningChunk` -> `tickThunder`) and no spawn attempt there.
#[test]
fn a_forced_chunk_without_a_player_gets_no_thunder_and_no_spawn_attempt() {
    let _serial = support::serial();
    let world = world();
    let chunk = Vector2::new(44, 44);
    world.set_chunk_forced(chunk, true);
    wait_until_ticking(&[chunk]);
    assert!(world.active_chunks.read().unwrap().contains(&chunk));
    assert!(!is_spawning_chunk(&world, chunk));

    set_thunderstorm(&world, true);
    let before = world.thunder_rolls.load(Relaxed);
    world.tick_chunks();
    world.tick_chunks();
    assert_eq!(world.thunder_rolls.load(Relaxed), before, "no thunder roll");

    let player = player("Thunder", 10);
    let center = player.get_entity().chunk_pos.load();
    // The spawning chunks are the loaded candidates: wait for all of them, so the set stays the
    // same over both ticks.
    let candidates: Vec<_> = (-8..=8)
        .flat_map(|dx| (-8..=8).map(move |dz| center.add_raw(dx, dz)))
        .collect();
    wait_until_ticking(&candidates);
    let spawning_in_range = {
        let active = world.active_chunks.read().unwrap().clone();
        world
            .collect_spawning_chunks()
            .iter()
            .filter(|(pos, ..)| active.contains(pos))
            .count() as u64
    };
    assert!(spawning_in_range > 0);
    let before = world.thunder_rolls.load(Relaxed);
    world.tick_chunks();
    world.tick_chunks();
    assert_eq!(
        world.thunder_rolls.load(Relaxed) - before,
        2 * spawning_in_range,
        "one roll per spawning chunk in entity ticking range and tick"
    );

    set_thunderstorm(&world, false);
    remove(&player);
    world.set_chunk_forced(chunk, false);
    world.update_active_chunks();
}

/// Vanilla loads the entities of every full chunk (`ChunkMap.onFullChunkStatusChange`): a mob
/// saved 9 chunks from a client at view distance 2 loads and is in an entity ticking chunk,
/// though the server does not send its chunk.
#[test]
fn a_saved_mob_past_the_client_view_distance_loads_and_ticks() {
    let _serial = support::serial();
    let world = world();
    let chunk = Vector2::new(-300, 300);

    world.set_chunk_forced(chunk, true);
    wait_until("the entities of the forced chunk did not load", |world| {
        world.level.live_entity_chunk_positions().contains(&chunk)
    });
    let pig = from_type(
        &EntityType::PIG,
        Vector3::new(
            f64::from(chunk.x * 16 + 8),
            200.0,
            f64::from(chunk.y * 16 + 8),
        ),
        &world,
        uuid::Uuid::new_v4(),
    );
    let uuid = pig.get_entity().entity_uuid;
    assert!(world.spawn_entity(pig));
    world.set_chunk_forced(chunk, false);
    wait_until_unloaded(chunk, uuid);

    let player = player("FarSight", 2);
    teleport(&player, chunk.add_raw(-9, 0));
    wait_until("the pig did not load", |world| {
        world.get_entity_by_uuid(uuid).is_some()
    });
    assert!(world.active_chunks.read().unwrap().contains(&chunk));
    assert!(world.level.is_chunk_loaded(&chunk));
    assert!(
        !player
            .watched_section
            .load()
            .is_within_distance(chunk.x, chunk.y),
        "the server does not send the chunk of the pig"
    );

    remove(&player);
    wait_until("the pig did not unload", |world| {
        world.get_entity_by_uuid(uuid).is_none()
    });
}

/// Vanilla `ChunkMap.move` updates the ticket when only `skipPlayer` changes: a spectator
/// loads no chunks unless `spectatorsGenerateChunks` is on.
#[test]
fn the_loading_ticket_follows_the_gamemode_and_spectators_generate_chunks() {
    let _serial = support::serial();
    let world = world();
    let player = player("Watcher", 10);
    let center = player.get_entity().chunk_pos.load();
    let level = ChunkLoading::get_level_from_view_distance(SERVER_VIEW_DISTANCE + 2);
    assert_eq!(tickets(&world, center), [level]);

    // The vanilla default is true: a spectator keeps its ticket.
    assert!(player.set_gamemode(GameMode::Spectator));
    assert_eq!(tickets(&world, center), [level]);
    world.set_game_rule(
        &GameRule::SpectatorsGenerateChunks,
        GameRuleValue::Bool(false),
    );
    assert!(tickets(&world, center).is_empty());
    assert!(player.set_gamemode(GameMode::Survival));
    assert_eq!(tickets(&world, center), [level]);
    assert!(player.set_gamemode(GameMode::Spectator));
    assert!(tickets(&world, center).is_empty());
    world.set_game_rule(
        &GameRule::SpectatorsGenerateChunks,
        GameRuleValue::Bool(true),
    );
    assert_eq!(tickets(&world, center), [level]);

    remove(&player);
    assert!(tickets(&world, center).is_empty());
}

/// Vanilla `ChunkMap.collectSpawningChunks`: a candidate chunk within 8 of a player chunk is a
/// spawning chunk when the player is less than 128 blocks from its center, or when a `NeoForge`
/// ticket forces natural spawning in it.
#[test]
fn the_spawning_chunks_are_the_candidates_near_a_player_or_with_forced_natural_spawning() {
    let _serial = support::serial();
    let world = world();
    let player = player("Spawner", 10);
    let center = player.get_entity().chunk_pos.load();
    let near = center.add_raw(5, 0);
    let far_candidate = center.add_raw(8, 8);
    let outside = center.add_raw(9, 0);
    wait_until_ticking(&[center, near, far_candidate, outside]);
    let active = world.active_chunks.read().unwrap().clone();
    assert!(active.contains(&far_candidate) && active.contains(&outside));

    assert!(is_spawning_chunk(&world, center));
    assert!(is_spawning_chunk(&world, near));
    assert!(!is_spawning_chunk(&world, far_candidate));
    assert!(!is_spawning_chunk(&world, outside));

    world
        .forced_natural_spawning_chunks
        .lock()
        .unwrap()
        .extend([far_candidate, outside]);
    assert!(is_spawning_chunk(&world, far_candidate));
    assert!(
        !is_spawning_chunk(&world, outside),
        "the ticket counts only in a spawn candidate chunk"
    );
    world.forced_natural_spawning_chunks.lock().unwrap().clear();

    remove(&player);
    assert!(!is_spawning_chunk(&world, center));
}

/// Waits until `done` holds without letting the world see the loaded chunk changes.
fn wait_without_update(what: &str, mut done: impl FnMut(&World) -> bool) {
    let world = world();
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !done(&world) {
        assert!(Instant::now() < deadline, "{what}");
        sleep(Duration::from_millis(10));
    }
}

/// A chunk that loads and unloads between two updates sends both events in one batch. Vanilla
/// handles each full status change in order (`ChunkMap.onFullChunkStatusChange`), so the chunk
/// ends with no watcher of its entity chunk.
#[test]
fn a_chunk_that_loads_and_unloads_between_two_updates_keeps_no_entity_watcher() {
    let _serial = support::serial();
    let world = world();
    let chunk = Vector2::new(-200, -200);
    world.update_active_chunks();
    world.set_chunk_forced(chunk, true);
    wait_without_update("the forced chunk did not load", |world| {
        world.level.is_chunk_loaded(&chunk)
    });
    world.set_chunk_forced(chunk, false);
    wait_without_update("the chunk did not unload", |world| {
        !world.level.is_chunk_loaded(&chunk)
    });

    world.update_active_chunks();

    assert!(
        !world.level.is_chunk_watched(&chunk),
        "an unloaded chunk keeps a watcher, so its entity chunk never unloads"
    );
}

/// The loading level at `chunk`.
fn level_at(world: &World, chunk: Vector2<i32>) -> i8 {
    world
        .level
        .chunk_loading
        .lock()
        .unwrap()
        .pos_level
        .get(&chunk)
        .copied()
        .unwrap_or(ChunkLoading::MAX_LEVEL)
}

/// Saves a pig in `chunk` with a forced ticket and waits until the chunk and the pig unload.
fn save_pig(world: &Arc<World>, chunk: Vector2<i32>) -> uuid::Uuid {
    world.set_chunk_forced(chunk, true);
    wait_until("the entities of the forced chunk did not load", |world| {
        world.level.live_entity_chunk_positions().contains(&chunk)
    });
    let pig = from_type(
        &EntityType::PIG,
        Vector3::new(
            f64::from(chunk.x * 16 + 8),
            200.0,
            f64::from(chunk.y * 16 + 8),
        ),
        world,
        uuid::Uuid::new_v4(),
    );
    let uuid = pig.get_entity().entity_uuid;
    assert!(world.spawn_entity(pig));
    world.set_chunk_forced(chunk, false);
    wait_until_unloaded(chunk, uuid);
    uuid
}

/// Lets the world see the chunk changes for a second.
fn settle() {
    let world = world();
    let deadline = Instant::now() + Duration::from_secs(1);
    while Instant::now() < deadline {
        world.update_active_chunks();
        sleep(Duration::from_millis(20));
    }
}

/// Vanilla makes the entities of a chunk accessible at FULL or better
/// (`Visibility.fromFullChunkStatus`). The scheduler publishes a chunk read from disk at its
/// saved stage, also at a border level: its entities wait until the level reaches FULL and
/// unload when it drops below FULL again.
#[test]
fn the_entities_of_a_chunk_follow_its_loading_level_across_full() {
    let _serial = support::serial();
    let world = world();
    let chunk = Vector2::new(300, -300);
    let uuid = save_pig(&world, chunk);

    // At view distance 10 the chunks within 12 are FULL and the chunk at 14 is FULL + 2.
    let player = player("BorderRing", 10);
    teleport(&player, chunk.add_raw(-14, 0));
    assert_eq!(level_at(&world, chunk), ChunkLoading::FULL_CHUNK_LEVEL + 2);
    wait_until("the border chunk was not published", |world| {
        world.level.is_chunk_loaded(&chunk)
    });
    settle();
    assert!(
        world.get_entity_by_uuid(uuid).is_none(),
        "the pig of a chunk above FULL is live"
    );

    teleport(&player, chunk.add_raw(-12, 0));
    assert_eq!(level_at(&world, chunk), ChunkLoading::FULL_CHUNK_LEVEL);
    wait_until("the pig did not load at FULL", |world| {
        world.get_entity_by_uuid(uuid).is_some()
    });

    teleport(&player, chunk.add_raw(-14, 0));
    wait_until("the pig did not unload below FULL", |world| {
        world.get_entity_by_uuid(uuid).is_none() && !world.level.is_chunk_watched(&chunk)
    });
    remove(&player);
}

/// Vanilla loads entities only when a chunk becomes full. A spectator with
/// `spectatorsGenerateChunks` off loads no chunks but watches its view: the entities of the
/// chunks it watches stay saved.
#[test]
fn a_spectator_that_generates_no_chunks_loads_no_entities() {
    let _serial = support::serial();
    let world = world();
    let chunk = Vector2::new(-500, 500);
    let uuid = save_pig(&world, chunk);
    world.set_game_rule(
        &GameRule::SpectatorsGenerateChunks,
        GameRuleValue::Bool(false),
    );
    let player = player("NoLoadSpectator", 10);
    assert!(player.set_gamemode(GameMode::Spectator));

    teleport(&player, chunk);
    assert!(world.level.is_chunk_watched(&chunk));
    settle();
    let loaded = world.level.is_chunk_loaded(&chunk);
    let live = world.get_entity_by_uuid(uuid).is_some();

    remove(&player);
    world.set_game_rule(
        &GameRule::SpectatorsGenerateChunks,
        GameRuleValue::Bool(true),
    );
    assert!(
        !loaded,
        "a spectator that generates no chunks loaded a chunk"
    );
    assert!(!live, "the pig of a chunk that is not loaded is live");
}

/// Vanilla `NaturalSpawner.createState` counts the mobs of full chunks only
/// (`ServerChunkCache.getFullChunk`).
#[test]
fn the_spawn_state_counts_only_the_mobs_of_full_chunks() {
    let _serial = support::serial();
    let world = world();
    let player = player("Counter", 10);
    let center = Vector2::new(400, 400);
    teleport(&player, center);
    let border = center.add_raw(14, 0);
    let full = center.add_raw(3, 0);
    wait_until_loaded(&[full]);
    assert_eq!(level_at(&world, border), ChunkLoading::FULL_CHUNK_LEVEL + 2);
    let monsters = |world: &World| {
        world
            .spawn_state
            .load()
            .mob_category_counts
            .get(&pumpkin_data::entity::MobCategory::MONSTER)
    };
    let zombie = |chunk: Vector2<i32>| {
        from_type(
            &EntityType::ZOMBIE,
            Vector3::new(
                f64::from(chunk.x * 16 + 8),
                200.0,
                f64::from(chunk.y * 16 + 8),
            ),
            &world,
            uuid::Uuid::new_v4(),
        )
    };
    world.update_active_chunks();
    let before = monsters(&world);

    assert!(world.spawn_entity(zombie(border)));
    world.update_active_chunks();
    assert_eq!(monsters(&world), before, "a zombie above FULL counts");

    assert!(world.spawn_entity(zombie(full)));
    world.update_active_chunks();
    assert_eq!(
        monsters(&world),
        before + 1,
        "the control zombie does not count"
    );
    remove(&player);
}

/// Runs `work` on another thread and fails when it does not end within `limit`: a deadlock
/// fails the test instead of hanging it.
fn within(limit: Duration, what: &str, work: impl FnOnce() + Send + 'static) {
    let (done, finished) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        work();
        let _ = done.send(());
    });
    assert!(finished.recv_timeout(limit).is_ok(), "{what}");
}

/// The cleanup of a ticket takes `Player::held_chunk_ticket` before `chunk_loading`, as the
/// ticket update does: with `chunk_loading` held, the cleanup waits holding the ticket lock.
#[test]
fn the_ticket_cleanup_takes_the_held_ticket_before_chunk_loading() {
    let _serial = support::serial();
    let world = world();
    let player = player("LockOrder", 10);
    support::RUNTIME.block_on(world.remove_player(&player, false));
    let loading = world.level.chunk_loading.lock().unwrap();
    let cleanup = {
        let player = player.clone();
        std::thread::spawn(move || player.clean_up_chunk_tickets())
    };
    let deadline = Instant::now() + Duration::from_secs(10);
    while player.held_chunk_ticket.try_lock().is_ok() {
        assert!(
            Instant::now() < deadline,
            "the cleanup waits for chunk_loading without the ticket lock"
        );
        sleep(Duration::from_millis(5));
    }
    drop(loading);
    cleanup.join().unwrap();
    world.update_active_chunks();
}

/// A change of `spectatorsGenerateChunks` updates the tickets of the spectators while
/// spectators disconnect: one lock order on both paths, so no deadlock.
#[test]
fn spectators_that_disconnect_while_spectators_generate_chunks_changes_do_not_deadlock() {
    let _serial = support::serial();
    let world = world();
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let toggler = {
        let world = world.clone();
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut on = false;
            while !stop.load(Relaxed) {
                world.set_game_rule(&GameRule::SpectatorsGenerateChunks, GameRuleValue::Bool(on));
                on = !on;
            }
        })
    };
    let center = Arc::new(std::sync::Mutex::new(None));
    let leaver_center = center.clone();
    within(
        Duration::from_secs(120),
        "a ticket update deadlocked",
        move || {
            for i in 0..200 {
                let player = player(&format!("Leaver{i}"), 10);
                *leaver_center.lock().unwrap() = Some(player.get_entity().chunk_pos.load());
                assert!(player.set_gamemode(GameMode::Spectator));
                remove(&player);
            }
        },
    );
    stop.store(true, Relaxed);
    toggler.join().unwrap();
    world.set_game_rule(
        &GameRule::SpectatorsGenerateChunks,
        GameRuleValue::Bool(true),
    );
    let center = center.lock().unwrap().unwrap();
    assert!(
        tickets(&world, center).is_empty(),
        "a spectator that left keeps a ticket"
    );
}

/// A gamemode change that reaches a player after it left its world adds no ticket: nobody
/// would remove it.
#[test]
fn a_gamemode_change_after_the_player_left_adds_no_ticket() {
    let _serial = support::serial();
    let world = world();
    let player = player("LateGamemode", 10);
    let center = player.get_entity().chunk_pos.load();
    assert!(player.set_gamemode(GameMode::Spectator));
    remove(&player);
    assert!(tickets(&world, center).is_empty());

    assert!(player.set_gamemode(GameMode::Creative));

    assert!(
        tickets(&world, center).is_empty(),
        "the late update added a ticket"
    );
}

/// A gamemode change updates only the ticket. It runs on another thread than the moves of the
/// player, so a full position update there would send the same chunk diff twice and count the
/// new chunks as watched twice.
#[test]
fn gamemode_changes_during_moves_leave_no_watched_chunk_after_the_player_leaves() {
    let _serial = support::serial();
    let world = world();
    let player = player("Mover", 10);
    let (a, b) = (Vector2::new(-600, 0), Vector2::new(-600, 3));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let switcher = {
        let player = player.clone();
        let stop = stop.clone();
        std::thread::spawn(move || {
            let mut creative = false;
            while !stop.load(Relaxed) {
                let mode = if creative {
                    GameMode::Creative
                } else {
                    GameMode::Survival
                };
                player.set_gamemode(mode);
                creative = !creative;
            }
        })
    };
    for i in 0..400 {
        teleport(&player, if i % 2 == 0 { a } else { b });
    }
    stop.store(true, Relaxed);
    switcher.join().unwrap();

    support::RUNTIME.block_on(player.remove(false));
    let deadline = Instant::now() + Duration::from_secs(60);
    let area: Vec<_> = (-14..=14)
        .flat_map(|dx| (-14..=17).map(move |dz| a.add_raw(dx, dz)))
        .collect();
    loop {
        world.update_active_chunks();
        let watched: Vec<_> = area
            .iter()
            .filter(|chunk| world.level.is_chunk_watched(chunk))
            .collect();
        if watched.is_empty() {
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{} chunks stay watched, such as {:?}",
            watched.len(),
            watched[0]
        );
        sleep(Duration::from_millis(20));
    }
}

/// The player path and the full chunk path read the same entity chunk at once: one disk read,
/// one chunk, and one loader that makes it live.
#[test]
fn two_reads_of_one_entity_chunk_share_one_chunk() {
    let _serial = support::serial();
    let world = world();
    let chunk = Vector2::new(700, -700);
    save_pig(&world, chunk);

    let mut first = world.level.receive_entity_chunks(vec![chunk]);
    let mut second = world.level.receive_entity_chunks(vec![chunk]);
    let (first, second) = support::RUNTIME.block_on(async {
        let first = first.recv().await.unwrap();
        let second = second.recv().await.unwrap();
        (first, second)
    });

    assert!(
        Arc::ptr_eq(&first.upgrade().unwrap(), &second.upgrade().unwrap()),
        "two reads made two copies of one entity chunk"
    );
}

/// Two loaders that add the same entity on two threads keep one live copy.
#[test]
fn concurrent_adds_of_one_entity_keep_one_copy() {
    let _serial = support::serial();
    let world = world();
    let position = Vector3::new(8.0, 200.0, 8.0);
    let mut duplicated = 0;
    for _ in 0..50 {
        let uuid = uuid::Uuid::new_v4();
        let barrier = Arc::new(std::sync::Barrier::new(8));
        let adders: Vec<_> = (0..8)
            .map(|_| {
                let world = world.clone();
                let barrier = barrier.clone();
                std::thread::spawn(move || {
                    let pig = from_type(&EntityType::PIG, position, &world, uuid);
                    barrier.wait();
                    world.add_entity_silent(pig);
                })
            })
            .collect();
        for adder in adders {
            adder.join().unwrap();
        }
        let copies: Vec<_> = world
            .entities
            .load()
            .iter()
            .filter(|entity| entity.get_entity().entity_uuid == uuid)
            .cloned()
            .collect();
        if copies.len() > 1 {
            duplicated += 1;
        }
        for copy in copies {
            world.remove_entity(copy.as_ref());
        }
    }
    assert_eq!(duplicated, 0, "an entity was live twice");
}

/// A record that loads while its entity is live adds no copy and returns none, so the vehicle
/// restore of the loader cannot seat a player on an entity outside the world.
#[test]
fn a_record_of_a_live_entity_loads_no_copy() {
    let _serial = support::serial();
    let world = world();
    let pig = from_type(
        &EntityType::PIG,
        Vector3::new(8.0, 200.0, 8.0),
        &world,
        uuid::Uuid::new_v4(),
    );
    let mut record = pumpkin_nbt::compound::NbtCompound::new();
    pig.write_nbt(&mut record);

    let first = world.load_chunk_entity(&record);
    let second = world.load_chunk_entity(&record);

    assert_eq!(first.len(), 1);
    assert!(second.is_empty(), "the copy that stayed out came back");
    for entity in first {
        world.remove_entity(entity.as_ref());
    }
}

/// A player that moved since the last update of the spawn candidates leaves no stale spawning
/// chunk behind: the cached Chebyshev distance shortcut holds only for the cached player chunks.
#[test]
fn a_player_that_moved_since_the_last_update_leaves_no_spawning_chunk() {
    let _serial = support::serial();
    let world = world();
    let player = player("Runner", 10);
    let old = Vector2::new(-900, -900);
    teleport(&player, old);
    wait_until_ticking(&[old]);
    assert!(is_spawning_chunk(&world, old));

    // The move does not reach `update_active_chunks`: the candidates and the ticket stay.
    let far = old.add_raw(40, 0);
    let entity = player.get_entity();
    entity.set_pos(Vector3::new(
        f64::from(far.x * 16 + 8),
        200.0,
        f64::from(far.y * 16 + 8),
    ));
    entity.chunk_pos.store(far);

    assert!(
        !is_spawning_chunk(&world, old),
        "the chunk the player left is a spawning chunk"
    );
    remove(&player);
}

/// The mobs of every natural spawning category in `chunk` (vanilla `MobCategory.MISC` holds
/// no natural spawn).
fn mobs_in(world: &World, chunk: Vector2<i32>) -> usize {
    world
        .entities
        .load()
        .iter()
        .filter(|entity| {
            let base = entity.get_entity();
            base.chunk_pos.load() == chunk
                && base.entity_type.category != &pumpkin_data::entity::MobCategory::MISC
        })
        .count()
}

/// Runs `attempts` spawning chunk ticks on `chunk` and returns the mobs that appeared in it.
fn spawn_attempts(world: &Arc<World>, chunk: Vector2<i32>, attempts: usize) -> usize {
    use pumpkin_data::entity::MobCategory;
    world.update_active_chunks();
    let data = world.level.loaded_chunks.get(&chunk).unwrap().clone();
    let state = world.spawn_state.load_full();
    let categories = vec![
        &MobCategory::MONSTER,
        &MobCategory::CREATURE,
        &MobCategory::AMBIENT,
        &MobCategory::AXOLOTLS,
        &MobCategory::UNDERGROUND_WATER_CREATURE,
        &MobCategory::WATER_CREATURE,
        &MobCategory::WATER_AMBIENT,
    ];
    let before = mobs_in(world, chunk);
    for _ in 0..attempts {
        let can_position_tick = world.can_position_tick(chunk);
        world.tick_spawning_chunk(chunk, &data, &categories, &state, true, can_position_tick);
    }
    mobs_in(world, chunk) - before
}

/// Vanilla `ServerLevel.canSpawnEntitiesInChunk` needs `WorldBorder.isWithinBounds(ChunkPos)`:
/// both corners of the chunk inside the border. No mob spawns in a chunk outside the border or
/// across it, and mobs spawn in the same chunk inside it.
#[test]
fn no_mob_spawns_in_a_chunk_outside_or_across_the_border() {
    let _serial = support::serial();
    let world = world();
    world.set_time_of_day(18000);
    let player = player("BorderSpawn", 10);
    let center = Vector2::new(1000, 1000);
    teleport(&player, center);
    // A mob spawns only within 128 blocks of a player, also in height.
    let entity = player.get_entity();
    entity.set_pos(Vector3::new(
        f64::from(center.x * 16 + 8),
        70.0,
        f64::from(center.y * 16 + 8),
    ));
    let target = center.add_raw(4, 0);
    wait_until_loaded(&[target]);
    let set_border = |diameter: f64| {
        let mut border = world.worldborder.lock().unwrap();
        border.center_x = f64::from(center.x * 16 + 8);
        border.center_z = f64::from(center.y * 16 + 8);
        border.old_diameter = diameter;
        border.new_diameter = diameter;
    };
    // The target spans x from 64 to 80 past the border center.
    set_border(100.0);
    let outside = spawn_attempts(&world, target, 30_000);
    set_border(130.0);
    let across = spawn_attempts(&world, target, 30_000);
    set_border(59_999_968.0);
    let inside = spawn_attempts(&world, target, 30_000);

    assert_eq!(outside, 0, "a mob spawned outside the border");
    assert_eq!(across, 0, "a mob spawned in a chunk across the border");
    assert!(inside > 0, "the control spawned nothing");
    remove(&player);
}

/// The Chebyshev shortcut of `World::collect_spawning_chunks` gives the set of the vanilla scan
/// (`ChunkMap.anyPlayerCloseEnoughForSpawningInternal`: a non-spectator player less than 128
/// blocks from the chunk center), for players at the corners of their chunks, a spectator and
/// two players.
#[test]
fn the_spawning_chunks_match_the_vanilla_128_block_scan() {
    let _serial = support::serial();
    let world = world();
    let centers = [
        Vector2::new(1300, 0),
        Vector2::new(1313, 3),
        Vector2::new(1288, 0),
    ];
    let first = player("CornerA", 10);
    let second = player("CornerB", 10);
    let spectator = player("CornerSpectator", 10);
    let players = [&first, &second, &spectator];
    for (player, center) in players.iter().zip(centers) {
        teleport(player, center);
    }
    assert!(spectator.set_gamemode(GameMode::Spectator));
    let candidates: Vec<_> = centers[..2]
        .iter()
        .flat_map(|center| {
            (-8..=8).flat_map(move |dx| (-8..=8).map(move |dz| center.add_raw(dx, dz)))
        })
        .collect();
    wait_until_ticking(&candidates);

    for (offset_x, offset_z) in [
        (0.001, 0.001),
        (15.999, 15.999),
        (0.001, 15.999),
        (15.999, 0.001),
        (8.0, 8.0),
    ] {
        for (player, center) in players.iter().zip(centers) {
            player.get_entity().set_pos(Vector3::new(
                f64::from(center.x * 16) + offset_x,
                200.0,
                f64::from(center.y * 16) + offset_z,
            ));
        }
        world.update_active_chunks();
        let mut spawning: Vec<_> = world
            .collect_spawning_chunks()
            .into_iter()
            .map(|(pos, ..)| pos)
            .collect();
        spawning.sort_unstable_by_key(|pos| (pos.x, pos.y));
        let positions = [
            first.get_entity().pos.load(),
            second.get_entity().pos.load(),
        ];
        let mut scan: Vec<_> = candidates
            .iter()
            .copied()
            .filter(|pos| {
                positions.iter().any(|player| {
                    let dx = f64::from(pos.x * 16 + 8) - player.x;
                    let dz = f64::from(pos.y * 16 + 8) - player.z;
                    dx * dx + dz * dz < 16384.0
                })
            })
            .collect();
        scan.sort_unstable_by_key(|pos| (pos.x, pos.y));
        scan.dedup();
        assert_eq!(spawning, scan, "offset {offset_x} {offset_z}");
    }
    for player in players {
        remove(player);
    }
}
