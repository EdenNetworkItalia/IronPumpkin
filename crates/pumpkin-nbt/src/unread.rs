//! Saved data that this server cannot use, kept for the next save.

use crate::compound::NbtCompound;
use crate::tag::NbtTag;

/// The raw entries of a saved collection that its reader could not use, for example because their
/// mod is absent.
///
/// A typed collection holds one beside its typed values. The reader puts in each entry that it
/// leaves out, and the writer adds them to the output unchanged, so an entry works again when its
/// mod returns. `Unread<NbtCompound>` is for a collection saved as a compound and
/// `Unread<Vec<NbtTag>>` for one saved as a list. An empty store is one null pointer.
///
/// The content is inactive: a mod or a plugin never gets it as a value, and a client never gets it.
/// A plugin can carry it inside the saved form of its owner, such as the NBT of an item stack that
/// it stores and reads back.
///
/// ```
/// use pumpkin_nbt::{NbtCompound, unread::Unread};
///
/// let mut saved = NbtCompound::new();
/// saved.put_int("minecraft:jump", 3);
/// saved.put_int("gone:mana", 7);
///
/// // Read: `gone:mana` has no type in this server.
/// let mut jumps = 0;
/// let mut unread = Unread::<NbtCompound>::default();
/// for (name, tag) in &saved.child_tags {
///     match (&**name, tag.extract_int()) {
///         ("minecraft:jump", Some(value)) => jumps = value,
///         _ => unread.keep(name, tag.clone()),
///     }
/// }
///
/// // Write: the typed values first, then the raw entries.
/// let mut out = NbtCompound::new();
/// out.put_int("minecraft:jump", jumps + 1);
/// unread.write_into(&mut out);
/// assert_eq!(out.get_int("minecraft:jump"), Some(4));
/// assert_eq!(out.get_int("gone:mana"), Some(7));
/// ```
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Unread<T>(Option<Box<T>>);

const _: () = assert!(size_of::<Unread<NbtCompound>>() == size_of::<usize>());

impl<T> Default for Unread<T> {
    fn default() -> Self {
        Self::new()
    }
}

impl<T> Unread<T> {
    /// An empty store.
    #[must_use]
    pub const fn new() -> Self {
        Self(None)
    }

    /// Whether the store holds no entry.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.0.is_none()
    }
}

impl Unread<NbtCompound> {
    /// Keeps the entry `name` as it was saved.
    pub fn keep(&mut self, name: &str, tag: NbtTag) {
        self.0.get_or_insert_default().put(name, tag);
    }

    /// The entry `name`.
    #[must_use]
    pub fn get(&self, name: &str) -> Option<&NbtTag> {
        self.0.as_ref()?.get(name)
    }

    /// Drops the entry `name` and returns it. Call it when the game removes or replaces the value
    /// that the entry belongs to, or the next save brings the old one back.
    pub fn remove(&mut self, name: &str) -> Option<NbtTag> {
        let entries = self.0.as_mut()?;
        let tag = entries.child_tags.remove(name);
        if entries.is_empty() {
            self.0 = None;
        }
        tag
    }

    /// Adds the entries to `out`. A key that `out` already has keeps its value, so call it after
    /// the typed values are written.
    pub fn write_into(&self, out: &mut NbtCompound) {
        for (name, tag) in self.0.iter().flat_map(|entries| &entries.child_tags) {
            if !out.has(name) {
                out.put(name, tag.clone());
            }
        }
    }
}

impl Unread<Vec<NbtTag>> {
    /// Keeps the list entry `tag` as it was saved.
    pub fn keep(&mut self, tag: NbtTag) {
        self.0.get_or_insert_default().push(tag);
    }

    /// Appends the entries to `out` in the order in which they were kept.
    pub fn write_into(&self, out: &mut Vec<NbtTag>) {
        out.extend(self.0.iter().flat_map(|entries| entries.iter().cloned()));
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::io::Cursor;

    fn saved_effect() -> NbtTag {
        let mut effect = NbtCompound::new();
        effect.put_string("id", "gone:shock".to_string());
        effect.put_list("steps", vec![NbtTag::Int(1), NbtTag::String("two".into())]);
        NbtTag::Compound(effect)
    }

    #[test]
    fn unread_yields_to_a_typed_key() {
        let mut unread = Unread::<NbtCompound>::default();
        unread.keep("gone:mana", saved_effect());
        unread.keep("back:mana", NbtTag::Int(7));

        let mut out = NbtCompound::new();
        out.put_int("back:mana", 9);
        unread.write_into(&mut out);

        assert_eq!(out.get_int("back:mana"), Some(9));
        assert_eq!(out.get("gone:mana"), Some(&saved_effect()));
        assert_eq!(out.child_tags.len(), 2);
    }

    #[test]
    fn a_removed_entry_does_not_return() {
        let mut unread = Unread::<NbtCompound>::default();
        unread.keep("gone:mana", NbtTag::Int(7));
        assert_eq!(unread.remove("gone:other"), None);
        assert!(!unread.is_empty());
        assert_eq!(unread.remove("gone:mana"), Some(NbtTag::Int(7)));
        assert!(unread.is_empty());

        let mut out = NbtCompound::new();
        unread.write_into(&mut out);
        assert!(out.is_empty());
    }

    /// A list can get entries of another tag type than its typed values, which the file format
    /// stores in wrapper compounds.
    #[test]
    fn unread_list_entries_survive_a_file_round_trip() {
        let mut unread = Unread::<Vec<NbtTag>>::default();
        unread.keep(saved_effect());
        unread.keep(NbtTag::String("broken".into()));

        let mut typed = NbtCompound::new();
        typed.put_string("id", "minecraft:speed".to_string());
        let mut list = vec![NbtTag::Compound(typed.clone())];
        unread.write_into(&mut list);
        let mut root = NbtCompound::new();
        root.put_list("active_effects", list);

        let mut bytes = Vec::new();
        let mut writer = crate::serializer::NbtWriteHelperJava::new(&mut bytes);
        root.serialize_content(&mut writer).unwrap();
        let mut reader = crate::deserializer::NbtReadHelperJava::new(Cursor::new(bytes));
        let read = NbtCompound::deserialize_content(&mut reader).unwrap();
        assert_eq!(
            read.get_list("active_effects").unwrap(),
            [
                NbtTag::Compound(typed),
                saved_effect(),
                NbtTag::String("broken".into())
            ]
        );
    }
}
