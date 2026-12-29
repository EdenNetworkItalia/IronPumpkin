//! The scenarios of the spec `neoforge-capabilities`
//! (`openspec/changes/neoforge-shaped-plugin-api`) that need a server: its world loads and unloads
//! chunks.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

use std::{
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use ironpumpkin_mods::{
    capabilities::{BlockCapabilityCache, item},
    pumpkin_core::plugin::startup::STARTUP_HOOK,
    pumpkin_data::Block,
    pumpkin_util::math::position::BlockPos,
    pumpkin_world::world::BlockFlags,
};

/// Runs the chunk updates of the world until `done`.
fn update_chunks_until(what: &str, done: impl Fn() -> bool) {
    let world = support::world();
    let deadline = Instant::now() + support::SLOW_RUNNER;
    loop {
        world.update_active_chunks();
        if done() {
            return;
        }
        assert!(Instant::now() < deadline, "{what}");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// `ChunkEvent.Load` and `ChunkEvent.Unload` of `CapabilityHooks`: the chunk that the level
/// loads, and the chunk that it unloads, invalidate the caches at their positions.
#[test]
fn a_chunk_load_and_a_chunk_unload_invalidate_the_caches() {
    let _ = STARTUP_HOOK.set(ironpumpkin_mods::init_mods);
    let world = support::world();
    let pos = BlockPos::new(40 * 16 + 1, 200, 40 * 16 + 1);
    let chunk = pos.chunk_position();
    let calls = Arc::new(AtomicUsize::new(0));
    let counter = calls.clone();
    let cache = BlockCapabilityCache::create_with_listener(
        *item::BLOCK,
        &world,
        pos,
        None,
        || true,
        move || {
            counter.fetch_add(1, Ordering::Relaxed);
        },
    );
    let ticket = |add: bool| {
        let mut loading = world.level.chunk_loading.lock().unwrap();
        if add {
            loading.add_force_ticket(chunk);
        } else {
            loading.remove_force_ticket(chunk);
        }
        loading.send_change();
    };
    // A cache that nobody read is not told.
    assert!(cache.get_capability().unwrap().is_none());

    ticket(true);
    update_chunks_until("no invalidation at the load", || {
        calls.load(Ordering::Relaxed) == 1
    });
    assert!(world.level.is_chunk_loaded(&chunk));
    world.set_block_state(&pos, Block::CHEST.default_state.id, BlockFlags::empty());
    assert!(cache.get_capability().unwrap().is_some());
    let before = calls.load(Ordering::Relaxed);

    ticket(false);
    update_chunks_until("no invalidation at the unload", || {
        calls.load(Ordering::Relaxed) == before + 1
    });
    assert!(!world.level.is_chunk_loaded(&chunk));
    assert!(cache.get_capability().unwrap().is_none());
}
