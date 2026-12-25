use std::collections::VecDeque;
use std::sync::Weak;

use pumpkin_data::item_stack::ItemStack;

use crate::entity::item::ItemEntity;

/// The most stacks that a player keeps here. The oldest one leaves first and is gone.
const MAX_STACKS: usize = 16;

/// Where a creative client put a stack.
pub enum Place {
    Slot(usize),
    Drop(Weak<ItemEntity>),
}

/// The stacks with data that their creative client does not see, such as the item of an absent
/// mod, after a packet took them out of a slot.
///
/// A creative client moves a stack with two packets: one that empties the slot, and one that puts
/// what the client sees in another slot or drops it. This store joins them again, in either order:
/// a throw and a shift-click can send the new place first. Each stack is in one place at a time,
/// here or in the world, so a client never gets two from one. The store dies with the connection.
#[derive(Default)]
pub struct HiddenStacks {
    /// What the client sees of a stack, and the stack.
    removed: VecDeque<(ItemStack, ItemStack)>,
    /// The stacks that a client put somewhere and that match no removed one yet.
    arrived: VecDeque<(ItemStack, Place)>,
}

fn push<T>(queue: &mut VecDeque<T>, value: T) {
    if queue.len() == MAX_STACKS {
        queue.pop_front();
    }
    queue.push_back(value);
}

impl HiddenStacks {
    /// Takes out the newest removed stack that the client sees as exactly `incoming`.
    pub fn take(&mut self, incoming: &ItemStack) -> Option<ItemStack> {
        let index = self
            .removed
            .iter()
            .rposition(|(shown, _)| shown.are_equal(incoming))?;
        Some(self.removed.remove(index)?.1)
    }

    /// Records that the client put `stack` at `place` and that [`Self::take`] had nothing for it.
    pub fn arrive(&mut self, stack: ItemStack, place: Place) {
        if !stack.is_empty() {
            push(&mut self.arrived, (stack, place));
        }
    }

    /// Stores `stack`, which left its slot and which the client sees as `shown`. When the client
    /// already put it somewhere, `exchange` replaces the stack at that place instead: it gets the
    /// place, the stack that has to be there, and the new one, and returns whether it did.
    pub fn remove(
        &mut self,
        shown: ItemStack,
        stack: ItemStack,
        mut exchange: impl FnMut(&Place, &ItemStack, &ItemStack) -> bool,
    ) {
        while let Some(index) = self
            .arrived
            .iter()
            .rposition(|(arrived, _)| arrived.are_equal(&shown))
        {
            if let Some((arrived, place)) = self.arrived.remove(index)
                && exchange(&place, &arrived, &stack)
            {
                return;
            }
        }
        push(&mut self.removed, (shown, stack));
    }
}
