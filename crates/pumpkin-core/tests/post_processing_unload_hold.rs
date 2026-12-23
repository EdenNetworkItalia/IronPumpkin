//! Vanilla unloads chunks only between ticks, so no chunk may leave the level while the
//! post-processing marks of a chunk run.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use pumpkin_core::{
    plugin::{BoxFuture, EventHandler, EventPriority, block::block_from_to::BlockFromToEvent},
    server::Server,
};
use pumpkin_data::Block;
use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};
use pumpkin_world::{chunk::post_processing::PostProcessing, world::BlockFlags};

struct Blocking<F>(F, PhantomData<fn()>);

impl<F> EventHandler<BlockFromToEvent> for Blocking<F>
where
    F: Fn(&mut BlockFromToEvent) + Send + Sync,
{
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut BlockFromToEvent,
    ) -> BoxFuture<'a, ()> {
        (self.0)(event);
        Box::pin(async {})
    }
}

#[test]
fn no_chunk_unloads_while_marks_run() {
    let _serial = support::serial();
    let world = support::world();
    let center = Vector2::new(140, 140);
    for x in -1..=1 {
        for z in -1..=1 {
            let chunk = Vector2::new(center.x + x, center.y + z);
            let mut loading = world.level.chunk_loading.lock().unwrap();
            loading.add_force_ticket(chunk);
            loading.send_change();
            drop(loading);
            let deadline = Instant::now() + support::SLOW_RUNNER;
            while !world.level.is_chunk_loaded(&chunk) {
                assert!(Instant::now() < deadline, "the chunk did not load");
                std::thread::sleep(Duration::from_millis(10));
            }
        }
    }
    // Water at the west border of the chunk, on stone, with air around it.
    let pos = BlockPos::new(center.x * 16, 200, center.y * 16 + 8);
    let set = |at: BlockPos, block: &Block| {
        world.set_block_state(&at, block.default_state.id, BlockFlags::empty());
    };
    for (x, z) in [(0, 0), (1, 0), (-1, 0), (0, 1), (0, -1)] {
        set(pos.offset(Vector3::new(x, -1, z)), &Block::STONE);
    }
    set(pos, &Block::WATER);

    let held = Arc::new(Mutex::new(Vec::new()));
    let seen = held.clone();
    support::server()
        .plugin_manager
        .register_with::<BlockFromToEvent, _>(
            Arc::new(Blocking(
                move |event: &mut BlockFromToEvent| {
                    if event.from_pos == pos {
                        let held = support::world().level.unloads_held();
                        seen.lock().unwrap().push((event.to_pos, held));
                    }
                },
                PhantomData,
            )),
            EventPriority::Normal,
            true,
            false,
        );
    world.level.read_chunk_sync(&center, |chunk| {
        chunk.post_processing.lock().unwrap().mark(
            (pos.0.y - chunk.section.min_y) >> 4,
            chunk.section.count,
            PostProcessing::pack(pos.0.x, pos.0.y, pos.0.z),
        );
    });
    world.set_chunk_forced(center, true);
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while held.lock().unwrap().is_empty() {
        assert!(Instant::now() < deadline, "the marks did not run");
        world.update_active_chunks();
        std::thread::sleep(Duration::from_millis(10));
    }
    let held = held.lock().unwrap().clone();
    world.set_chunk_forced(center, false);
    assert!(
        held.iter().all(|(_, held)| *held),
        "the water flows to {held:?} without an unload hold"
    );
}
