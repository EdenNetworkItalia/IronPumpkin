//! The chunk sets of a player: the chunks that load at the server view distance, the chunks that
//! the server sends at the client view distance, and the vanilla spawning chunks, where natural
//! spawning, inhabited time and thunder run. The server of this binary runs at view and
//! simulation distance 10, the vanilla defaults.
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
    entity::{EntityBase, player::Player},
    net::PlayerConfig,
    world::{World, chunker},
};
use pumpkin_util::math::vector2::Vector2;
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
    player.clean_up_chunk_tickets(&world.level);
    world.update_active_chunks();
}

fn wait_until_loaded(chunks: &[Vector2<i32>]) {
    let world = world();
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !chunks
        .iter()
        .all(|chunk| world.level.is_chunk_loaded(chunk))
    {
        assert!(Instant::now() < deadline, "the chunks did not load");
        sleep(Duration::from_millis(10));
    }
}

fn is_spawning_chunk(world: &World, chunk: Vector2<i32>) -> bool {
    world
        .collect_spawning_chunks()
        .iter()
        .any(|(pos, _)| *pos == chunk)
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
    let loading = world.level.chunk_loading.lock().unwrap();
    let view_level = ChunkLoading::get_level_from_view_distance(SERVER_VIEW_DISTANCE + 1);
    assert!(loading.ticket[&center].contains(&view_level));
    let level = |dx: i32, dz: i32| {
        loading
            .pos_level
            .get(&center.add_raw(dx, dz))
            .copied()
            .unwrap_or(ChunkLoading::MAX_LEVEL)
    };
    let edge = i32::from(SERVER_VIEW_DISTANCE) + 1;
    for (dx, dz) in [(edge, 0), (-edge, edge), (3, -edge)] {
        assert!(level(dx, dz) <= ChunkLoading::FULL_CHUNK_LEVEL, "{dx} {dz}");
    }
    assert!(level(edge + 1, 0) > ChunkLoading::FULL_CHUNK_LEVEL);
    drop(loading);

    remove(&player);
    assert!(
        world
            .level
            .chunk_loading
            .lock()
            .unwrap()
            .ticket
            .get(&center)
            .is_none_or(Vec::is_empty)
    );
}

/// Vanilla adds inhabited time only in the spawning chunks (`ServerChunkCache
/// .tickSpawningChunk`), so a forced chunk with no player near stays at its inhabited time.
#[test]
fn a_forced_chunk_without_a_player_gains_no_inhabited_time() {
    let _serial = support::serial();
    let world = world();
    let chunk = Vector2::new(40, 40);
    world.set_chunk_forced(chunk, true);
    wait_until_loaded(&[chunk]);
    world.update_active_chunks();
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
    wait_until_loaded(&[center, near]);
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
    wait_until_loaded(&[chunk]);
    world.update_active_chunks();

    assert!(world.active_chunks.read().unwrap().contains(&chunk));
    assert!(!is_spawning_chunk(&world, chunk));

    world.set_chunk_forced(chunk, false);
    world.update_active_chunks();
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
    wait_until_loaded(&[center, near, far_candidate, outside]);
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
