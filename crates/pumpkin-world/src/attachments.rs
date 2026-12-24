//! The storage of `NeoForge` data attachments on a holder, and the seam through which chunk saving
//! reaches the attachment types of native mods (`ironpumpkin_mods::attachments`).
//!
//! A holder keeps an [`Attachments`] slot. The slot holds no map until the first attachment is
//! stored, so a holder without attachments allocates nothing. The values are type-erased here:
//! the attachment types, which know the value types, live in `ironpumpkin-mods`.

use std::{
    any::Any,
    fmt::Display,
    sync::{Arc, Mutex, MutexGuard, Once, OnceLock, PoisonError},
};

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag, unread::Unread};

use crate::chunk::ChunkData;

/// The NBT key of the attachments of a holder.
///
/// `NeoForge`: `AttachmentHolder.ATTACHMENTS_NBT_KEY`.
pub const ATTACHMENTS_NBT_KEY: &str = "neoforge:attachments";

/// The value of one attachment.
pub type AttachmentValue = Box<dyn Any + Send + Sync>;

/// One attachment with its own lock, so a mod can change one type of a holder while it reads
/// another.
pub type AttachmentCell = Arc<Mutex<AttachmentValue>>;

/// A new cell for `value`.
#[must_use]
pub fn new_cell(value: AttachmentValue) -> AttachmentCell {
    Arc::new(Mutex::new(value))
}

/// The root key, beside [`ATTACHMENTS_NBT_KEY`], of the saved entries that did not read and that
/// the game then replaced or removed. They are never read as attachments again.
pub const REPLACED_NBT_KEY: &str = "ironpumpkin:replaced_attachments";

/// The key of a saved value without entries, once a type saves a value beside it.
const UNREAD_VALUE_KEY: &str = "ironpumpkin:unread";

/// The saved attachments of a holder that the server cannot use, for the next save: the entries
/// of absent mods and the entries that do not read. No mod and no client gets them.
#[derive(Clone, Default)]
pub struct UnreadAttachments {
    entries: Unread<NbtCompound>,
    /// A saved value of the holder that is not a compound, or a compound without entries.
    value: Option<Box<NbtTag>>,
}

impl UnreadAttachments {
    /// Keeps the entry `name` as it was saved.
    pub fn keep(&mut self, name: &str, tag: NbtTag) {
        self.entries.keep(name, tag);
    }

    /// Drops the entry `name` and returns it.
    pub fn remove(&mut self, name: &str) -> Option<NbtTag> {
        self.entries.remove(name)
    }

    /// Keeps the entry `name`, or the one of that name that is there.
    fn keep_first(&mut self, name: &str, tag: NbtTag) {
        let first = self.entries.remove(name).unwrap_or(tag);
        self.entries.keep(name, first);
    }

    /// [`keep_saved`](Self::keep_saved), where what is there stays.
    fn keep_saved_first(&mut self, saved: &NbtTag) {
        match saved {
            NbtTag::Compound(entries) if !entries.is_empty() => {
                for (name, tag) in &entries.child_tags {
                    self.keep_first(name, tag.clone());
                }
            }
            value => {
                self.value.get_or_insert_with(|| Box::new(value.clone()));
            }
        }
    }

    /// Keeps the whole saved value of a holder, which no type reads.
    pub fn keep_saved(&mut self, saved: &NbtTag) {
        match saved {
            NbtTag::Compound(entries) if !entries.is_empty() => {
                for (name, tag) in &entries.child_tags {
                    self.keep(name, tag.clone());
                }
            }
            value => self.value = Some(Box::new(value.clone())),
        }
    }

    /// Whether nothing is kept.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.entries.is_empty() && self.value.is_none()
    }

    /// The value to save for a holder whose types write `typed`, `None` for no key.
    #[must_use]
    pub fn saved(&self, typed: Option<NbtCompound>) -> Option<NbtTag> {
        if self.is_empty() {
            return typed.map(NbtTag::Compound);
        }
        let mut out = typed.unwrap_or_default();
        self.entries.write_into(&mut out);
        match self.value.as_deref() {
            Some(value) if out.is_empty() => return Some(value.clone()),
            Some(NbtTag::Compound(empty)) if empty.is_empty() => {}
            Some(value) if !out.has(UNREAD_VALUE_KEY) => out.put(UNREAD_VALUE_KEY, value.clone()),
            _ => {}
        }
        Some(NbtTag::Compound(out))
    }
}

/// The attachments of one holder, by the index of their attachment type.
#[derive(Clone, Default)]
pub struct AttachmentMap {
    entries: Vec<(u32, AttachmentCell)>,
    /// What the holder saves beside the values of its types.
    pub unread: UnreadAttachments,
    /// The unread entries that the game replaced or removed, saved under [`REPLACED_NBT_KEY`].
    replaced: UnreadAttachments,
}

impl AttachmentMap {
    /// The cell of the type `index`.
    #[must_use]
    pub fn get(&self, index: u32) -> Option<&AttachmentCell> {
        self.entries
            .iter()
            .find_map(|(i, cell)| (*i == index).then_some(cell))
    }

    /// Stores `value` for the type `index` in a new cell and returns the cell.
    ///
    /// # Errors
    ///
    /// The cell that the type already has, and `value`.
    pub fn insert_new(
        &mut self,
        index: u32,
        value: AttachmentValue,
    ) -> Result<AttachmentCell, (AttachmentCell, AttachmentValue)> {
        if let Some(cell) = self.get(index) {
            return Err((cell.clone(), value));
        }
        let cell = new_cell(value);
        self.entries.push((index, cell.clone()));
        Ok(cell)
    }

    /// Stores `cell` for the type `index` and returns the previous cell.
    pub fn insert(&mut self, index: u32, cell: AttachmentCell) -> Option<AttachmentCell> {
        if let Some(slot) = self
            .entries
            .iter_mut()
            .find_map(|(i, slot)| (*i == index).then_some(slot))
        {
            return Some(std::mem::replace(slot, cell));
        }
        self.entries.push((index, cell));
        None
    }

    /// Moves the unread entry `name`, which the game replaces or removes, to the replaced ones,
    /// so its saved bytes are not lost. Returns whether there was one.
    pub fn replace_unread(&mut self, name: &str) -> bool {
        let Some(tag) = self.unread.remove(name) else {
            return false;
        };
        self.replaced.keep_first(name, tag);
        true
    }

    /// Takes the values of the types out of the map, so only the saved entries stay.
    pub fn take_cells(&mut self) -> Vec<(u32, AttachmentCell)> {
        std::mem::take(&mut self.entries)
    }

    /// Whether the holder keeps nothing, typed or saved.
    #[must_use]
    pub fn is_bare(&self) -> bool {
        self.entries.is_empty() && self.unread.is_empty() && self.replaced.is_empty()
    }

    /// Removes the cell of the type `index` and returns it.
    pub fn remove(&mut self, index: u32) -> Option<AttachmentCell> {
        let position = self.entries.iter().position(|(i, _)| *i == index)?;
        Some(self.entries.swap_remove(position).1)
    }

    /// Whether the map has a value of the type `index`.
    #[must_use]
    pub fn contains(&self, index: u32) -> bool {
        self.get(index).is_some()
    }

    /// Whether the map has no value. The kept entries do not count.
    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    /// The type indices and cells.
    pub fn iter(&self) -> impl Iterator<Item = (u32, &AttachmentCell)> {
        self.entries.iter().map(|(index, cell)| (*index, cell))
    }

    /// A copy of the type indices and cells, to read the values without the lock of the map.
    #[must_use]
    pub fn cells(&self) -> Vec<(u32, AttachmentCell)> {
        self.entries.clone()
    }
}

/// The attachment slot of a holder: no map until the first attachment.
#[derive(Default)]
pub struct Attachments {
    map: Mutex<Option<Box<AttachmentMap>>>,
    /// Held while a sync payload of the holder is encoded and sent, so the payloads leave in
    /// the order of their snapshots.
    sync: Mutex<()>,
}

impl Attachments {
    /// The map of the holder, `None` before the first attachment. A caller that stores a value
    /// creates the map with `get_or_insert_with(Box::default)`. A caller must not lock a cell
    /// while it holds this lock.
    pub fn lock(&self) -> MutexGuard<'_, Option<Box<AttachmentMap>>> {
        self.map.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the holder has at least one attachment.
    ///
    /// `NeoForge`: `IAttachmentHolder#hasAttachments`.
    #[must_use]
    pub fn has_attachments(&self) -> bool {
        self.lock().as_ref().is_some_and(|map| !map.is_empty())
    }

    /// The cell of the type `index`.
    #[must_use]
    pub fn cell(&self, index: u32) -> Option<AttachmentCell> {
        self.lock().as_ref()?.get(index).cloned()
    }

    /// A copy of the type indices and cells, empty without attachments.
    #[must_use]
    pub fn cells(&self) -> Vec<(u32, AttachmentCell)> {
        self.lock()
            .as_ref()
            .map_or_else(Vec::new, |map| map.cells())
    }

    /// A slot that holds `cells`, with no map when `cells` is empty.
    #[must_use]
    pub fn from_cells(cells: Vec<(u32, AttachmentCell)>) -> Self {
        if cells.is_empty() {
            return Self::default();
        }
        let mut map = AttachmentMap::default();
        for (index, cell) in cells {
            map.insert(index, cell);
        }
        Self {
            map: Mutex::new(Some(Box::new(map))),
            sync: Mutex::new(()),
        }
    }

    /// A slot that shares the cells of this one and has the same kept entries: a proto chunk
    /// that becomes a full chunk, or the reverse, keeps its attachments.
    #[must_use]
    pub fn share(&self) -> Self {
        let map = self.lock().as_ref().filter(|map| !map.is_bare()).cloned();
        Self {
            map: Mutex::new(map),
            sync: Mutex::new(()),
        }
    }

    /// Keeps the saved value of a holder that no type reads.
    pub fn keep_saved(&self, saved: &NbtTag) {
        self.lock()
            .get_or_insert_with(Box::default)
            .unread
            .keep_saved(saved);
    }

    /// Keeps the saved replaced entries of the holder. An entry that is there stays.
    pub fn keep_replaced(&self, saved: &NbtTag) {
        self.lock()
            .get_or_insert_with(Box::default)
            .replaced
            .keep_saved_first(saved);
    }

    /// Gives `to`, the holder that replaces this one, what this one keeps.
    pub fn copy_kept(&self, to: &Self) {
        let Some((unread, mut replaced)) = self
            .lock()
            .as_ref()
            .filter(|map| !map.unread.is_empty() || !map.replaced.is_empty())
            .map(|map| (map.unread.clone(), map.replaced.clone()))
        else {
            return;
        };
        let mut guard = to.lock();
        let map = guard.get_or_insert_with(Box::default);
        map.unread = unread;
        if let Some(saved) = map.replaced.saved(None) {
            replaced.keep_saved_first(&saved);
        }
        map.replaced = replaced;
    }

    /// The value to save under [`ATTACHMENTS_NBT_KEY`] for the holder, whose types write `typed`.
    /// `None` for no key.
    #[must_use]
    pub fn saved(&self, typed: Option<NbtCompound>) -> Option<NbtTag> {
        match self.lock().as_ref() {
            Some(map) => map.unread.saved(typed),
            None => typed.map(NbtTag::Compound),
        }
    }

    /// The value to save under [`REPLACED_NBT_KEY`], `None` for no key.
    #[must_use]
    pub fn saved_replaced(&self) -> Option<NbtTag> {
        self.lock().as_ref()?.replaced.saved(None)
    }

    /// Adds what the holder keeps to the attachments that the types wrote into `nbt`.
    pub fn save_kept(&self, nbt: &mut NbtCompound) {
        if let Some(replaced) = self.saved_replaced() {
            nbt.put(REPLACED_NBT_KEY, replaced);
        }
        let unread = self
            .lock()
            .as_ref()
            .filter(|map| !map.unread.is_empty())
            .map(|map| map.unread.clone());
        let Some(unread) = unread else {
            return;
        };
        let typed = match nbt.child_tags.remove(ATTACHMENTS_NBT_KEY) {
            Some(NbtTag::Compound(typed)) => Some(typed),
            _ => None,
        };
        if let Some(saved) = unread.saved(typed) {
            nbt.put(ATTACHMENTS_NBT_KEY, saved);
        }
    }

    /// The lock that orders the sync payloads of the holder. A caller encodes and sends a
    /// payload while it holds the guard, and holds no lock of a value while it sends.
    pub fn sync_lock(&self) -> MutexGuard<'_, ()> {
        self.sync.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Takes the map out of the slot.
    pub fn take(&self) -> Option<Box<AttachmentMap>> {
        self.lock().take()
    }

    /// Replaces the map of the slot.
    pub fn replace(&self, map: Option<Box<AttachmentMap>>) {
        *self.lock() = map;
    }
}

/// The attachment codec of chunks, implemented by `ironpumpkin-mods`.
pub trait ChunkAttachmentCodec: Send + Sync {
    /// The serialized attachments of `chunk`, `None` when no attachment is saved.
    ///
    /// `NeoForge`: `ChunkAccess#writeAttachmentsToNBT`.
    fn write(&self, chunk: &ChunkData) -> Option<NbtCompound>;

    /// Reads the attachments that `nbt` holds into `chunk`.
    ///
    /// `NeoForge`: `ChunkAccess#readAttachmentsFromNBT`.
    fn read(&self, chunk: &ChunkData, nbt: &NbtCompound);
}

/// The codec of chunk attachments, set once by `ironpumpkin-mods`.
///
/// It is set at the freeze of the attachment types, when a mod registered one. Without it,
/// a chunk keeps its saved attachments as they are and saves them again.
pub static CHUNK_ATTACHMENT_CODEC: OnceLock<&'static dyn ChunkAttachmentCodec> = OnceLock::new();

/// Logs once that the Pump chunk format drops the attachments of a chunk.
pub(crate) fn warn_pump_drop(pos: (i32, i32)) {
    static WARNED: std::sync::Once = std::sync::Once::new();
    WARNED.call_once(|| {
        tracing::warn!(
            "The Pump chunk format does not save NeoForge attachments: the attachments of chunk \
             {pos:?} and of later chunks are dropped. Use the Anvil or the Linear format."
        );
    });
}

/// Whether the NBT bytes of a chunk hold the attachment key, for the converter, which runs
/// without the attachment codec.
pub(crate) fn bytes_hold_attachments(nbt: &[u8]) -> bool {
    [ATTACHMENTS_NBT_KEY, REPLACED_NBT_KEY].iter().any(|key| {
        nbt.windows(key.len())
            .any(|window| window == key.as_bytes())
    })
}

/// Writes the attachments of `chunk` into its NBT root.
pub(crate) fn write_chunk(chunk: &ChunkData, root: &mut NbtCompound) {
    if let Some(typed) = CHUNK_ATTACHMENT_CODEC
        .get()
        .and_then(|codec| codec.write(chunk))
    {
        root.put_compound(ATTACHMENTS_NBT_KEY, typed);
    }
    chunk.attachments.save_kept(root);
}

/// Reads the attachments of `chunk` from its NBT root.
pub(crate) fn read_chunk(chunk: &ChunkData, root: &NbtCompound) {
    // Before the entries: an entry that does not read now does not take the place of an old one.
    if let Some(replaced) = root.get(REPLACED_NBT_KEY) {
        chunk.attachments.keep_replaced(replaced);
    }
    let Some(saved) = root.get(ATTACHMENTS_NBT_KEY) else {
        return;
    };
    match (CHUNK_ATTACHMENT_CODEC.get(), saved) {
        (Some(codec), NbtTag::Compound(entries)) if !entries.is_empty() => {
            codec.read(chunk, entries);
        }
        (codec, _) => {
            chunk.attachments.keep_saved(saved);
            report_kept(
                saved,
                codec.is_some(),
                format_args!("chunk {}, {}", chunk.x, chunk.z),
            );
        }
    }
}

/// Logs a saved value of a holder that stays as it is, because it is not a compound or because
/// no type exists. Without types every holder is such a case, so that is logged once.
pub fn report_kept(saved: &NbtTag, has_types: bool, place: impl Display) {
    static WARNED: Once = Once::new();
    if matches!(saved, NbtTag::Compound(entries) if entries.is_empty()) {
        return;
    }
    if has_types {
        tracing::error!(
            "The saved NeoForge attachments of {place} are not a compound: they stay in the \
             save, unused"
        );
    } else {
        WARNED.call_once(|| {
            tracing::warn!(
                "No mod registers an attachment type: the saved NeoForge attachments, first \
                 those of {place}, stay in the save, unused. This is logged once."
            );
        });
    }
}

#[cfg(test)]
mod tests {
    use super::{AttachmentMap, Attachments};

    #[test]
    fn empty_slot_holds_no_map() {
        let slot = Attachments::default();
        assert!(slot.lock().is_none());
        assert!(!slot.has_attachments());
        assert!(slot.cells().is_empty());
    }

    #[test]
    fn map_keeps_one_cell_per_index() {
        let mut map = AttachmentMap::default();
        assert!(map.insert_new(3, Box::new(1i32)).is_ok());
        let (cell, value) = map.insert_new(3, Box::new(2i32)).unwrap_err();
        assert_eq!(value.downcast_ref::<i32>(), Some(&2));
        assert_eq!(cell.lock().unwrap().downcast_ref::<i32>(), Some(&1));
        assert!(map.contains(3));
        assert!(!map.contains(4));
        let removed = map.remove(3).unwrap();
        assert_eq!(removed.lock().unwrap().downcast_ref::<i32>(), Some(&1));
        assert!(map.is_empty());
        assert!(map.remove(3).is_none());
    }
}
