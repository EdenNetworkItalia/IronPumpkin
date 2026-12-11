//! The chunk sets of a player when the simulation distance is below the view distance. The
//! server of this binary runs at view distance 10 and simulation distance 4.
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
use pumpkin_data::entity::MobCategory;
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
use pumpkin_world::chunk_system::ChunkLoading;

const fn configure(advanced: &mut AdvancedConfiguration) {
    advanced.networking.java.view_distance = NonZero::new(10).unwrap();
    advanced.networking.java.simulation_distance = NonZero::new(4).unwrap();
}

fn world() -> Arc<World> {
    let _ = support::CONFIGURE.set(configure);
    support::world()
}

/// Joins a player at the surface of chunk `chunk`: a mob spawns only within 128 blocks of a
/// player, also in height.
fn player(name: &str, chunk: Vector2<i32>) -> Arc<Player> {
    let world = world();
    let player = support::player(name);
    player.config.store(Arc::new(PlayerConfig {
        view_distance: NonZero::new(10).unwrap(),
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

fn mobs_in(world: &World, chunk: Vector2<i32>) -> usize {
    world
        .entities
        .load()
        .iter()
        .filter(|entity| {
            let base = entity.get_entity();
            base.chunk_pos.load() == chunk && base.entity_type.category != &MobCategory::MISC
        })
        .count()
}

/// Runs `attempts` spawning chunk ticks on `chunk` with the arguments of `World::tick_chunks`
/// and returns the mobs that appeared in it.
fn spawn_attempts(world: &Arc<World>, chunk: Vector2<i32>, attempts: usize) -> usize {
    world.update_active_chunks();
    let in_simulation = world.active_chunks.read().unwrap().contains(&chunk);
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
    let can_position_tick = world.can_position_tick(chunk);
    let before = mobs_in(world, chunk);
    for _ in 0..attempts {
        world.tick_spawning_chunk(
            chunk,
            &data,
            &categories,
            &state,
            in_simulation,
            can_position_tick,
        );
    }
    mobs_in(world, chunk) - before
}

/// The ticking sets stop at the simulation distance: entity ticking to 4, block ticking to 5,
/// while the loading ticket keeps the chunks entity ticking to the view distance.
#[test]
fn the_ticking_sets_stop_at_the_simulation_distance() {
    let _serial = support::serial();
    let world = world();
    let center = Vector2::new(0, 0);
    let _player = player("LowSimulation", center);

    let entity = world.active_chunks.read().unwrap().clone();
    let block = world.block_ticking_chunks.read().unwrap().clone();
    assert!(entity.contains(&center.add_raw(4, 0)) && !entity.contains(&center.add_raw(5, 0)));
    assert!(block.contains(&center.add_raw(5, 0)) && !block.contains(&center.add_raw(6, 0)));
    assert_eq!(
        level_at(&world, center.add_raw(10, 0)),
        ChunkLoading::FULL_CHUNK_LEVEL - 2
    );
    assert_eq!(
        level_at(&world, center.add_raw(12, 0)),
        ChunkLoading::FULL_CHUNK_LEVEL
    );
}

/// Vanilla `ServerLevel.canSpawnEntitiesInChunk` checks `canPositionTick`, the loading level,
/// not the simulation distance. A spawning chunk 6 from the player is past the simulation
/// distance 4 and entity ticking by the view distance 10: mobs spawn there.
#[test]
fn mobs_spawn_past_the_simulation_distance_where_the_loading_level_is_entity_ticking() {
    let _serial = support::serial();
    let world = world();
    world.set_time_of_day(18000);
    let center = Vector2::new(0, 0);
    let _player = player("SpawnPastSimulation", center);
    let target = center.add_raw(6, 0);
    wait_until("the target chunk did not load", |world| {
        world.level.is_chunk_loaded(&target)
    });
    assert!(!world.active_chunks.read().unwrap().contains(&target));
    assert!(
        world
            .collect_spawning_chunks()
            .iter()
            .any(|(pos, ..)| *pos == target)
    );
    assert!(world.can_position_tick(target));

    assert!(
        spawn_attempts(&world, target, 30_000) > 0,
        "no mob spawned at loading level {}",
        level_at(&world, target)
    );
}
