use std::sync::{Mutex, MutexGuard, PoisonError};

use pumpkin_data::item_stack::{ItemStack, is_for_client};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_nbt::unread::Unread;

/// The saved entries of an item list that have no slot in the container, for example because a mod
/// made the container larger. The next save writes them back after the filled slots.
#[derive(Default)]
pub struct UnreadSlots(Mutex<Unread<Vec<NbtTag>>>);

impl UnreadSlots {
    fn lock(&self) -> MutexGuard<'_, Unread<Vec<NbtTag>>> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Replaces the entries by those of a new load.
    pub fn set(&self, entries: Unread<Vec<NbtTag>>) {
        *self.lock() = entries;
    }

    /// Keeps `stack` for the slot number `slot`.
    pub fn keep(&self, slot: u8, stack: &ItemStack) {
        if let Some(mut record) = stack.to_nbt() {
            record.put_byte("Slot", slot.cast_signed());
            self.lock().keep(NbtTag::Compound(record));
        }
    }

    /// Keeps an entry as it was saved.
    pub fn keep_saved(&self, entry: NbtTag) {
        self.lock().keep(entry);
    }

    /// Appends the entries to the list `key` of `nbt`.
    pub fn write_into(&self, nbt: &mut NbtCompound, key: &str) {
        let entries = self.lock();
        if entries.is_empty() || is_for_client() {
            return;
        }
        let mut list = match nbt.child_tags.remove(key) {
            Some(NbtTag::List(list)) => list,
            _ => Vec::new(),
        };
        entries.write_into(&mut list);
        nbt.put_list(key, list);
    }

    /// The stacks of the entries that load, each with its slot number, and the other entries.
    #[must_use]
    pub fn split(&self) -> (Vec<(u8, ItemStack)>, Vec<NbtTag>) {
        let mut list = Vec::new();
        self.lock().write_into(&mut list);
        let mut stacks = Vec::new();
        // The list has only the entries without a slot, so slot 0 can hold an item already.
        let unread = read_slots(&list, false, |slot, stack| {
            stacks.push((slot, stack));
            true
        });
        let mut saved = Vec::new();
        unread.write_into(&mut saved);
        (stacks, saved)
    }
}

/// Reads a list of stacks, each with its number in `Slot`. `put` returns `false` for a number that
/// has no slot. Returns the entries that `put` refuses or that hold no stack.
#[must_use = "a save without these entries loses them"]
pub fn read_slot_list(
    list: &[NbtTag],
    put: impl FnMut(u8, ItemStack) -> bool,
) -> Unread<Vec<NbtTag>> {
    let has_slot_0 = list.iter().any(|tag| {
        tag.extract_compound()
            .and_then(|record| record.get_numeric_int("Slot"))
            == Some(0)
    });
    read_slots(list, !has_slot_0, put)
}

/// `slot_0_is_free`: the first entry without a number goes into slot 0.
fn read_slots(
    list: &[NbtTag],
    mut slot_0_is_free: bool,
    mut put: impl FnMut(u8, ItemStack) -> bool,
) -> Unread<Vec<NbtTag>> {
    let mut unread = Unread::<Vec<NbtTag>>::new();
    for tag in list {
        let is_read = tag.extract_compound().is_some_and(|record| {
            let slot = match record.get("Slot") {
                // `ItemStackWithSlot.CODEC` reads a missing number as 0. A second item for that
                // slot stays in the save.
                None => std::mem::take(&mut slot_0_is_free).then_some(0),
                Some(NbtTag::Byte(slot)) => Some(slot.cast_unsigned()),
                tag => tag
                    .and_then(NbtTag::as_numeric_int)
                    .and_then(|slot| u8::try_from(slot).ok()),
            };
            match (slot, ItemStack::read_item_stack(record)) {
                (Some(slot), Some(stack)) => put(slot, stack),
                // An empty slot.
                (_, None) => record.child_tags.keys().all(|key| &**key == "Slot"),
                (None, Some(_)) => false,
            }
        });
        if !is_read {
            unread.keep(tag.clone());
        }
    }
    unread
}
