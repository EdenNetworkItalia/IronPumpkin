//! `stopwatches.dat`, vanilla `Stopwatches`: the elapsed milliseconds by id.

use std::collections::{BTreeSet, HashMap};

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::identifier::Identifier;
use tracing::warn;

use super::codec::number;
use super::overlay::MapEntries;
use crate::server::inactive::full_id;
use crate::world::stopwatches::Stopwatches;

const STOPWATCHES: &str = "stopwatches";

/// What `stopwatches.dat` holds beside the live [`Stopwatches`].
#[derive(Default)]
pub(super) struct StopwatchesFile {
    file: NbtCompound,
    entries: MapEntries,
}

impl StopwatchesFile {
    pub(super) fn load(file: NbtCompound) -> (Self, Stopwatches) {
        let mut elapsed = HashMap::new();
        let mut entries = MapEntries::default();
        let mut unused = Vec::new();
        if let Some(saved) = file.get_compound(STOPWATCHES) {
            for (id, tag) in &saved.child_tags {
                let full = full_id(id);
                let value = number(tag)
                    .filter(|_| Identifier::parse(id).is_ok() && !elapsed.contains_key(&full));
                if let Some(value) = value {
                    elapsed.insert(full, value as u64);
                } else {
                    warn!("stopwatches.dat: the stopwatch {id} stays unused, it does not read");
                    unused.push((id.to_string(), tag.clone()));
                    entries.keep_unread(Some(id.to_string()), tag.clone());
                }
            }
        }
        let mut stopwatches = Stopwatches::unpack(&elapsed);
        for (id, tag) in unused {
            stopwatches.inactive.keep(full_id(&id), tag);
        }
        (Self { file, entries }, stopwatches)
    }

    /// The `data` compound for the elapsed milliseconds of each stopwatch, after the inactive ids
    /// of `released` went away.
    pub(super) fn content(
        &mut self,
        elapsed: &HashMap<String, u64>,
        released: &BTreeSet<String>,
    ) -> NbtCompound {
        self.entries.forget(|id| released.contains(&full_id(id)));
        let mut saved = NbtCompound::new();
        for (id, value) in elapsed {
            saved.put_long(id, *value as i64);
        }
        self.entries.write_unused(&mut saved);
        let mut data = self.file.clone();
        data.put_compound(STOPWATCHES, saved);
        data
    }
}
