//! `data/<namespace>/command_storage.dat`, vanilla `CommandStorage.Container`.

use std::collections::{BTreeMap, HashMap};

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::identifier::Identifier;
use tracing::warn;

use super::overlay::MapEntries;

const CONTENTS: &str = "contents";

/// What one namespace file holds beside the live command storage.
#[derive(Default)]
struct Namespace {
    file: NbtCompound,
    entries: MapEntries,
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
        self.0
            .insert(namespace.to_string(), Namespace { file, entries });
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
            if let Some((namespace, path)) = id.split_once(':') {
                now.entry(namespace.to_string())
                    .or_default()
                    .put_compound(path, value);
            }
        }
        now.into_iter()
            .map(|(name, mut contents)| {
                let namespace = self.0.entry(name.clone()).or_default();
                namespace.entries.write_unused(&mut contents);
                let mut data = namespace.file.clone();
                data.put_compound(CONTENTS, contents);
                (name, data)
            })
            .collect()
    }
}
