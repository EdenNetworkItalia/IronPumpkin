//! `StackCopySlot`: a slot over a stack that no container holds.

use std::{any::Any, sync::Arc};

use pumpkin_data::item_stack::ItemStack;
use pumpkin_inventory::{Clearable, Inventory};

/// The stack that a [`StackCopyInventory`] reads.
type StackGetter = dyn Fn() -> ItemStack + Send + Sync;
/// The stack that a [`StackCopyInventory`] writes.
type StackSetter = dyn Fn(ItemStack) + Send + Sync;

/// `StackCopySlot`: an inventory of one slot over two callbacks.
///
/// Each read calls `get` for a copy of the stack, and each write calls `set` with the new stack. Use it as the source of a
/// [`SlotDefinition`](super::SlotDefinition) for a stack that lives in a data component, a
/// capability or a field of a mod, not in a container:
/// `SlotDefinition::new(SlotSource::Container(StackCopyInventory::new(get, set)), 0)`.
///
/// A stack that a caller changes in place is written back through `set`, as `setChanged` does in
/// `NeoForge`: a read returns a copy, and the host writes each change with `set_stack`.
pub struct StackCopyInventory {
    get: Box<StackGetter>,
    set: Box<StackSetter>,
}

impl StackCopyInventory {
    /// An inventory over `get` and `set`.
    #[must_use]
    pub fn new(
        get: impl Fn() -> ItemStack + Send + Sync + 'static,
        set: impl Fn(ItemStack) + Send + Sync + 'static,
    ) -> Arc<Self> {
        Arc::new(Self {
            get: Box::new(get),
            set: Box::new(set),
        })
    }
}

impl Clearable for StackCopyInventory {
    fn clear(&self) {
        (self.set)(ItemStack::EMPTY.clone());
    }
}

impl Inventory for StackCopyInventory {
    fn size(&self) -> usize {
        1
    }

    fn is_empty(&self) -> bool {
        (self.get)().is_empty()
    }

    fn get_stack(&self, _slot: usize) -> ItemStack {
        (self.get)()
    }

    fn remove_stack(&self, _slot: usize) -> ItemStack {
        let stack = (self.get)();
        (self.set)(ItemStack::EMPTY.clone());
        stack
    }

    fn remove_stack_specific(&self, _slot: usize, amount: u8) -> ItemStack {
        let mut stack = (self.get)();
        let removed = stack.split(amount);
        (self.set)(stack);
        removed
    }

    fn set_stack(&self, _slot: usize, stack: ItemStack) {
        (self.set)(stack);
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use pumpkin_data::item::Item;

    use super::*;

    /// A store that the callbacks read and write.
    fn store(stack: ItemStack) -> (Arc<Mutex<ItemStack>>, Arc<StackCopyInventory>) {
        let cell = Arc::new(Mutex::new(stack));
        let (read, write) = (cell.clone(), cell.clone());
        let inventory = StackCopyInventory::new(
            move || read.lock().unwrap().clone(),
            move |stack| *write.lock().unwrap() = stack,
        );
        (cell, inventory)
    }

    #[test]
    fn a_read_returns_a_copy_of_the_stack_of_the_callback() {
        let (cell, inventory) = store(ItemStack::new(5, &Item::STONE));
        let mut copy = inventory.get_stack(0);
        copy.item_count = 1;
        assert_eq!(inventory.get_stack(0).item_count, 5);
        assert_eq!(cell.lock().unwrap().item_count, 5);
        assert_eq!(inventory.size(), 1);
        assert!(!inventory.is_empty());
    }

    #[test]
    fn a_write_goes_through_the_setter() {
        let (cell, inventory) = store(ItemStack::EMPTY.clone());
        assert!(inventory.is_empty());
        inventory.set_stack(0, ItemStack::new(3, &Item::DIRT));
        assert_eq!(cell.lock().unwrap().item.id, Item::DIRT.id);
        assert_eq!(cell.lock().unwrap().item_count, 3);
    }

    #[test]
    fn a_split_takes_a_part_and_writes_the_rest() {
        let (cell, inventory) = store(ItemStack::new(10, &Item::STONE));
        let taken = inventory.remove_stack_specific(0, 4);
        assert_eq!(taken.item_count, 4);
        assert_eq!(cell.lock().unwrap().item_count, 6);
    }

    #[test]
    fn a_remove_and_a_clear_empty_the_stack_of_the_callback() {
        let (cell, inventory) = store(ItemStack::new(10, &Item::STONE));
        let removed = inventory.remove_stack(0);
        assert_eq!(removed.item_count, 10);
        assert!(cell.lock().unwrap().is_empty());
        inventory.set_stack(0, ItemStack::new(2, &Item::STONE));
        inventory.clear();
        assert!(cell.lock().unwrap().is_empty());
    }
}
