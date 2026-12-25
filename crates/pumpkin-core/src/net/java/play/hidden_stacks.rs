use std::collections::VecDeque;
use std::sync::Weak;
use std::time::{Duration, Instant};

use pumpkin_data::item_stack::ItemStack;

use crate::entity::item::ItemEntity;

/// The most stacks that a player keeps here. The oldest one leaves first and is gone.
const MAX_STACKS: usize = 16;

/// The longest time between the packet with the new place of a stack and the one that empties its old
/// slot. The client sends both at once. Without a limit, the hidden data could go into an equal stack
/// that the client put somewhere long ago.
const MAX_ARRIVAL_AGE: Duration = Duration::from_secs(1);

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
    /// The stacks that a client put somewhere and that match no removed one yet, with the time.
    arrived: VecDeque<(ItemStack, Place, Instant)>,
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

    /// Stores again what [`Self::take`] gave for `incoming` and what got no place.
    pub fn put_back(&mut self, incoming: ItemStack, stack: ItemStack) {
        push(&mut self.removed, (incoming, stack));
    }

    /// Records that the client put `stack` at `place` and that [`Self::take`] had nothing for it.
    pub fn arrive(&mut self, stack: ItemStack, place: Place, now: Instant) {
        if !stack.is_empty() {
            push(&mut self.arrived, (stack, place, now));
        }
    }

    /// Stores `stack`, which left its slot and which the client sees as `shown`. When the client
    /// already put it somewhere, `exchange` replaces the stack at that place instead: it gets the
    /// place, the stack that has to be there, and the new one, and returns whether it did.
    pub fn remove(
        &mut self,
        shown: ItemStack,
        stack: ItemStack,
        now: Instant,
        mut exchange: impl FnMut(&Place, &ItemStack, &ItemStack) -> bool,
    ) {
        self.arrived
            .retain(|(.., time)| now.duration_since(*time) <= MAX_ARRIVAL_AGE);
        while let Some(index) = self
            .arrived
            .iter()
            .rposition(|(arrived, ..)| arrived.are_equal(&shown))
        {
            if let Some((arrived, place, _)) = self.arrived.remove(index)
                && exchange(&place, &arrived, &stack)
            {
                return;
            }
        }
        push(&mut self.removed, (shown, stack));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::item::Item;

    /// An equal stack that the client put somewhere long ago does not get the data.
    #[test]
    fn a_late_removal_goes_to_no_old_place() {
        let shown = ItemStack::new(2, &Item::STONE);
        let mut hidden = shown.clone();
        hidden.set_custom_name("hidden".to_owned());
        let start = Instant::now();
        for (age, reaches_place) in [
            (MAX_ARRIVAL_AGE, true),
            (MAX_ARRIVAL_AGE + Duration::from_millis(1), false),
        ] {
            let mut stacks = HiddenStacks::default();
            stacks.arrive(shown.clone(), Place::Slot(1), start);
            let mut exchanges = 0;
            stacks.remove(shown.clone(), hidden.clone(), start + age, |_, old, new| {
                exchanges += 1;
                old.are_equal(&shown) && new.are_equal(&hidden)
            });
            assert_eq!(exchanges, usize::from(reaches_place));
            // The stack is at its place or in the memory, never both.
            assert_eq!(stacks.take(&shown).is_some(), !reaches_place);
            assert!(stacks.take(&shown).is_none());
        }
    }
}
