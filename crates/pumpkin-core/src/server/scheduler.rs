use crate::server::Server;
use crate::server::inactive::Inactive;
use pumpkin_data::dimension::Dimension;
use std::collections::{BTreeMap, BTreeSet};
use std::sync::Arc;
use std::sync::{Mutex, MutexGuard};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ScheduledFunctionEvent {
    pub id: String,
    /// The game time at which the function runs.
    pub trigger_tick: u64,
    pub function_name: String,
    pub is_tag: bool,
}

/// Vanilla `TimerQueue`: the events by their trigger time, then by the order of their scheduling.
#[derive(Default)]
struct Queue {
    events: BTreeMap<(u64, u64), ScheduledFunctionEvent>,
    scheduled: u64,
    /// The game time whose timers run now.
    running: Option<u64>,
    /// The ids that the game removed since the last save.
    removed: BTreeSet<String>,
    /// The timers of the file that the server cannot run.
    inactive: Inactive,
}

impl Queue {
    fn remove(&mut self, id: &str) -> usize {
        let before = self.events.len();
        self.events.retain(|_, event| event.id != id);
        let count = before - self.events.len();
        if count > 0 {
            self.removed.insert(id.to_string());
        }
        count
    }
}

#[derive(Default)]
pub struct ScheduledFunctionQueue {
    queue: Mutex<Queue>,
}

impl ScheduledFunctionQueue {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            queue: Mutex::new(Queue {
                events: BTreeMap::new(),
                scheduled: 0,
                running: None,
                removed: BTreeSet::new(),
                inactive: Inactive::new(),
            }),
        }
    }

    fn lock(&self) -> MutexGuard<'_, Queue> {
        self.queue
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// `replace` drops the events of the id. An event with the id and the time of another one is
    /// that event: it is not added.
    pub fn schedule(
        &self,
        id: String,
        trigger_tick: u64,
        function_name: String,
        is_tag: bool,
        replace: bool,
    ) -> bool {
        let mut queue = self.lock();
        if queue.inactive.holds(&id) {
            return false;
        }
        if replace {
            queue.remove(&id);
        }
        if queue
            .events
            .range((trigger_tick, 0)..=(trigger_tick, u64::MAX))
            .any(|(_, event)| event.id == id)
        {
            return false;
        }
        let order = (trigger_tick, queue.scheduled);
        queue.scheduled += 1;
        queue.events.insert(
            order,
            ScheduledFunctionEvent {
                id,
                trigger_tick,
                function_name,
                is_tag,
            },
        );
        true
    }

    pub fn remove(&self, id: &str) -> usize {
        self.lock().remove(id)
    }

    #[must_use]
    pub fn holds_inactive(&self, id: &str) -> bool {
        self.lock().inactive.holds(id)
    }

    pub(crate) fn set_inactive(&self, inactive: Inactive) {
        self.lock().inactive = inactive;
    }

    /// For `/schedule clear`: drops the inactive timers of this id. Returns how many.
    pub(crate) fn release(&self, id: &str) -> usize {
        let mut queue = self.lock();
        let released = queue.inactive.release("timer", id);
        if released > 0 {
            queue.removed.insert(id.to_string());
        }
        released
    }

    /// The events that a save writes, and the ids removed since the last one.
    pub(crate) fn save_copy(&self) -> (Vec<ScheduledFunctionEvent>, BTreeSet<String>) {
        let mut queue = self.lock();
        let events = queue.events.values().cloned().collect();
        (events, std::mem::take(&mut queue.removed))
    }

    /// The events in the order in which they run.
    #[must_use]
    pub fn events(&self) -> Vec<ScheduledFunctionEvent> {
        self.lock().events.values().cloned().collect()
    }

    #[must_use]
    pub fn get_event_ids(&self) -> Vec<String> {
        let mut ids: Vec<String> = self.lock().events.values().map(|e| e.id.clone()).collect();
        ids.sort();
        ids.dedup();
        ids
    }

    /// Vanilla `TimerQueue.tick`: one timer at a time, so a function can clear another timer of
    /// its tick.
    pub fn tick(&self, server: &Arc<Server>, game_time: u64) {
        self.lock().running = Some(game_time);
        loop {
            let event = {
                let mut queue = self.lock();
                match queue.events.first_entry() {
                    Some(event) if event.key().0 <= game_time => event.remove(),
                    _ => break,
                }
            };
            let _ = crate::data::datapack::DatapackManager::execute_function_from_console(
                server,
                &event.function_name,
            );
        }
        self.lock().running = None;
    }

    /// The game time from which a new timer counts. A function that a timer runs counts from the
    /// tick of that timer, which the worlds have not reached yet, so its timer never runs at once.
    #[must_use]
    pub fn now(&self, game_time: u64) -> u64 {
        self.lock().running.unwrap_or(game_time)
    }
}

impl Server {
    /// Vanilla `Level.getGameTime`: the age of the overworld.
    #[must_use]
    pub fn game_time(&self) -> u64 {
        self.get_world_from_dimension(&Dimension::OVERWORLD)
            .get_world_age()
            .max(0) as u64
    }
}
