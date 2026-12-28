//! Review of the gate between two ticks: the write of the data of a block entity by a v0.2 plugin,
//! beside the hoppers of the tick.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

mod queued_call;

use std::{
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use pumpkin_core::{
    entity::item::ItemEntity,
    plugin::{
        BoxFuture, EventHandler, EventPriority, guest_call, world::level_tick::LevelTickEventPre,
    },
    server::Server,
};
use pumpkin_data::{Block, item::Item, item_stack::ItemStack};
use pumpkin_util::math::position::BlockPos;
use pumpkin_wasm_host::{
    pumpkin::plugin::{
        common::BlockPos as WitBlockPos,
        world::{HostWorld, World as WitWorld},
    },
    state::PluginHostState,
};
use pumpkin_world::world::BlockFlags;
use wasmtime::component::Resource;

const FROM: BlockPos = BlockPos::new(5_808, 100, 0);

/// Layers of hoppers below barrels.
fn region() -> impl Iterator<Item = (BlockPos, bool)> {
    (0..8).flat_map(|x| {
        (0..16).flat_map(move |y| (0..8).map(move |z| (FROM.add(x, y, z), y % 2 == 1)))
    })
}

fn diamonds() -> u32 {
    let of = |stack: &ItemStack| {
        if stack.is_empty() || stack.item.id != Item::DIAMOND.id {
            0
        } else {
            u32::from(stack.item_count)
        }
    };
    let world = support::world();
    let in_blocks: u32 = region()
        .filter_map(|(pos, _)| world.get_block_entity(&pos)?.get_inventory())
        .map(|inventory| {
            (0..inventory.size())
                .map(|slot| of(&inventory.get_stack(slot)))
                .sum::<u32>()
        })
        .sum();
    let entities = world.entities.load();
    let on_ground: u32 = entities
        .iter()
        .filter(|entity| !entity.get_entity().is_removed())
        .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
        .map(|entity| of(&entity.get_item_stack().lock().unwrap()))
        .sum();
    in_blocks + on_ground
}

fn fill() {
    let world = support::world();
    for (pos, _) in region() {
        if let Some(inventory) = world
            .get_block_entity(&pos)
            .and_then(pumpkin_core::block::entities::BlockEntity::get_inventory)
        {
            for slot in 0..inventory.size() {
                inventory.set_stack(slot, ItemStack::EMPTY.clone());
            }
        }
        world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::empty());
    }
    for (pos, is_barrel) in region() {
        let block = if is_barrel {
            &Block::BARREL
        } else {
            &Block::HOPPER
        };
        world.set_block_state(&pos, block.default_state.id, BlockFlags::empty());
        if is_barrel {
            let barrel = world.get_block_entity(&pos).unwrap();
            let inventory = barrel.get_inventory().unwrap();
            inventory.set_stack(0, ItemStack::new(1, &Item::DIAMOND));
        }
    }
}

/// The imports that a guest calls in its handler: it reads the data of each barrel and writes them
/// back, as a plugin that changes one key does.
struct WritesBack {
    state: Arc<Mutex<PluginHostState>>,
    armed: Arc<AtomicBool>,
}

impl EventHandler<LevelTickEventPre> for WritesBack {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        _event: &'a mut LevelTickEventPre,
    ) -> BoxFuture<'a, ()> {
        if self.armed.swap(false, Ordering::AcqRel) {
            let mut state = self.state.lock().unwrap();
            let call = queued_call::of(&state, support::RUNTIME.handle());
            let owned: Resource<WitWorld> = state.add(support::world()).unwrap();
            for (BlockPos(at), _) in region().filter(|(_, is_barrel)| *is_barrel) {
                let world = || Resource::new_borrow(owned.rep());
                let pos = WitBlockPos {
                    x: at.x,
                    y: at.y,
                    z: at.z,
                };
                let data = state.get_block_entity_nbt(world(), pos).unwrap().unwrap();
                let written =
                    guest_call::enter(&call, || state.set_block_entity_nbt(world(), pos, data))
                        .unwrap();
                assert_eq!(written, Ok(()));
            }
        }
        Box::pin(async {})
    }
}

/// In `NeoForge` the read and the write are one step of the handler: no hopper runs in between.
#[test]
fn data_that_a_handler_reads_and_writes_back_double_no_item() {
    const ROUNDS: usize = 8;
    let _serial = support::serial();
    let world = support::world();
    let chunks = [FROM, FROM.add(16, 0, 0), FROM.add(0, 0, 16)].map(|pos| pos.chunk_position());
    for chunk in chunks {
        world.set_chunk_forced(chunk, true);
    }
    let state = Arc::new(Mutex::new(PluginHostState::new()));
    state.lock().unwrap().server = Some(support::server().clone());
    let armed = Arc::new(AtomicBool::new(false));
    support::server()
        .plugin_manager
        .register_with::<LevelTickEventPre, _>(
            Arc::new(WritesBack {
                state: state.clone(),
                armed: armed.clone(),
            }),
            EventPriority::Normal,
            true,
            false,
        );
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !chunks
        .iter()
        .all(|chunk| world.level.is_chunk_loaded(chunk))
    {
        assert!(Instant::now() < deadline, "the chunks did not load");
        std::thread::sleep(Duration::from_millis(10));
    }
    fill();
    let top = world.get_block_entity(&FROM.add(0, 1, 0)).unwrap();
    let top = top.get_inventory().unwrap();
    while !top.get_stack(0).is_empty() {
        assert!(Instant::now() < deadline, "the hoppers do not tick");
        support::server().tick();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(diamonds(), 512, "without a write");

    let mut counts = Vec::new();
    for _ in 0..ROUNDS {
        fill();
        armed.store(true, Ordering::Release);
        support::server().tick();
        // The queue of the store runs in order.
        let (sender, written) = mpsc::channel();
        let runtime = support::RUNTIME.handle();
        let queue = state.lock().unwrap().deferred.clone();
        queue.push(runtime, "the end of the round", move || {
            let _ = sender.send(());
        });
        written.recv_timeout(Duration::from_secs(60)).unwrap();
        counts.push(diamonds());
    }
    assert_eq!(counts, [512; ROUNDS], "diamonds after each round");
}
