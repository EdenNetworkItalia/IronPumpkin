//! `stopwatches.dat`, vanilla `Stopwatches`: the elapsed milliseconds by id.

use std::collections::HashMap;

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::identifier::Identifier;
use tracing::warn;

use super::codec::number;
use super::overlay::MapEntries;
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
        if let Some(saved) = file.get_compound(STOPWATCHES) {
            for (id, tag) in &saved.child_tags {
                if let Some(value) = number(tag).filter(|_| Identifier::parse(id).is_ok()) {
                    elapsed.insert(id.to_string(), value as u64);
                } else {
                    warn!("stopwatches.dat: the stopwatch {id} stays unused, it does not read");
                    entries.keep_unread(Some(id.to_string()), tag.clone());
                }
            }
        }
        let stopwatches = Stopwatches::unpack(&elapsed);
        (Self { file, entries }, stopwatches)
    }

    /// The `data` compound for the elapsed milliseconds of each stopwatch.
    pub(super) fn content(&mut self, elapsed: &HashMap<String, u64>) -> NbtCompound {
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
