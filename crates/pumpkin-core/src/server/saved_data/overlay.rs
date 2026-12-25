//! What a saved file holds and this server does not model: unknown keys, unknown entries and
//! the parts of a value that the server's types drop. The writer lays what the game changed
//! over the entry as the file had it.

use std::hash::Hash;

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use rustc_hash::{FxHashMap, FxHashSet};

/// `file` with the keys in which `now` differs from `read`, which is what this server writes for
/// the unchanged `file`.
pub(super) fn overlay(file: &NbtCompound, read: &NbtCompound, now: &NbtCompound) -> NbtCompound {
    let mut out = file.clone();
    for key in read.child_tags.keys().chain(now.child_tags.keys()) {
        let value = now.child_tags.get(key);
        if read.child_tags.get(key) != value {
            match value {
                Some(value) => out.put(key, value.clone()),
                None => {
                    out.child_tags.remove(key);
                }
            }
        }
    }
    out
}

struct Kept {
    place: usize,
    file: NbtCompound,
    /// What this server writes for the unchanged `file`.
    written: NbtCompound,
}

/// The entries of one saved collection, by their identity.
pub(super) struct Entries<K> {
    read: FxHashMap<K, Kept>,
    /// The entries that this server cannot use, in file order.
    unread: Vec<(Option<K>, NbtTag)>,
}

impl<K> Default for Entries<K> {
    fn default() -> Self {
        Self {
            read: FxHashMap::default(),
            unread: Vec::new(),
        }
    }
}

impl<K: Eq + Hash + Ord + Clone> Entries<K> {
    /// Remembers an entry that the game has now, as the file had it and as the server writes it.
    pub(super) fn keep_read(&mut self, key: K, file: NbtCompound, read: NbtCompound) {
        let place = self.read.len();
        self.read.insert(
            key,
            Kept {
                place,
                file,
                written: read,
            },
        );
    }

    /// Remembers an entry that the game cannot use. `key` is its identity, if it has one.
    pub(super) fn keep_unread(&mut self, key: Option<K>, tag: NbtTag) {
        self.unread.push((key, tag));
    }

    /// The list to save for a collection whose order the game keeps, as [`Self::merge`] does.
    pub(super) fn merge_ordered(
        &mut self,
        now: impl IntoIterator<Item = (K, NbtCompound)>,
    ) -> Vec<NbtTag> {
        let now: Vec<_> = now.into_iter().collect();
        let keys: FxHashSet<&K> = now.iter().map(|(key, _)| key).collect();
        // An entry that is gone gives nothing to a later one.
        self.read.retain(|key, _| keys.contains(key));
        self.unread
            .retain(|(key, _)| key.as_ref().is_none_or(|key| !keys.contains(key)));
        now.iter()
            .map(|(key, now)| NbtTag::Compound(self.value(key, now)))
            .chain(self.unread.iter().map(|(_, tag)| tag.clone()))
            .collect()
    }

    /// The identities of the unused entries.
    pub(super) fn unread_keys(&self) -> impl Iterator<Item = &K> {
        self.unread.iter().filter_map(|(key, _)| key.as_ref())
    }

    /// The list to save: the entries of the game in the order of the file, new ones after them,
    /// then the unused ones. An unused entry that the game replaced is gone for good.
    pub(super) fn merge(&mut self, mut now: Vec<(K, NbtCompound)>) -> Vec<NbtTag> {
        now.sort_by(|(a, _), (b, _)| {
            let place = |key| self.read.get(key).map_or(usize::MAX, |read| read.place);
            place(a).cmp(&place(b)).then_with(|| a.cmp(b))
        });
        self.merge_ordered(now)
    }

    fn value(&self, key: &K, now: &NbtCompound) -> NbtCompound {
        self.read.get(key).map_or_else(
            || now.clone(),
            |read| overlay(&read.file, &read.written, now),
        )
    }

    /// Drops the unused entries for which `gone` is true.
    pub(super) fn forget_unread(&mut self, gone: impl Fn(&K) -> bool) {
        self.unread
            .retain(|(key, _)| key.as_ref().is_none_or(|key| !gone(key)));
    }

    /// Drops all that the file holds of the entries for which `gone` is true.
    pub(super) fn forget(&mut self, gone: impl Fn(&K) -> bool) {
        self.read.retain(|key, _| !gone(key));
        self.forget_unread(gone);
    }
}

/// The entries of a collection that is saved as a compound, by their keys.
pub(super) type MapEntries = Entries<String>;

impl MapEntries {
    /// The compound to save. An unused entry whose key the game took is gone for good.
    pub(super) fn merge_map(
        &mut self,
        now: impl IntoIterator<Item = (String, NbtCompound)>,
    ) -> NbtCompound {
        let mut out = NbtCompound::new();
        for (key, now) in now {
            out.put(&key, NbtTag::Compound(self.value(&key, &now)));
        }
        self.write_unused(&mut out);
        out
    }

    /// Adds the unused entries to `out`, whose keys the game holds. An entry whose key the game
    /// took is gone for good.
    pub(super) fn write_unused(&mut self, out: &mut NbtCompound) {
        self.unread
            .retain(|(key, _)| key.as_ref().is_none_or(|key| !out.has(key)));
        for (key, tag) in &self.unread {
            if let Some(key) = key {
                out.put(key, tag.clone());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(pairs: &[(&str, i32)]) -> NbtCompound {
        let mut entry = NbtCompound::new();
        for (key, value) in pairs {
            entry.put_int(key, *value);
        }
        entry
    }

    #[test]
    fn a_change_of_the_game_lies_over_the_file() {
        // `defaulted` is in the file with its default, `modded` is unknown.
        let file = entry(&[("value", 1), ("defaulted", 0), ("modded", 7)]);
        let read = entry(&[("value", 1)]);
        assert_eq!(overlay(&file, &read, &read), file);
        assert_eq!(
            overlay(&file, &read, &entry(&[("value", 2), ("added", 3)])),
            entry(&[("value", 2), ("defaulted", 0), ("modded", 7), ("added", 3)])
        );
        assert_eq!(
            overlay(&file, &read, &entry(&[])),
            entry(&[("defaulted", 0), ("modded", 7)])
        );
    }

    #[test]
    fn entries_keep_their_order_and_an_unused_one_goes_only_when_replaced() {
        let mut entries = Entries::default();
        entries.keep_read("b", entry(&[("b", 1)]), entry(&[("b", 1)]));
        entries.keep_unread(Some("x"), NbtTag::Int(5));
        entries.keep_unread(None, NbtTag::Int(6));

        let now = vec![("a", entry(&[("a", 1)])), ("b", entry(&[("b", 1)]))];
        assert_eq!(
            entries.merge(now),
            [
                NbtTag::Compound(entry(&[("b", 1)])),
                NbtTag::Compound(entry(&[("a", 1)])),
                NbtTag::Int(5),
                NbtTag::Int(6),
            ]
        );
        let now = vec![("x", entry(&[("x", 1)]))];
        assert_eq!(
            entries.merge(now),
            [NbtTag::Compound(entry(&[("x", 1)])), NbtTag::Int(6)]
        );
        assert_eq!(entries.merge(Vec::new()), [NbtTag::Int(6)]);
    }
}
