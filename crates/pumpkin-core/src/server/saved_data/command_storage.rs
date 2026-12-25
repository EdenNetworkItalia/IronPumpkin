//! `data/<namespace>/command_storage.dat`, vanilla `CommandStorage.Container`.

use std::collections::{BTreeMap, HashMap};

use pumpkin_command::argument_types::nbt_path::is_too_deep;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::identifier::Identifier;
use tracing::{error, warn};

use super::overlay::MapEntries;

const CONTENTS: &str = "contents";
/// The compounds around a value in its file: the root, `data` and `contents`.
pub(crate) const FILE_DEPTH: usize = 3;

/// What one namespace file holds beside the live command storage.
#[derive(Default)]
struct Namespace {
    file: NbtCompound,
    entries: MapEntries,
    /// The contents of the last write.
    saved: NbtCompound,
}

/// What the `command_storage.dat` files hold, by namespace.
#[derive(Default)]
pub(super) struct StorageFiles(BTreeMap<String, Namespace>);

impl StorageFiles {
    /// Puts the content of the file of `namespace` into `storage`, whose keys are full ids.
    pub(super) fn load(
        &mut self,
        namespace: &str,
        file: NbtCompound,
        storage: &mut HashMap<String, NbtCompound>,
    ) {
        let mut entries = MapEntries::default();
        if let Some(contents) = file.get_compound(CONTENTS) {
            for (path, tag) in &contents.child_tags {
                let id = Identifier::new(namespace.to_string(), path.to_string());
                if let (Ok(id), NbtTag::Compound(value)) = (id, tag) {
                    storage.insert(id.to_string(), value.clone());
                } else {
                    warn!("{namespace}/command_storage.dat: {path} stays unused");
                    entries.keep_unread(Some(path.to_string()), tag.clone());
                }
            }
        }
        let saved = file.get_compound(CONTENTS).cloned().unwrap_or_default();
        let kept = Namespace {
            file,
            entries,
            saved,
        };
        self.0.insert(namespace.to_string(), kept);
    }

    /// The `data` compound of each namespace file for the content of `storage`.
    pub(super) fn content(
        &mut self,
        storage: HashMap<String, NbtCompound>,
    ) -> Vec<(String, NbtCompound)> {
        let mut now: BTreeMap<String, NbtCompound> = self
            .0
            .keys()
            .map(|namespace| (namespace.clone(), NbtCompound::new()))
            .collect();
        for (id, value) in storage {
            // Vanilla `Container.put`: an empty compound removes its key.
            if value.is_empty() {
                continue;
            }
            let Some((namespace, path)) = id.split_once(':') else {
                continue;
            };
            let contents = now.entry(namespace.to_string()).or_default();
            let value = NbtTag::Compound(value);
            if !is_too_deep(&value, FILE_DEPTH) {
                contents.put(path, value);
                continue;
            }
            // The file would not read again, and it holds the other storages of the namespace.
            error!("The storage {id} is too deep for its file: this value is not saved");
            let last = self.0.get(namespace);
            if let Some(last) = last.and_then(|namespace| namespace.saved.get(path)) {
                contents.put(path, last.clone());
            }
        }
        now.into_iter()
            .map(|(name, mut contents)| {
                let namespace = self.0.entry(name.clone()).or_default();
                namespace.entries.write_unused(&mut contents);
                namespace.saved.clone_from(&contents);
                let mut data = namespace.file.clone();
                data.put_compound(CONTENTS, contents);
                (name, data)
            })
            .collect()
    }
}
