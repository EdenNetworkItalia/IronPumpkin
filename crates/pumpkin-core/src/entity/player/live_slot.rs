//! Changes of the live stack in a slot of the player.
//!
//! A use reads a copy of the stack, fires events and gives its result. A handler or another thread
//! can move the stack in the meantime: a drop, a death, a screen. So a use takes from the slot in
//! one step under the lock of the inventory, before its result appears, and a copy goes back only
//! over the stack it was made from.

use std::sync::{Arc, PoisonError, RwLockWriteGuard};

use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::player::player_inventory::PlayerInventory;
use pumpkin_util::{GameMode, Hand};

use super::Player;
use crate::entity::EntityBase;

impl Player {
    /// The inventory slot of `hand`.
    pub(crate) fn hand_slot(&self, hand: Hand) -> usize {
        match hand {
            Hand::Right => usize::from(self.inventory.get_selected_slot()),
            Hand::Left => PlayerInventory::OFF_HAND_SLOT,
        }
    }

    /// Runs `update` on the live stack of a slot and keeps its change when it returns `true`.
    /// `update` runs under the lock of the inventory: it must not use the inventory or fire events.
    ///
    /// The slots of a player that left stay as they are, because its save has them. The save reads
    /// them under the same lock.
    pub(crate) fn update_slot(
        &self,
        slot: usize,
        update: impl FnOnce(&mut ItemStack) -> bool,
    ) -> bool {
        if slot < PlayerInventory::MAIN_SIZE {
            let mut main = self
                .inventory
                .main_inventory
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            if self.action_gate.has_left() {
                return false;
            }
            let mut stack = main[slot].clone();
            let changed = update(&mut stack);
            if changed {
                main[slot] = stack;
            }
            return changed;
        }
        let Some(equipment_slot) = self.inventory.equipment_slots.get(&slot) else {
            return false;
        };
        let mut equipment = self
            .inventory
            .entity_equipment
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if self.action_gate.has_left() {
            return false;
        }
        let mut stack = equipment.get(equipment_slot);
        let changed = update(&mut stack);
        if changed {
            equipment.put(equipment_slot, stack);
        }
        changed
    }

    /// The main inventory, locked for a swap with a container in one step. `None` for a player that
    /// left: its save has the slots. The holder must not use the inventory or fire events.
    pub(crate) fn lock_live_main_inventory(
        &self,
    ) -> Option<RwLockWriteGuard<'_, [ItemStack; PlayerInventory::MAIN_SIZE]>> {
        let main = self
            .inventory
            .main_inventory
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        (!self.action_gate.has_left()).then_some(main)
    }

    /// Puts `after` in a slot that still holds `before`.
    pub(crate) fn replace_slot(&self, slot: usize, before: &ItemStack, after: ItemStack) -> bool {
        self.update_slot(slot, |current| {
            if !current.are_equal(before) {
                return false;
            }
            *current = after;
            true
        })
    }

    /// Puts the result of a use of `before` in the slot, see [`Player::used_hand_stack`]. Returns
    /// the new stack of the slot, `None` when the slot stays as it is.
    pub(crate) fn commit_used_slot(
        &self,
        slot: usize,
        before: &ItemStack,
        after: &ItemStack,
    ) -> Option<ItemStack> {
        let mut written = None;
        self.update_slot(slot, |current| {
            let Some(stack) = Self::used_hand_stack(current, before, after) else {
                return false;
            };
            *current = stack.clone();
            written = Some(stack);
            true
        });
        if written.is_none() && after.item_count < before.item_count {
            self.shrink_moved_stack(before, before.item_count - after.item_count);
        }
        written
    }

    /// A handler moved the used stack to another slot. Vanilla shrinks the stack object, wherever
    /// it is.
    fn shrink_moved_stack(&self, used: &ItemStack, count: u8) {
        let equipment = self.inventory.equipment_slots.keys().copied();
        (0..PlayerInventory::MAIN_SIZE)
            .chain(equipment)
            .any(|slot| {
                self.update_slot(slot, |current| {
                    if !current.are_equal(used) {
                        return false;
                    }
                    current.decrement(count);
                    if current.is_empty() {
                        current.clear();
                    }
                    true
                })
            });
    }

    /// Takes `count` items out of a slot that still holds the items of `expected`.
    pub(crate) fn take_from_slot(
        &self,
        slot: usize,
        expected: &ItemStack,
        count: u8,
    ) -> Option<ItemStack> {
        let mut taken = None;
        self.update_slot(slot, |current| {
            if count == 0
                || current.item_count < count
                || !current.are_items_and_components_equal(expected)
            {
                return false;
            }
            taken = Some(current.split(count));
            if current.is_empty() {
                current.clear();
            }
            true
        });
        taken
    }

    /// One item of `held` leaves the slot before `insert` puts it in a container. What `insert`
    /// leaves goes back. `false` when the container did not take the item.
    pub(crate) fn move_item_into(
        &self,
        slot: usize,
        held: &ItemStack,
        insert: impl FnOnce(&mut ItemStack),
    ) -> bool {
        if self.gamemode.load() == GameMode::Creative {
            let mut copy = held.copy_with_count(1);
            insert(&mut copy);
            return copy.is_empty();
        }
        let Some(mut item) = self.take_from_slot(slot, held, 1) else {
            return false;
        };
        insert(&mut item);
        let moved = item.is_empty();
        if moved {
            self.sync_hand_slot(slot, self.inventory.get_slot(slot));
        } else {
            self.give_back(slot, item);
        }
        moved
    }

    /// Undoes [`Self::take_from_slot`]: into the slot, else the inventory, else on the ground.
    pub(crate) fn give_back(&self, slot: usize, stack: ItemStack) {
        let mut rest = stack;
        if self.action_gate.has_left() {
            // The save does not see the inventory any more.
            self.add_dropped_item(rest, false);
            return;
        }
        self.update_slot(slot, |current| {
            if current.is_empty() {
                *current = std::mem::replace(&mut rest, ItemStack::EMPTY.clone());
                return true;
            }
            let room = current
                .get_max_stack_size()
                .saturating_sub(current.item_count);
            if room < rest.item_count || !current.are_items_and_components_equal(&rest) {
                return false;
            }
            current.increment(rest.item_count);
            rest = ItemStack::EMPTY.clone();
            true
        });
        if !rest.is_empty() {
            self.inventory.insert_stack_anywhere(&mut rest);
        }
        if !rest.is_empty() {
            self.spawn_dropped_item(rest, false);
        }
        self.sync_hand_slot(slot, self.inventory.get_slot(slot));
    }

    /// Vanilla `ItemUtils.createFilledResult` for a player who is not in creative mode: one item
    /// of `held` leaves the slot, then `result` goes into the slot when it is empty, else into the
    /// inventory, else on the ground. `false` when the slot no longer holds `held`.
    pub(crate) fn exchange_used_item(
        &self,
        slot: usize,
        held: &ItemStack,
        result: ItemStack,
    ) -> bool {
        if self.take_from_slot(slot, held, 1).is_none() {
            self.sync_hand_slot(slot, self.inventory.get_slot(slot));
            return false;
        }
        self.give_back(slot, result);
        true
    }

    /// The one item that a use of `hand` turns into `entity` leaves the hand before the entity
    /// enters the world. `false` when `held` is no longer in the hand, or when a plugin refused
    /// the entity: then the item is back.
    pub(crate) fn use_item_to_spawn(
        &self,
        hand: Hand,
        held: &ItemStack,
        entity: Arc<dyn EntityBase>,
    ) -> bool {
        self.use_item_for(hand, held, || self.world().spawn_entity(entity))
    }

    /// [`Self::use_item_to_spawn`] with the spawn as a function.
    pub(crate) fn use_item_for(
        &self,
        hand: Hand,
        held: &ItemStack,
        spawn: impl FnOnce() -> bool,
    ) -> bool {
        let slot = self.hand_slot(hand);
        if self.gamemode.load() == GameMode::Creative {
            return spawn();
        }
        let Some(item) = self.take_from_slot(slot, held, 1) else {
            self.resync_hand_slot(hand);
            return false;
        };
        if spawn() {
            return true;
        }
        self.give_back(slot, item);
        false
    }
}
