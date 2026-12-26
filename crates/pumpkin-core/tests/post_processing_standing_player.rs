//! The marks of the outer block ticking ring run for a player that stands still. The server of
//! this binary has the same view and simulation distance, where that ring is the widest.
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
    entity::EntityBase,
    net::PlayerConfig,
    world::{World, chunker},
};
use pumpkin_util::math::vector2::Vector2;

const DISTANCE: NonZero<u8> = NonZero::new(2).unwrap();

const fn configure(advanced: &mut AdvancedConfiguration) {
    advanced.networking.java.view_distance = DISTANCE;
    advanced.networking.java.simulation_distance = DISTANCE;
}

/// Whether the chunk at `pos` is loaded and has marks.
fn marked(world: &World, pos: Vector2<i32>) -> Option<bool> {
    world.level.read_chunk_sync(&pos, |chunk| {
        !chunk.post_processing.lock().unwrap().is_empty()
    })
}

/// Vanilla loads the chunks to the view distance + 2 (`DistanceManager.updatePlayerTickets`), so
/// each chunk of the block ticking ring at + 1 gets its neighbours, and
/// `ChunkMap.prepareTickingChunk` runs its marks.
#[test]
fn the_block_ticking_ring_runs_its_marks_around_a_standing_player() {
    let _serial = support::serial();
    let _ = support::CONFIGURE.set(configure);
    let world = support::world();
    let player = support::player("StandingStill");
    player.config.store(Arc::new(PlayerConfig {
        view_distance: DISTANCE,
        ..PlayerConfig::default()
    }));
    chunker::update_position(&player);
    let center = player.get_entity().chunk_pos.load();
    let radius = i32::from(DISTANCE.get()) + 1;

    let deadline = Instant::now() + support::SLOW_RUNNER;
    loop {
        world.update_active_chunks();
        let ticking = world.block_ticking_chunks.read().unwrap().clone();
        let edge = (2 * radius + 1) as usize;
        if ticking.len() == edge * edge
            && ticking
                .iter()
                .all(|pos| marked(&world, *pos) == Some(false))
        {
            assert!(ticking.contains(&center.add_raw(radius, radius)));
            break;
        }
        assert!(
            Instant::now() < deadline,
            "{} ticking chunks, with marks: {:?}",
            ticking.len(),
            ticking
                .iter()
                .filter(|pos| marked(&world, **pos) != Some(false))
                .collect::<Vec<_>>()
        );
        sleep(Duration::from_millis(10));
    }
    // The ring outside is loaded and does not tick, so it still has the marks of its generation.
    let outside = (-radius - 1..=radius + 1)
        .flat_map(|x| (-radius - 1..=radius + 1).map(move |z| (x, z)))
        .filter(|(x, z)| x.abs().max(z.abs()) == radius + 1);
    assert!(
        outside
            .map(|(x, z)| marked(&world, center.add_raw(x, z)))
            .any(|marks| marks == Some(true)),
        "the generation made no marks here"
    );
}
