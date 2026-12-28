#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

use std::{any::Any, sync::Mutex as StdMutex};

use pumpkin_data::item::Item;
use pumpkin_inventory::SimpleInventory;

use super::*;

/// A chest with a hopper under it: each separate read of a slot gives the hopper time to take it.
struct HopperChest {
    chest: SimpleInventory,
    taken: StdMutex<u32>,
}

impl Clearable for HopperChest {
    fn clear(&self) {
        self.chest.clear();
    }
}

impl Storage for HopperChest {
    fn size(&self) -> usize {
        self.chest.size()
    }

    fn is_empty(&self) -> bool {
        self.chest.is_empty()
    }

    fn get_stack(&self, slot: usize) -> Stack {
        let stack = self.chest.remove_stack(slot);
        *self.taken.lock().unwrap() += u32::from(stack.item_count);
        stack
    }

    fn remove_stack(&self, slot: usize) -> Stack {
        self.chest.remove_stack(slot)
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> Stack {
        self.chest.remove_stack_specific(slot, amount)
    }

    fn set_stack(&self, slot: usize, stack: Stack) {
        self.chest.set_stack(slot, stack);
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut Stack) -> bool) -> bool {
        self.chest.update_stack(slot, update)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Slot 0 holds 10 stone, slot 1 is empty.
fn chest() -> (Arc<HopperChest>, Inventory) {
    let chest = Arc::new(HopperChest {
        chest: SimpleInventory::new(2),
        taken: StdMutex::new(0),
    });
    chest.chest.set_stack(0, Stack::new(10, &Item::STONE));
    let inventory = Inventory(InventoryProvider::Generic(chest.clone()));
    (chest, inventory)
}

fn total(chest: &HopperChest) -> u32 {
    let held = (0..2).map(|slot| u32::from(chest.chest.get_stack(slot).item_count));
    held.sum::<u32>() + *chest.taken.lock().unwrap()
}

#[test]
fn an_insert_beside_a_hopper_makes_no_second_copy() {
    let (chest, inventory) = chest();
    assert!(inventory.insert(Stack::new(5, &Item::STONE)).is_none());
    assert_eq!(total(&chest), 15);
}

#[test]
fn an_insert_returns_what_does_not_fit() {
    let (chest, inventory) = chest();
    chest.chest.set_stack(1, Stack::new(60, &Item::DIRT));
    let left = inventory.insert(Stack::new(64, &Item::STONE)).unwrap();
    assert_eq!(left.item_count, 10);
    assert_eq!(chest.chest.get_stack(0).item_count, 64);
}

#[test]
fn a_removal_beside_a_hopper_makes_no_second_copy() {
    let (chest, inventory) = chest();
    assert!(
        inventory
            .remove_target(Stack::new(3, &Item::STONE))
            .is_none()
    );
    assert_eq!(total(&chest), 7);

    let left = inventory.remove(0..2, 20, |held| held.item.id == Item::STONE.id);
    assert_eq!(left, 13);
    assert_eq!(total(&chest), 0);
}
