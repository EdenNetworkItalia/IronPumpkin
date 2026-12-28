use std::sync::{
    RwLock,
    atomic::{AtomicBool, Ordering},
};

use pumpkin_data::item_stack::ItemStack;

use super::update_locked_stack;

/// Whether a block entity left its block. A hopper or a menu can still hold it, and an item that goes
/// in then is lost.
#[derive(Default)]
pub struct Closed(AtomicBool);

impl Closed {
    #[must_use]
    pub const fn new() -> Self {
        Self(AtomicBool::new(false))
    }

    /// Each later [`Self::update`] changes nothing. An update that runs now ends before the caller
    /// gets the item lock, so take the content after this call.
    pub fn close(&self) {
        self.0.store(true, Ordering::SeqCst);
    }

    /// Call this under the item lock.
    #[must_use]
    pub fn is_closed(&self) -> bool {
        self.0.load(Ordering::SeqCst)
    }

    /// [`update_locked_stack`] while the block entity is open.
    pub fn update<S: AsMut<[ItemStack]> + ?Sized>(
        &self,
        stacks: &RwLock<S>,
        slot: usize,
        update: &mut dyn FnMut(&mut ItemStack) -> bool,
    ) -> bool {
        update_locked_stack(stacks, slot, &mut |stack| {
            !self.is_closed() && update(stack)
        })
    }
}
