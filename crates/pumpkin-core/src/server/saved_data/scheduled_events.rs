//! `scheduled_events.dat`, vanilla `TimerQueue` with `FunctionCallback` and
//! `FunctionTagCallback`.

use std::collections::BTreeSet;

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::identifier::Identifier;
use tracing::warn;

use super::codec::{list_of, number};
use super::overlay::Entries;
use crate::server::inactive::Inactive;
use crate::server::scheduler::{ScheduledFunctionEvent, ScheduledFunctionQueue};

const EVENTS: &str = "events";

/// What `scheduled_events.dat` holds beside the live [`ScheduledFunctionQueue`].
#[derive(Default)]
pub(super) struct EventsFile {
    file: NbtCompound,
    /// By the trigger time and the id, which make a timer one.
    entries: Entries<(u64, String)>,
}

/// The trigger time of an entry. Vanilla compares signed values: a negative one is in the past.
fn trigger_time(entry: &NbtCompound) -> Option<u64> {
    number(entry.get("trigger_time")?).map(|time| u64::try_from(time).unwrap_or(0))
}

fn parse(entry: &NbtCompound) -> Option<(u64, String, String, bool)> {
    let time = trigger_time(entry)?;
    let id = entry.get_string("id")?.to_string();
    let callback = entry.get_compound("callback")?;
    let function = Identifier::parse(callback.get_string("id")?).ok()?;
    let kind = callback.get_string("type")?;
    let is_tag = match kind.strip_prefix("minecraft:").unwrap_or(kind) {
        "function" => false,
        "function_tag" => true,
        _ => return None,
    };
    let function = if is_tag {
        format!("#{function}")
    } else {
        function.to_string()
    };
    Some((time, id, function, is_tag))
}

fn tag(event: &ScheduledFunctionEvent) -> NbtCompound {
    let mut callback = NbtCompound::new();
    callback.put_string(
        "id",
        event.function_name.trim_start_matches('#').to_string(),
    );
    let kind = if event.is_tag {
        "minecraft:function_tag"
    } else {
        "minecraft:function"
    };
    callback.put_string("type", kind.to_string());
    let mut entry = NbtCompound::new();
    entry.put_long("trigger_time", event.trigger_tick as i64);
    entry.put_string("id", event.id.clone());
    entry.put_compound("callback", callback);
    entry
}

impl EventsFile {
    /// Schedules the timers of the file, in its order.
    pub(super) fn load(file: NbtCompound, queue: &ScheduledFunctionQueue) -> Self {
        let mut entries = Entries::default();
        let mut inactive = Inactive::default();
        for saved in list_of(file.get(EVENTS)).unwrap_or_default() {
            let entry = saved.extract_compound();
            let parsed = entry.and_then(parse);
            let key = entry.and_then(|entry| {
                Some((trigger_time(entry)?, entry.get_string("id")?.to_string()))
            });
            match (entry, parsed) {
                (Some(entry), Some((time, id, function, is_tag)))
                    if queue.schedule(id.clone(), time, function.clone(), is_tag, false) =>
                {
                    let event = ScheduledFunctionEvent {
                        id: id.clone(),
                        trigger_tick: time,
                        function_name: function,
                        is_tag,
                    };
                    entries.keep_read((time, id), entry.clone(), tag(&event));
                }
                _ => {
                    warn!("scheduled_events.dat: a timer {key:?} stays unused");
                    if let Some((_, id)) = &key {
                        inactive.keep(id.clone(), saved.clone());
                    }
                    entries.keep_unread(key, saved.clone());
                }
            }
        }
        queue.set_inactive(inactive);
        Self { file, entries }
    }

    /// The `data` compound for `events`, which are in the order in which they fire, after the
    /// ids of `removed` went away.
    pub(super) fn content(
        &mut self,
        events: &[ScheduledFunctionEvent],
        removed: &BTreeSet<String>,
    ) -> NbtCompound {
        self.entries.forget(|(_, id)| removed.contains(id));
        let list = self.entries.merge_ordered(
            events
                .iter()
                .map(|event| ((event.trigger_tick, event.id.clone()), tag(event))),
        );
        let mut data = self.file.clone();
        // Vanilla requires the key, also without a timer.
        data.put_list(EVENTS, list);
        data
    }
}
