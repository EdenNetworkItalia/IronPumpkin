//! The pending loot table of a container: vanilla `RandomizableContainer`.
//!
//! The table stays pending, and in the save, until its loot is in the slots. It ends and the loot
//! appears under one lock, so a save, a second player or a hopper sees one of both.

use std::cell::RefCell;
use std::sync::atomic::{AtomicBool, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, OnceLock, PoisonError, RwLock, Weak};

use pumpkin_data::data_component_impl::ContainerLootImpl;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::screen_handler::MenuScope;
use pumpkin_inventory::sync_write_items_to_nbt;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;

use super::BlockEntity;
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::entity::player::advancement::trigger::AdvancementTrigger;
use crate::plugin::api::events::world::loot_generate::LootGenerateEvent;
use crate::plugin::guest_call;
use crate::world::World;
use crate::world::loot::{
    LootContextParameters, RollRandom, generate_loot_from_handle_with_rng, place_items_in_slots,
    player_luck,
};

/// What reaches for the slots of a container with a pending loot table.
#[derive(Clone, Copy)]
pub enum LootAccess<'a> {
    /// A player opens or mines it.
    Open(&'a Player),
    /// A read or a write of a slot.
    Slot,
    /// The block is gone, and its content is about to drop.
    Removal,
}

#[derive(Clone, PartialEq, Eq)]
struct Pending {
    table: String,
    seed: i64,
}

/// The log of a loot table that no data pack has. The table stays packed, which is logged once,
/// unless a removal destroys it with its container.
pub(super) fn log_unknown_table(
    logged: &AtomicBool,
    id: &str,
    position: BlockPos,
    key: &str,
    removal: bool,
) {
    if removal {
        tracing::warn!(
            "The {id} at {position} is destroyed with the loot table {key}, which no data pack has"
        );
    } else if !logged.swap(true, Ordering::Relaxed) {
        tracing::warn!(
            "No data pack has the loot table {key} of the {id} at {position}, it stays packed"
        );
    }
}

/// The data pack load that did not have the pending table. A hopper reads each slot on each pass:
/// until the next load, those reads pay no second lookup.
#[derive(Default)]
pub(super) struct MissedTable(AtomicU64);

impl MissedTable {
    pub(super) fn is_in(&self, generation: u64) -> bool {
        generation != 0 && self.0.load(Ordering::Relaxed) == generation
    }

    pub(super) fn set(&self, generation: u64) {
        self.0.store(generation, Ordering::Relaxed);
    }
}

#[derive(Default)]
pub struct ContainerLoot {
    world: OnceLock<Weak<World>>,
    pending: Mutex<Option<Pending>>,
    unknown_logged: AtomicBool,
    missed: MissedTable,
}

thread_local! {
    /// Containers (world address, position) whose loot this thread is rolling.
    static ROLLING: RefCell<Vec<(usize, BlockPos)>> = const { RefCell::new(Vec::new()) };
}

/// Keeps a container in [`ROLLING`] while it rolls, also if a handler panics.
struct Rolling;

impl Rolling {
    fn enter(container: (usize, BlockPos)) -> Self {
        ROLLING.with_borrow_mut(|containers| containers.push(container));
        Self
    }
}

impl Drop for Rolling {
    fn drop(&mut self) {
        ROLLING.with_borrow_mut(Vec::pop);
    }
}

impl ContainerLoot {
    #[must_use]
    pub fn from_nbt(nbt: &NbtCompound) -> Self {
        let loot = Self::default();
        if let Some(table) = nbt.get_string("LootTable") {
            loot.set(
                table.to_string(),
                nbt.get_numeric_long("LootTableSeed").unwrap_or(0),
            );
        }
        loot
    }

    pub fn set_world(&self, world: Weak<World>) {
        let _ = self.world.set(world);
    }

    fn lock(&self) -> MutexGuard<'_, Option<Pending>> {
        self.pending.lock().unwrap_or_else(PoisonError::into_inner)
    }

    pub fn set(&self, table: String, seed: i64) {
        *self.lock() = Some(Pending { table, seed });
        self.missed.set(0);
    }

    #[must_use]
    pub fn is_pending(&self) -> bool {
        self.lock().is_some()
    }

    #[must_use]
    pub fn table(&self) -> Option<String> {
        self.lock().as_ref().map(|pending| pending.table.clone())
    }

    /// Writes the pending table, and the items. `include_empty` writes `Items` for a container
    /// with no table and no item (vanilla `ContainerHelper.saveAllItems`).
    pub fn write_nbt<const N: usize>(
        &self,
        nbt: &mut NbtCompound,
        items: &RwLock<[ItemStack; N]>,
        include_empty: bool,
    ) {
        let items = items.read().unwrap_or_else(PoisonError::into_inner);
        let pending = self.lock();
        // Vanilla writes no items beside a table. Some are there when the table is unknown.
        sync_write_items_to_nbt(items.as_slice(), nbt);
        if let Some(pending) = pending.as_ref() {
            nbt.put_string("LootTable", pending.table.clone());
            if pending.seed != 0 {
                nbt.put_long("LootTableSeed", pending.seed);
            }
        } else if include_empty && nbt.get("Items").is_none() {
            nbt.put_list("Items", Vec::new());
        }
    }

    /// Vanilla `applyImplicitComponents`.
    pub fn apply_item_components(&self, stack: &ItemStack) {
        if let Some(loot) = stack.get_data_component::<ContainerLootImpl>() {
            self.set(loot.loot_table.clone(), loot.seed);
        }
    }

    /// Vanilla `collectImplicitComponents`.
    pub fn collect_item_components(&self, stack: &mut ItemStack) {
        if let Some(pending) = self.lock().clone() {
            stack.set_data_component(ContainerLootImpl {
                loot_table: pending.table,
                seed: pending.seed,
            });
        }
    }

    /// Takes the table and the items out in one step, `to_item` gets the table.
    pub fn take_into_item<const N: usize>(
        &self,
        items: &RwLock<[ItemStack; N]>,
        to_item: &mut ItemStack,
    ) -> [ItemStack; N] {
        let (pending, items) = self.take(items);
        if let Some(pending) = pending {
            to_item.set_data_component(ContainerLootImpl {
                loot_table: pending.table,
                seed: pending.seed,
            });
        }
        items
    }

    fn take<const N: usize>(
        &self,
        items: &RwLock<[ItemStack; N]>,
    ) -> (Option<Pending>, [ItemStack; N]) {
        let mut items = items.write().unwrap_or_else(PoisonError::into_inner);
        let pending = self.lock().take();
        let taken = std::mem::replace(
            &mut *items,
            std::array::from_fn(|_| ItemStack::EMPTY.clone()),
        );
        (pending, taken)
    }

    /// Moves the table and the items to `to`, a copy of this container.
    pub fn move_to<const N: usize>(
        &self,
        items: &RwLock<[ItemStack; N]>,
        to: &Self,
        to_items: &RwLock<[ItemStack; N]>,
    ) {
        let (pending, taken) = self.take(items);
        let mut to_items = to_items.write().unwrap_or_else(PoisonError::into_inner);
        *to.lock() = pending;
        to.missed.set(0);
        *to_items = taken;
    }

    /// Ends the pending table and places its loot into the empty slots, in one step.
    ///
    /// `roll` gets the table and the seed and runs with no lock held. It returns `None` to leave
    /// the table pending, else the loot, the random source of the roll and a guard that lives
    /// until the loot is in place. The loot of a table that another access ended is discarded.
    /// Returns the key of the table that this call ended, and the guard.
    pub(crate) fn roll_into<const N: usize, G>(
        &self,
        items: &RwLock<[ItemStack; N]>,
        roll: impl FnOnce(&str, i64) -> Option<(Vec<ItemStack>, RollRandom, G)>,
    ) -> Option<(String, G)> {
        let pending = self.lock().clone()?;
        let (loot, mut random, guard) = roll(&pending.table, pending.seed)?;
        let mut items = items.write().unwrap_or_else(PoisonError::into_inner);
        let mut current = self.lock();
        if current.as_ref() != Some(&pending) {
            return None;
        }
        *current = None;
        place_items_in_slots(items.as_mut_slice(), loot, random.rng());
        Some((pending.table, guard))
    }

    /// Vanilla `RandomizableContainer.unpackLootTable`. `landed` runs when loot can have landed,
    /// while an unload of the chunk still waits for it.
    ///
    /// A table that no data pack has stays pending: it gives its loot when the pack returns.
    pub fn unpack<const N: usize>(
        &self,
        entity: &dyn BlockEntity,
        items: &RwLock<[ItemStack; N]>,
        access: LootAccess<'_>,
        landed: impl FnOnce(),
    ) {
        // An import of a Wasm plugin reaches a roll through many calls. A Wasm handler of its
        // events would wait for the store that the import holds.
        guest_call::native_handlers_only(|| self.unpack_in_place(entity, items, access, landed));
    }

    fn unpack_in_place<const N: usize>(
        &self,
        entity: &dyn BlockEntity,
        items: &RwLock<[ItemStack; N]>,
        access: LootAccess<'_>,
        landed: impl FnOnce(),
    ) {
        if !self.is_pending() {
            return;
        }
        let Some(world) = self.world.get().and_then(Weak::upgrade) else {
            return;
        };
        let position = entity.get_position();
        let container = (Arc::as_ptr(&world) as usize, position);
        let removal = matches!(access, LootAccess::Removal);
        // A handler or a loot modifier that reads the container which rolls finds it packed. A
        // removal cannot wait for that roll: its block is gone.
        if !removal && ROLLING.with_borrow(|containers| containers.contains(&container)) {
            return;
        }
        // The roll fires plugin events. Under a menu lock or the brain lock of a mob the container
        // stays packed: `Player::unpack_menu_loot` and a brain effect roll it outside.
        if !removal && (MenuScope::is_entered() || crate::entity::mob::holds_brain_lock()) {
            return;
        }
        // A hopper or a screen can hold an entity that left its chunk, which is in the save.
        let is_live = || {
            removal
                || world.level.is_chunk_loaded(&position.chunk_position())
                    && world
                        .get_live_block_entity(&position)
                        .is_some_and(|live| std::ptr::addr_eq(Arc::as_ptr(&live), entity))
        };
        // Read before the lookup, so a reload in between is not missed.
        let generation = world.loot_generation();
        if !removal && self.missed.is_in(generation) || !is_live() {
            return;
        }
        let player = match access {
            LootAccess::Open(player) => Some(player),
            LootAccess::Slot | LootAccess::Removal => None,
        };
        let _rolling = Rolling::enter(container);
        let ended = self.roll_into(items, |key, seed| {
            let Some(table) = world.get_loot_table(key) else {
                let id = entity.resource_location();
                self.missed.set(generation);
                log_unknown_table(&self.unknown_logged, id, position, key, removal);
                return None;
            };
            let (loot, random) = if world.cancelled_by_plugin(|| LootGenerateEvent::new(key.into()))
            {
                (Vec::new(), RollRandom::seeded(seed))
            } else {
                let params = LootContextParameters {
                    world: Some(&*world),
                    position: Some(position.to_centered_f64()),
                    this_entity: player.map(|player| player as &dyn EntityBase),
                    luck: player.map_or(0.0, player_luck),
                    ..Default::default()
                };
                let mut random = RollRandom::new(&params, &table, seed);
                let loot = generate_loot_from_handle_with_rng(&table, &mut random, &params);
                (loot, random)
            };
            // The save of a chunk that unloads now must have the table or the loot.
            let hold = (!removal).then(|| world.level.hold_unloads());
            is_live().then_some((loot, random, hold))
        });
        let Some((key, hold)) = ended else {
            // Another thread can have placed the loot in the meantime.
            if !self.is_pending() {
                landed();
            }
            return;
        };
        landed();
        drop(hold);
        // TODO vanilla `CriteriaTriggers.GENERATE_LOOT` runs before `setLootTable(null)`.
        if let Some(player) = player {
            player.trigger_advancement(AdvancementTrigger::PlayerGeneratesContainerLoot {
                loot_table_id: key,
            });
        }
    }
}
