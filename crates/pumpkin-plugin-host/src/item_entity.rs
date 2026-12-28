//! The host work of `take-item-entity`, a function of the hand-written interface `neoforge-events`.

use std::sync::{Arc, PoisonError};

use pumpkin_core::entity::EntityBase;
use pumpkin_data::item_stack::ItemStack;

use crate::guest;

/// Removes the item entity `entity` and returns the stack that it has at that moment. `None`, and no
/// change, when it is no item entity or when somebody took or removed it before.
///
/// The claim alone is not enough: a hopper can take a part between a read of the stack and the claim.
/// Every pickup and merge changes the stack under its lock, so both happen under that lock here. It
/// ends before `finish_discard`, which can fire an event.
#[must_use]
pub fn take_item_entity(entity: &Arc<dyn EntityBase>) -> Option<ItemStack> {
    let world = entity.get_entity().world.load_full();
    let taken = {
        let mut stack = entity
            .get_item_entity()?
            .get_item_stack()
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        if stack.is_empty() || !world.claim_discard(entity.as_ref()) {
            return None;
        }
        std::mem::replace(&mut *stack, ItemStack::EMPTY.clone())
    };
    let entity = Arc::clone(entity);
    guest::defer("take-item-entity", move || {
        world.finish_discard(entity.as_ref());
    });
    Some(taken)
}
