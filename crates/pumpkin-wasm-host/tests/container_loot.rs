//! The imports of a v0.2 plugin that reach the slots of a container with a pending loot table. The
//! first access rolls the table and fires `LootGenerateEvent` inside the guest call, where a Wasm
//! handler would wait for the store that the call holds.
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

use pumpkin_core::{
    block::entities::block_entity_from_nbt,
    plugin::{
        BoxFuture, EventHandler, EventPriority,
        guest_call::{self, GuestCall},
        world::loot_generate::LootGenerateEvent,
    },
    server::Server,
};
use pumpkin_data::Block;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_plugin_host::{
    block_entity::{ContainerBlockEntity, ContainerBlockEntityView},
    inventory::Inventory,
};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;

const TABLE: &str = "minecraft:chests/jungle_temple_dispenser";

struct Call;

impl GuestCall for Call {
    fn defer(&self, _label: &str, _run: Box<dyn FnOnce() + Send>) {}

    fn plugin(&self) -> &'static str {
        "test"
    }

    fn give_way(&self) {}

    fn handler(&self) -> Option<u64> {
        None
    }
}

/// A handler that reports itself as one of a Wasm plugin and counts the events that reach it
/// inside a guest call, where a real one waits for the store of that call.
struct WasmHandler(Arc<AtomicUsize>);

impl EventHandler<LootGenerateEvent> for WasmHandler {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut LootGenerateEvent,
    ) -> BoxFuture<'a, ()> {
        if event.loot_table == TABLE && guest_call::current().is_some() {
            self.0.fetch_add(1, Ordering::SeqCst);
        }
        Box::pin(async {})
    }

    fn is_wasm_plugin(&self) -> bool {
        true
    }
}

/// The number of loot events that reach a Wasm handler while a guest call runs `access` on a
/// container with a pending table.
fn events_in_guest_call(x: i32, access: impl FnOnce(&ContainerBlockEntityView)) -> usize {
    events_at(x, "barrel", &Block::BARREL, access)
}

fn events_at(
    x: i32,
    id: &str,
    block: &Block,
    access: impl FnOnce(&ContainerBlockEntityView),
) -> usize {
    let _serial = support::serial();
    let world = support::world();
    let pos = BlockPos::new(x, 150, 0);
    let chunk = pos.chunk_position();
    let mut loading = world.level.chunk_loading.lock().unwrap();
    loading.add_force_ticket(chunk);
    loading.send_change();
    drop(loading);
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !world.level.is_chunk_loaded(&chunk) {
        assert!(Instant::now() < deadline, "the chunk of {pos} did not load");
        std::thread::sleep(Duration::from_millis(10));
    }
    world.set_block_state(&pos, block.default_state.id, BlockFlags::empty());
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", format!("minecraft:{id}"));
    nbt.put_int("x", x);
    nbt.put_int("y", 150);
    nbt.put_int("z", 0);
    nbt.put_string("LootTable", TABLE.to_string());
    nbt.put_long("LootTableSeed", 42);
    let entity = block_entity_from_nbt(&nbt).unwrap();
    world.add_block_entity(entity.clone());
    let events = Arc::new(AtomicUsize::new(0));
    support::server()
        .plugin_manager
        .register::<LootGenerateEvent, _>(
            Arc::new(WasmHandler(events.clone())),
            EventPriority::Normal,
            true,
        );
    let view = ContainerBlockEntityView(ContainerBlockEntity {
        inventory: entity.clone().get_inventory().unwrap(),
        provider: entity.clone(),
    });
    let call: Arc<dyn GuestCall> = Arc::new(Call);

    guest_call::enter(&call, || access(&view));

    assert!(!entity.has_loot_table(), "the access did not unpack");
    events.load(Ordering::SeqCst)
}

#[test]
fn a_guest_remove_stack_skips_the_wasm_loot_handler() {
    let events = events_in_guest_call(6_400, |view| {
        let _ = view.remove_stack(0);
    });
    assert_eq!(events, 0);
}

#[test]
fn a_guest_get_stack_skips_the_wasm_loot_handler() {
    let events = events_in_guest_call(6_432, |view| {
        let _ = view.get_stack(0);
    });
    assert_eq!(events, 0);
}

#[test]
fn a_guest_is_empty_skips_the_wasm_loot_handler() {
    let events = events_in_guest_call(6_464, |view| {
        let _ = view.is_empty();
    });
    assert_eq!(events, 0);
}

#[test]
fn a_guest_inventory_get_item_skips_the_wasm_loot_handler() {
    let events = events_in_guest_call(6_496, |view| {
        let _ = Inventory(view.get_inventory()).get_item(0);
    });
    assert_eq!(events, 0);
}

#[test]
fn a_guest_set_stack_skips_the_wasm_loot_handler() {
    let events = events_in_guest_call(6_528, |view| view.set_stack(0, None));
    assert_eq!(events, 0);
}

#[test]
fn a_guest_inventory_is_empty_skips_the_wasm_loot_handler() {
    let events = events_in_guest_call(6_560, |view| {
        let _ = Inventory(view.get_inventory()).is_empty();
    });
    assert_eq!(events, 0);
}

/// The pot has a roll of its own.
#[test]
fn a_guest_read_of_a_pot_skips_the_wasm_loot_handler() {
    let events = events_at(6_592, "decorated_pot", &Block::DECORATED_POT, |view| {
        let _ = view.get_stack(0);
    });
    assert_eq!(events, 0);
}
