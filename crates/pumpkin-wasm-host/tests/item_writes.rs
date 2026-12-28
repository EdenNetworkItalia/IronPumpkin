//! The imports of a v0.2 plugin that take or replace an item, beside another taker of that item.
//!
//! Each test moves one item as a plugin does: it reads the item, puts it in a barrel and removes it
//! at the source. A hopper or a player then tries the source before the deferred work of the guest
//! call runs. In `NeoForge` nothing gets the item there: the handler is one step of the tick.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

mod queued_call;

use std::sync::{Arc, mpsc};

use pumpkin_core::{
    block::entities::{BlockEntity, hopper::HopperBlockEntity},
    entity::{Entity, EntityBase, item::ItemEntity},
    plugin::guest_call::InGuestCall,
};
use pumpkin_data::{Block, entity::EntityType, item::Item, item_stack::ItemStack};
use pumpkin_inventory::Inventory;
use pumpkin_plugin_host::{block_entity::ContainerBlockEntity, item_entity::take_item_entity};
use pumpkin_plugin_runtime::{LegacySyncReentry, RuntimeSpawner, SpawnError, SpawnFuture};
use pumpkin_util::math::position::BlockPos;
use pumpkin_wasm_host::{
    concurrent_store::start_legacy_store,
    pumpkin::plugin::{
        block_entity::{
            ContainerBlockEntity as WitContainer, HostContainerBlockEntity,
            HostContainerBlockEntityWithStore,
        },
        common::BlockPos as WitBlockPos,
        inventory::{HostInventoryWithStore, Inventory as WitInventory},
        neoforge_events::Host as HostNeoForge,
        world::{Entity as WitEntity, HostEntity, HostWorld, World as WitWorld},
    },
    state::{InventoryProvider, PluginHostState},
};
use pumpkin_world::world::BlockFlags;
use wasmtime::{
    Config, Engine, Store,
    component::{Accessor, HasSelf, Resource},
};

type Host = HasSelf<PluginHostState>;

fn engine() -> Engine {
    let mut config = Config::new();
    config.wasm_component_model_async(true);
    config.concurrency_support(true);
    Engine::new(&config).unwrap()
}

/// Runs `guest` in a store whose deferred work waits, then `after` before that work runs.
fn in_guest_call<R>(
    guest: impl AsyncFnOnce(&Accessor<PluginHostState>) -> wasmtime::Result<()>,
    after: impl FnOnce() -> R,
) -> R {
    let mut state = PluginHostState::new();
    state.server = Some(support::server().clone());
    let (release, held) = mpsc::channel::<()>();
    let queue = state.deferred.clone();
    let runtime = support::RUNTIME.handle();
    let call = queued_call::of(&state, runtime);
    queue.push(runtime, "the hold of the test", move || {
        let _ = held.recv();
    });
    let mut store = Store::new(&engine(), state);
    runtime
        .block_on(InGuestCall::new(
            call,
            Box::pin(store.run_concurrent(async |accessor| guest(accessor).await)),
        ))
        .unwrap()
        .unwrap();
    let result = after();
    release.send(()).unwrap();
    let (sender, done) = mpsc::channel();
    queue.push(runtime, "the end of the test", move || {
        let _ = sender.send(());
    });
    done.recv_timeout(support::SLOW_RUNNER).unwrap();
    result
}

fn place(pos: BlockPos, block: &Block) -> (Arc<dyn BlockEntity>, Arc<dyn Inventory>) {
    let world = support::world();
    world.set_chunk_forced(pos.chunk_position(), true);
    let deadline = std::time::Instant::now() + support::SLOW_RUNNER;
    while !world.level.is_chunk_loaded(&pos.chunk_position()) {
        assert!(
            std::time::Instant::now() < deadline,
            "the chunk did not load"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::empty());
    world.set_block_state(&pos, block.default_state.id, BlockFlags::empty());
    let block_entity = world.get_block_entity(&pos).unwrap();
    let inventory = block_entity.clone().get_inventory().unwrap();
    (block_entity, inventory)
}

fn count(inventory: &dyn Inventory) -> u32 {
    (0..inventory.size())
        .map(|slot| u32::from(inventory.get_stack(slot).item_count))
        .sum()
}

/// What a hopper does with a container that it found before.
fn hopper_takes(container: &dyn Inventory) -> ItemStack {
    let mut taken = ItemStack::EMPTY.clone();
    container.update_stack(0, &mut |stack| {
        taken = stack.split(1);
        !taken.is_empty()
    });
    taken
}

/// Moves the record of a jukebox to a barrel, with `remove` as the removal. Returns the number of
/// records in the barrel and in the hopper.
fn move_a_record(
    pos: BlockPos,
    remove: impl AsyncFnOnce(&Accessor<PluginHostState>, ContainerBlockEntity) -> wasmtime::Result<()>,
) -> (u32, u32) {
    let _serial = support::serial();
    let (provider, jukebox) = place(pos, &Block::JUKEBOX);
    let (_, barrel) = place(pos.add(3, 0, 0), &Block::BARREL);
    jukebox.set_stack(0, ItemStack::new(1, &Item::MUSIC_DISC_CAT));
    let container = ContainerBlockEntity {
        provider,
        inventory: jukebox.clone(),
    };
    let taken = in_guest_call(
        async |guest| {
            barrel.set_stack(0, jukebox.get_stack(0));
            remove(guest, container).await
        },
        || hopper_takes(jukebox.as_ref()),
    );
    (
        count(barrel.as_ref()),
        u32::from(taken.item_count) + count(jukebox.as_ref()),
    )
}

#[test]
fn container_set_stack_replaces_a_record_at_once() {
    let left = move_a_record(BlockPos::new(6_000, 100, 0), async |guest, container| {
        let container: Resource<WitContainer> = guest.with(|mut host| host.get().add(container))?;
        Host::set_stack(guest, container, 0, None).await
    });
    assert_eq!(left, (1, 0));
}

#[test]
fn container_clear_takes_a_record_at_once() {
    let left = move_a_record(BlockPos::new(6_016, 100, 0), async |guest, container| {
        guest.with(|mut host| {
            let host = host.get();
            let container: Resource<WitContainer> = host.add(container)?;
            HostContainerBlockEntity::clear(host, container)
        })
    });
    assert_eq!(left, (1, 0));
}

#[test]
fn container_remove_stack_takes_a_record_at_once() {
    let left = move_a_record(BlockPos::new(6_032, 100, 0), async |guest, container| {
        guest.with(|mut host| {
            let host = host.get();
            let container: Resource<WitContainer> = host.add(container)?;
            let removed = HostContainerBlockEntity::remove_stack(host, container, 0)?;
            assert!(removed.is_some());
            Ok(())
        })
    });
    assert_eq!(left, (1, 0));
}

#[test]
fn inventory_set_item_replaces_a_record_at_once() {
    let left = move_a_record(BlockPos::new(6_048, 100, 0), async |guest, container| {
        let provider = InventoryProvider::Jukebox(container.inventory);
        let inventory: Resource<WitInventory> = guest.with(|mut host| host.get().add(provider))?;
        Host::set_item(guest, inventory, 0, None).await
    });
    assert_eq!(left, (1, 0));
}

#[test]
fn inventory_clear_takes_a_record_at_once() {
    let left = move_a_record(BlockPos::new(6_064, 100, 0), async |guest, container| {
        let provider = InventoryProvider::Jukebox(container.inventory);
        let inventory: Resource<WitInventory> = guest.with(|mut host| host.get().add(provider))?;
        <Host as HostInventoryWithStore<PluginHostState>>::clear(guest, inventory).await
    });
    assert_eq!(left, (1, 0));
}

/// A plugin that picks up an item itself: a hopper or a player beside it gets nothing.
#[test]
fn a_removed_item_entity_gives_its_item_to_nobody() {
    let _serial = support::serial();
    let pos = BlockPos::new(6_080, 100, 0);
    let world = support::world();
    let (_, barrel) = place(pos, &Block::BARREL);
    let hopper = HopperBlockEntity::new(pos.add(0, 1, 0));
    let entity = Entity::new(world.clone(), pos.add(0, 2, 0).to_f64(), &EntityType::ITEM);
    let item = Arc::new(ItemEntity::new(entity, ItemStack::new(5, &Item::DIAMOND)));
    assert!(world.spawn_entity(item.clone()));

    let is_taken = in_guest_call(
        async |guest| {
            let stack = item.get_item_stack().lock().unwrap().clone();
            barrel.set_stack(0, stack);
            guest.with(|mut host| {
                let host = host.get();
                let entity: Resource<WitEntity> = host.add(item.clone() as Arc<dyn EntityBase>)?;
                HostEntity::remove(host, entity)
            })
        },
        || HopperBlockEntity::pickup_item_entity(&hopper, &item),
    );
    assert!(!is_taken);
    assert_eq!((count(barrel.as_ref()), count(&hopper)), (5, 0));
    assert!(
        world
            .get_entity_by_uuid(item.get_entity().entity_uuid)
            .is_none()
    );
}

fn diamonds_on_the_ground(pos: BlockPos, count: u8) -> Arc<ItemEntity> {
    let world = support::world();
    let entity = Entity::new(world.clone(), pos.to_f64(), &EntityType::ITEM);
    let item = Arc::new(ItemEntity::new(
        entity,
        ItemStack::new(count, &Item::DIAMOND),
    ));
    assert!(world.spawn_entity(item.clone()));
    item
}

/// A hopper with space for 24 more diamonds and for nothing else.
fn hopper_with_little_space(pos: BlockPos) -> HopperBlockEntity {
    let hopper = HopperBlockEntity::new(pos);
    for slot in 0..4 {
        hopper.set_stack(slot, ItemStack::new(64, &Item::STONE));
    }
    hopper.set_stack(4, ItemStack::new(40, &Item::DIAMOND));
    hopper
}

/// Two takes of one item entity give one stack, and a hopper that comes before the removal ends
/// gets nothing.
#[test]
fn an_item_entity_is_taken_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(6_144, 100, 0);
    place(pos, &Block::BARREL);
    let item = diamonds_on_the_ground(pos.add(0, 2, 0), 5);
    let hopper = HopperBlockEntity::new(pos.add(0, 1, 0));

    let mut counts = Vec::new();
    let is_taken = in_guest_call(
        async |guest| {
            guest.with(|mut host| {
                let host = host.get();
                for _ in 0..2 {
                    let entity: Resource<WitEntity> =
                        host.add(item.clone() as Arc<dyn EntityBase>)?;
                    let stack = HostNeoForge::take_item_entity(host, entity)?;
                    counts.push(match stack {
                        Some(stack) => Some(host.get(&stack)?.blocking_lock().item_count),
                        None => None,
                    });
                }
                Ok(())
            })
        },
        || HopperBlockEntity::pickup_item_entity(&hopper, &item),
    );
    assert_eq!(counts, [Some(5), None]);
    assert!(!is_taken);
    assert_eq!(count(&hopper), 0);
    assert!(
        support::world()
            .get_entity_by_uuid(item.get_entity().entity_uuid)
            .is_none()
    );
}

/// An entity that is no item stays in its world.
#[test]
fn a_take_leaves_another_entity_alone() {
    let _serial = support::serial();
    let pos = BlockPos::new(6_160, 100, 0);
    place(pos, &Block::BARREL);
    let world = support::world();
    let marker: Arc<dyn EntityBase> = Arc::new(Entity::new(
        world.clone(),
        pos.add(0, 2, 0).to_f64(),
        &EntityType::MARKER,
    ));
    assert!(take_item_entity(&marker).is_none());
    assert!(!marker.get_entity().is_removed());
}

/// The hopper has space for a part of the stack. What it gets and what the take returns add up to
/// the stack, in each order and at the same time.
#[test]
fn a_take_beside_a_hopper_keeps_the_count() {
    let _serial = support::serial();
    let pos = BlockPos::new(6_176, 100, 0);
    place(pos, &Block::BARREL);

    let item = diamonds_on_the_ground(pos.add(0, 2, 0), 64);
    let hopper = hopper_with_little_space(pos);
    HopperBlockEntity::pickup_item_entity(&hopper, &item);
    let rest = take_item_entity(&(item as Arc<dyn EntityBase>)).unwrap();
    assert_eq!((rest.item_count, hopper.get_stack(4).item_count), (40, 64));

    for round in 0..2_000 {
        let item = diamonds_on_the_ground(pos.add(0, 2, 0), 64);
        let hopper = hopper_with_little_space(pos);
        let start = std::sync::Barrier::new(2);
        let taken = std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                HopperBlockEntity::pickup_item_entity(&hopper, &item);
            });
            let entity: Arc<dyn EntityBase> = item.clone();
            start.wait();
            take_item_entity(&entity).map_or(0, |stack| u32::from(stack.item_count))
        });
        let in_hopper = u32::from(hopper.get_stack(4).item_count) - 40;
        assert_eq!(taken + in_hopper, 64, "round {round}");
    }
}

/// The block entity leaves its block at once, and a hopper that still holds it neither takes the
/// items that the plugin moved nor gives an item that nobody would see again.
#[test]
fn a_removed_block_entity_gives_and_takes_no_item() {
    let _serial = support::serial();
    let pos = BlockPos::new(6_096, 100, 0);
    let world = support::world();
    let (_, source) = place(pos, &Block::BARREL);
    let (_, barrel) = place(pos.add(3, 0, 0), &Block::BARREL);
    source.set_stack(0, ItemStack::new(5, &Item::DIAMOND));

    let (is_there, taken, refused) = in_guest_call(
        async |guest| {
            barrel.set_stack(0, source.get_stack(0));
            guest.with(|mut host| {
                let host = host.get();
                let owned: Resource<WitWorld> = host.add(support::world())?;
                let at = WitBlockPos {
                    x: pos.0.x,
                    y: pos.0.y,
                    z: pos.0.z,
                };
                HostWorld::remove_block_entity(host, owned, at)
            })
        },
        || {
            let given = ItemStack::new(1, &Item::DIRT);
            (
                world.get_block_entity(&pos).is_some(),
                hopper_takes(source.as_ref()).item_count,
                HopperBlockEntity::add_item(None, source.as_ref(), given, None).item_count,
            )
        },
    );
    assert_eq!((is_there, taken, refused), (false, 0, 1));
    assert_eq!(count(barrel.as_ref()), 5);
}

struct TestSpawner;

impl RuntimeSpawner for TestSpawner {
    fn spawn(&self, task: SpawnFuture) -> Result<(), SpawnError> {
        drop(support::RUNTIME.spawn(task));
        Ok(())
    }

    fn spawn_blocking(&self, task: Box<dyn FnOnce() + Send + 'static>) -> Result<(), SpawnError> {
        drop(support::RUNTIME.spawn_blocking(task));
        Ok(())
    }
}

/// A guest that ignores the error and writes again must not bring the item back either.
#[test]
fn old_block_entity_data_are_refused_until_the_next_read() {
    let _serial = support::serial();
    let pos = BlockPos::new(6_112, 100, 0);
    let (_, barrel) = place(pos, &Block::BARREL);
    barrel.set_stack(0, ItemStack::new(5, &Item::DIAMOND));
    let mut state = PluginHostState::new();
    state.server = Some(support::server().clone());

    let results = support::RUNTIME.block_on(async {
        let store = Store::new(&engine(), state);
        let store = start_legacy_store(
            "test".to_owned(),
            store,
            LegacySyncReentry::default(),
            Arc::new(TestSpawner),
        )
        .await
        .unwrap();
        let old = Arc::new(std::sync::Mutex::new(Vec::new()));
        let read = old.clone();
        let one_call = store.call_guest(move |mut guest| {
            Box::pin(async move {
                guest.with(|mut data| {
                    let host = data.data_mut();
                    let owned: Resource<WitWorld> = host.add(support::world())?;
                    let world = || Resource::new_borrow(owned.rep());
                    let at = WitBlockPos {
                        x: pos.0.x,
                        y: pos.0.y,
                        z: pos.0.z,
                    };
                    let data = host.get_block_entity_nbt(world(), at)?.unwrap();
                    read.lock().unwrap().clone_from(&data);
                    assert_eq!(hopper_takes(barrel.as_ref()).item_count, 1);
                    let first = host.set_block_entity_nbt(world(), at, data.clone())?;
                    let second = host.set_block_entity_nbt(world(), at, data)?;
                    let now = host.get_block_entity_nbt(world(), at)?.unwrap();
                    let third = host.set_block_entity_nbt(world(), at, now)?;
                    Ok([first.is_ok(), second.is_ok(), third.is_ok()])
                })
            })
        });
        let one_call = one_call.await.unwrap();
        let left = diamonds_at(pos);
        // As in `NeoForge`, a write without a read in the same call replaces the content.
        let another_call = store.call_guest(move |mut guest| {
            Box::pin(async move {
                guest.with(|mut data| {
                    let host = data.data_mut();
                    let owned: Resource<WitWorld> = host.add(support::world())?;
                    let at = WitBlockPos {
                        x: pos.0.x,
                        y: pos.0.y,
                        z: pos.0.z,
                    };
                    let old = std::mem::take(&mut *old.lock().unwrap());
                    host.set_block_entity_nbt(owned, at, old)
                })
            })
        });
        let another_call = another_call.await.unwrap();
        (one_call, left, another_call.is_ok())
    });
    assert_eq!(results, ([false, false, true], 4, true));
    assert_eq!(diamonds_at(pos), 5);
}

fn diamonds_at(pos: BlockPos) -> u32 {
    let block_entity = support::world().get_block_entity(&pos).unwrap();
    count(block_entity.get_inventory().unwrap().as_ref())
}
