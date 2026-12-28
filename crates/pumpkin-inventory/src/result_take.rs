//! A take of a result (anvil, grindstone) that waits for the handlers of an event.
//!
//! The inputs and the result leave their slots before the event fires. The player gets the result
//! after it, and the inputs are used up. Only a handler that puts stacks back through the event
//! fills the input slots again, so a handler or a close of the screen makes no second copy.

use std::sync::PoisonError;

use pumpkin_data::item_stack::ItemStack;
use pumpkin_protocol::java::server::play::SlotActionType;

use crate::{
    inventory::Inventory,
    screen_handler::{InventoryPlayer, ScreenHandler, give_back, offer_or_drop_stack},
    slot::{NormalSlot, Slot},
};

/// Runs its closure when the code after it panics. The handler of a plugin can panic while a taken
/// stack is in no slot, and the closure gives that stack back.
pub struct OnPanic<F: FnMut()>(pub F);

impl<F: FnMut()> Drop for OnPanic<F> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            (self.0)();
        }
    }
}

/// Runs the callbacks of a take for a stack that left `slot` (`Slot.onTake` and
/// `Item.onCraftedBy`), and returns the stack.
pub fn finish_take<S: Slot + ?Sized>(
    player: &dyn InventoryPlayer,
    slot: &S,
    mut taken: ItemStack,
) -> ItemStack {
    let undo = OnPanic(|| offer_or_drop_stack(player, taken.clone()));
    slot.on_take_item(player, &taken);
    drop(undo);
    player.on_crafted_post_process(&mut taken);
    taken
}

/// A click on the slot `result` of a menu that makes its result again with `update`. The drop key
/// with Control drops each result that the inputs give, as in `AbstractContainerMenu.doClick`.
pub fn click_result<M: ScreenHandler>(
    menu: &mut M,
    result: usize,
    button: i32,
    action_type: &SlotActionType,
    player: &dyn InventoryPlayer,
    update: impl Fn(&mut M),
) {
    // The inputs can be other ones since the last click.
    update(menu);
    let slot = menu.get_behaviour().slots[result].clone();
    let first = slot.get_cloned_stack();
    let drops_all = matches!(action_type, SlotActionType::Throw) && button == 1;
    loop {
        menu.internal_on_slot_click(result as i32, button, action_type.clone(), player);
        let is_taken = !slot.has_stack();
        update(menu);
        let next = slot.get_cloned_stack();
        if !drops_all || !is_taken || next.is_empty() || next.item.id != first.item.id {
            return;
        }
    }
}

/// Whether a double click on the slot `clicked` collects items: the cursor holds a stack, and the
/// slot has nothing to take.
pub fn double_click_collects(
    menu: &impl ScreenHandler,
    clicked: i32,
    player: &dyn InventoryPlayer,
) -> bool {
    let behaviour = menu.get_behaviour();
    let is_free = usize::try_from(clicked)
        .ok()
        .and_then(|index| behaviour.slots.get(index))
        .is_some_and(|slot| !slot.has_stack() || !slot.can_take_items(player));
    is_free
        && !behaviour
            .cursor_stack
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .is_empty()
}

/// Where the click that takes a result puts it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ResultTarget {
    Cursor,
    /// A shift click.
    Inventory,
    /// A number key, with the slot of the player inventory.
    Hotbar(usize),
    /// The drop key.
    World,
}

/// Where a click on the slot `result` puts the result. `None` for a click that takes nothing.
/// `inventory` is the range of the player slots of `menu`.
pub fn result_target(
    menu: &impl ScreenHandler,
    result: usize,
    inventory: (i32, i32),
    button: i32,
    action_type: &SlotActionType,
    player: &dyn InventoryPlayer,
) -> Option<ResultTarget> {
    let behaviour = menu.get_behaviour();
    let slot = &behaviour.slots[result];
    let output = slot.get_stack();
    if behaviour.is_closed() || output.is_empty() || !slot.can_take_items(player) {
        return None;
    }
    let cursor = behaviour
        .cursor_stack
        .lock()
        .unwrap_or_else(PoisonError::into_inner);
    match action_type {
        SlotActionType::Pickup if matches!(button, 0 | 1) => {
            let fits = cursor.is_empty()
                || (cursor.are_items_and_components_equal(&output)
                    && cursor.item_count.saturating_add(output.item_count)
                        <= output.get_max_stack_size());
            fits.then_some(ResultTarget::Cursor)
        }
        SlotActionType::QuickMove if matches!(button, 0 | 1) => menu
            .has_room(&output, inventory.0, inventory.1)
            .then_some(ResultTarget::Inventory),
        SlotActionType::Swap if matches!(button, 0..9 | 40) => {
            let slot = button as usize;
            let held = player.get_inventory().get_stack(slot);
            held.is_empty().then_some(ResultTarget::Hotbar(slot))
        }
        SlotActionType::Throw => cursor.is_empty().then_some(ResultTarget::World),
        _ => None,
    }
}

/// Gives a result that is in no slot to the player, where the click wanted it.
///
/// The player gets it in the inventory when the screen closed or the place is taken. The result of
/// a player that left falls to the ground: its data can be saved already.
pub fn give_result(
    menu: &mut impl ScreenHandler,
    target: ResultTarget,
    inventory: (i32, i32),
    mut output: ItemStack,
    player: &dyn InventoryPlayer,
) {
    if player.is_leaving() {
        player.drop_item(output, false);
        return;
    }
    match target {
        ResultTarget::World => player.drop_item(output, true),
        ResultTarget::Hotbar(slot) => {
            give_back(
                player,
                &NormalSlot::new(player.get_inventory(), slot),
                output,
            );
        }
        ResultTarget::Inventory => {
            menu.insert_item(&mut output, inventory.0, inventory.1, true);
            if !output.is_empty() {
                player.drop_item(output, false);
            }
        }
        ResultTarget::Cursor => {
            let behaviour = menu.get_behaviour();
            let mut cursor = behaviour
                .cursor_stack
                .lock()
                .unwrap_or_else(PoisonError::into_inner);
            if cursor.is_empty() && !behaviour.is_closed() {
                *cursor = output;
            } else if cursor.are_items_and_components_equal(&output)
                && cursor.item_count.saturating_add(output.item_count)
                    <= output.get_max_stack_size()
            {
                cursor.increment(output.item_count);
            } else {
                drop(cursor);
                offer_or_drop_stack(player, output);
            }
        }
    }
}

/// Puts an input that is in no slot back into its slot.
///
/// The player gets it when the screen closed or the slot holds another item. The input of a player
/// that left falls to the ground (`AbstractContainerMenu.dropOrPlaceInInventory`). The slot takes
/// any item: a handler of the event can have replaced the input.
pub fn return_input(
    menu: &impl ScreenHandler,
    slot: usize,
    mut input: ItemStack,
    player: &dyn InventoryPlayer,
) {
    if input.is_empty() {
        return;
    }
    if player.is_leaving() {
        player.drop_item(input, false);
        return;
    }
    let behaviour = menu.get_behaviour();
    if !behaviour.is_closed() {
        behaviour.slots[slot].put_in(&mut input, u8::MAX);
    }
    if !input.is_empty() {
        offer_or_drop_stack(player, input);
    }
}
