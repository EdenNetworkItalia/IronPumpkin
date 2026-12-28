use pumpkin_data::BlockDirection;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag, unread::Unread};
use std::any::Any;
use std::{
    hash::{Hash, Hasher},
    sync::Arc,
};

pub trait Inventory: Send + Sync + Clearable {
    fn size(&self) -> usize;

    fn is_empty(&self) -> bool;

    fn get_stack(&self, slot: usize) -> ItemStack;

    fn remove_stack(&self, slot: usize) -> ItemStack;

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack;

    fn set_stack(&self, slot: usize, stack: ItemStack);

    /// Runs `update` on one slot and writes the result back when it returns `true`. `false` for a
    /// slot outside the inventory.
    ///
    /// The caller marks the inventory dirty afterwards.
    ///
    /// The default reads and writes separately and can lose a parallel write. Inventories behind
    /// one lock override it with [`crate::update_locked_stack`].
    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        if slot >= self.size() {
            return false;
        }
        let mut stack = self.get_stack(slot);
        let changed = update(&mut stack);
        if changed {
            self.set_stack(slot, stack);
        }
        changed
    }

    fn on_open(&self) {}
    fn on_close(&self) {}

    /// Closes the inventory for the entity with the id `closer`, the cause of a container close
    /// game event. The default drops the cause.
    fn on_close_by(&self, _closer: Option<i32>) {
        self.on_close();
    }

    /// A spectator closes the inventory. A spectator is no viewer of a container block, so the
    /// default does nothing. A container vehicle emits its close game event for every user
    /// (`MinecartChest.stopOpen`).
    fn on_spectator_close(&self, _closer: Option<i32>) {}

    fn count(&self, item: &Item) -> u8 {
        let mut count = 0;

        for i in 0..self.size() {
            let stack = self.get_stack(i);
            if stack.get_item().id == item.id {
                count += stack.item_count;
            }
        }

        count
    }

    fn contains_any_predicate(&self, predicate: &(dyn Fn(&ItemStack) -> bool + Sync)) -> bool {
        for i in 0..self.size() {
            let stack = self.get_stack(i);
            if predicate(&stack) {
                return true;
            }
        }

        false
    }

    fn contains_any(&self, items: &[Item]) -> bool {
        self.contains_any_predicate(&|stack| !stack.is_empty() && items.contains(stack.get_item()))
    }

    fn write_inventory_nbt(&self, nbt: &mut NbtCompound, include_empty: bool) {
        let mut slots = Vec::new();
        let size = self.size();

        for i in 0..size {
            let stack = self.get_stack(i);

            if let Some(mut item_compound) = stack.to_nbt() {
                item_compound.put_byte("Slot", i as i8);
                slots.push(NbtTag::Compound(item_compound));
            }
        }

        if include_empty || !slots.is_empty() {
            nbt.put("Items", NbtTag::List(slots));
        }
    }

    fn get_max_count_per_stack(&self) -> u8 {
        99
    }

    fn mark_dirty(&self) {}

    /// Marks the inventory for saving after a failed transfer put its item back.
    ///
    /// Override it when `mark_dirty` has side effects vanilla skips while restoring a count.
    fn mark_restored(&self) {
        self.mark_dirty();
    }

    /// Reads the saved items. The holder keeps the returned entries and writes them back.
    #[must_use = "a save without these entries loses them"]
    fn read_data(&self, nbt: &NbtCompound, stacks: &mut [ItemStack]) -> Unread<Vec<NbtTag>> {
        sync_read_items_from_nbt(nbt, stacks)
    }

    fn is_valid_slot_for(&self, _slot: usize, _stack: &ItemStack) -> bool {
        true
    }

    fn can_transfer_to(
        &self,
        _hopper_inventory: &dyn Inventory,
        _slot: usize,
        _stack: &ItemStack,
    ) -> bool {
        true
    }

    fn is_sided(&self) -> bool {
        false
    }

    fn get_slots_for_face(&self, _direction: BlockDirection) -> &'static [usize] {
        &[]
    }

    fn can_place_item_through_face(
        &self,
        slot: usize,
        stack: &ItemStack,
        _direction: Option<BlockDirection>,
    ) -> bool {
        self.is_valid_slot_for(slot, stack)
    }

    fn can_take_item_through_face(
        &self,
        _slot: usize,
        _stack: &ItemStack,
        _direction: BlockDirection,
    ) -> bool {
        true
    }

    fn as_any(&self) -> &dyn Any;
}

pub trait Clearable {
    fn clear(&self);
}

/// Reads the `Items` of a container. The holder keeps the returned entries, which have no slot, in
/// [`super::UnreadSlots`] and writes them back.
#[must_use = "a save without these entries loses them"]
pub fn sync_read_items_from_nbt(
    nbt: &NbtCompound,
    stacks: &mut [ItemStack],
) -> Unread<Vec<NbtTag>> {
    let items = nbt.get_list("Items").unwrap_or_default();
    super::read_slot_list(items, |slot, stack| {
        let target = stacks.get_mut(usize::from(slot));
        target.map(|target| *target = stack).is_some()
    })
}

pub fn sync_write_items_to_nbt(items: &[ItemStack], nbt: &mut NbtCompound) {
    let mut slots = Vec::new();
    for (i, stack) in items.iter().enumerate() {
        if let Some(mut item_nbt) = stack.to_nbt() {
            item_nbt.put_byte("Slot", i as i8);
            slots.push(NbtTag::Compound(item_nbt));
        }
    }
    if !slots.is_empty() {
        nbt.put_list("Items", slots);
    }
}

pub struct ComparableInventory(pub Arc<dyn Inventory>);

impl PartialEq for ComparableInventory {
    fn eq(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.0, &other.0)
    }
}

impl Eq for ComparableInventory {}

impl Hash for ComparableInventory {
    fn hash<H: Hasher>(&self, state: &mut H) {
        let ptr = Arc::as_ptr(&self.0);
        ptr.hash(state);
    }
}
