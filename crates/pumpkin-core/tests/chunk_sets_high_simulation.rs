//! The chunk sets of a player when the simulation distance is above the view distance. The
//! server of this binary runs at view distance 4 and simulation distance 8.
#![expect(clippy::unwrap_used, reason = "a test fails on the first error")]

mod support;

use std::{
    num::NonZero,
    sync::Arc,
    thread::sleep,
    time::{Duration, Instant},
};

use pumpkin_config::AdvancedConfiguration;
use pumpkin_core::{
    entity::{EntityBase, player::Player},
    net::PlayerConfig,
    world::{World, chunker},
};
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
use pumpkin_world::chunk_system::ChunkLoading;

const fn configure(advanced: &mut AdvancedConfiguration) {
    advanced.networking.java.view_distance = NonZero::new(4).unwrap();
    advanced.networking.java.simulation_distance = NonZero::new(8).unwrap();
}

fn world() -> Arc<World> {
    let _ = support::CONFIGURE.set(configure);
    support::world()
}

/// Joins a player at chunk `chunk`.
fn player(name: &str, chunk: Vector2<i32>) -> Arc<Player> {
    let world = world();
    let player = support::player(name);
    player.config.store(Arc::new(PlayerConfig {
        view_distance: NonZero::new(4).unwrap(),
        ..PlayerConfig::default()
    }));
    let entity = player.get_entity();
    entity.set_pos(Vector3::new(
        f64::from(chunk.x * 16 + 8),
        70.0,
        f64::from(chunk.y * 16 + 8),
    ));
    entity.chunk_pos.store(chunk);
    chunker::update_position(&player);
    world.update_active_chunks();
    player
}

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

/// Vanilla ticks an entity only where its section is ticking (loading level 31) and a chunk's
/// blocks only where `ChunkHolder.getTickingChunk` exists (loading level 32). At view distance 4
/// the ticket makes the chunks entity ticking to 4, block ticking to 5 and full to 6: the
/// simulation square of 8 ticks no further.
#[test]
fn the_loading_level_limits_the_ticking_sets_past_the_view_distance() {
    let _serial = support::serial();
    let world = world();
    let center = Vector2::new(0, 0);
    let _player = player("HighSimulation", center);
    let full_ring = center.add_raw(6, 0);
    wait_until("the full ring did not load", |world| {
        world.level.is_chunk_loaded(&full_ring)
    });
    assert_eq!(level_at(&world, full_ring), ChunkLoading::FULL_CHUNK_LEVEL);

    let entity = world.active_chunks.read().unwrap().clone();
    let block = world.block_ticking_chunks.read().unwrap().clone();
    assert!(entity.contains(&center.add_raw(4, 4)));
    assert!(
        !entity.contains(&center.add_raw(5, 0)),
        "a block ticking chunk ticks entities"
    );
    assert!(block.contains(&center.add_raw(5, -5)));
    assert!(
        !entity.contains(&full_ring) && !block.contains(&full_ring),
        "a chunk that is only full ticks"
    );
    assert_eq!(entity.len(), 9 * 9);
    assert_eq!(block.len(), 11 * 11);
}
