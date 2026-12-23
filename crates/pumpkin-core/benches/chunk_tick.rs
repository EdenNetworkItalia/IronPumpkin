//! The per-tick cost of the ticking chunk sets and of the chunk tick: `update_active_chunks` when
//! nothing changed, and `tick_chunks` over loaded empty chunks. 441 forced chunks (21 x 21) stand
//! for the area of one player at simulation distance 10. The last case runs on the test server
//! with 20 players far apart, each with a loading ticket and its block ticking area loaded.
#![expect(clippy::unwrap_used, reason = "a bench stops on a setup failure")]

#[path = "../tests/support/mod.rs"]
mod support;

use std::sync::{Arc, Weak};

use arc_swap::ArcSwap;
use criterion::{Criterion, criterion_group, criterion_main};
use pumpkin_config::world::LevelConfig;
use pumpkin_core::{block::registry::default_registry, entity::EntityBase, world::World};
use pumpkin_data::dimension::Dimension;
use pumpkin_util::{
    math::{vector2::Vector2, vector3::Vector3},
    world_seed::Seed,
};
use pumpkin_world::{
    chunk::ChunkData, chunk_system::ChunkLoading, level::Level, world_info::LevelData,
};

const RADIUS: i32 = 10;
const PLAYERS: i32 = 20;

/// Joins a player to the overworld of the test server at the center of chunk `center`, with a
/// loading ticket that makes the chunks within `RADIUS + 1` block ticking, and loads those
/// chunks. The ticket starts no generation: the bench does not send the change to the chunk
/// system.
fn add_player(name: &str, center: Vector2<i32>) {
    let world = support::world();
    let player = support::player(name);
    let entity = player.get_entity();
    entity.set_pos(Vector3::new(
        f64::from(center.x * 16 + 8),
        200.0,
        f64::from(center.y * 16 + 8),
    ));
    entity.chunk_pos.store(center);
    world.level.chunk_loading.lock().unwrap().add_ticket(
        center,
        ChunkLoading::get_level_from_view_distance(RADIUS as u8 + 2),
    );
    for x in -RADIUS - 1..=RADIUS + 1 {
        for z in -RADIUS - 1..=RADIUS + 1 {
            let pos = center.add_raw(x, z);
            world
                .level
                .loaded_chunks
                .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
        }
    }
}

fn bench(c: &mut Criterion) {
    let runtime = tokio::runtime::Builder::new_multi_thread()
        .worker_threads(1)
        .enable_all()
        .build()
        .unwrap();
    let folder = tempfile::tempdir().unwrap();
    let world = {
        let _guard = runtime.enter();
        let dimension = Dimension::OVERWORLD.clone();
        Arc::new(World::load(
            Level::from_root_folder(
                &LevelConfig::default(),
                folder.path().to_path_buf(),
                0,
                dimension.clone(),
            )
            .unwrap(),
            Arc::new(ArcSwap::from_pointee(LevelData::default(Seed(0)))),
            dimension,
            default_registry(),
            Weak::new(),
        ))
    };
    let entered = runtime.enter();

    let mut group = c.benchmark_group("chunk_tick");
    group.bench_function("update_active_chunks_empty", |b| {
        b.iter(|| world.update_active_chunks());
    });

    // Loaded chunks one ring past the area, so the block ticking ring is loaded too.
    for x in -RADIUS - 1..=RADIUS + 1 {
        for z in -RADIUS - 1..=RADIUS + 1 {
            world
                .level
                .loaded_chunks
                .insert(Vector2::new(x, z), ChunkData::empty_sync(x, z));
        }
    }
    {
        // A forced chunk ticks by its forced ticket. The ticket starts no generation: the bench
        // does not send the change to the chunk system.
        let mut forced = world.forced_chunks.lock().unwrap();
        let mut loading = world.level.chunk_loading.lock().unwrap();
        for x in -RADIUS..=RADIUS {
            for z in -RADIUS..=RADIUS {
                forced.insert(Vector2::new(x, z));
                loading.add_forced_chunk_ticket(Vector2::new(x, z));
            }
        }
    }
    world.update_active_chunks();

    group.bench_function("update_active_chunks_441_forced", |b| {
        b.iter(|| world.update_active_chunks());
    });
    group.bench_function("tick_chunks_441_forced", |b| {
        b.iter(|| world.tick_chunks());
    });

    group.finish();
    drop(entered);
    runtime.block_on(world.level.shutdown());

    let mut group = c.benchmark_group("chunk_tick");
    for index in 0..PLAYERS {
        let center = Vector2::new(100 + (index % 5) * 30, 100 + (index / 5) * 30);
        add_player(&format!("Bench{index}"), center);
    }
    let world = support::world();
    world.update_active_chunks();
    let _runtime = support::RUNTIME.enter();
    group.bench_function("tick_chunks_20_players", |b| {
        b.iter(|| world.tick_chunks());
    });
    group.finish();
}

criterion_group!(benches, bench);
criterion_main!(benches);
