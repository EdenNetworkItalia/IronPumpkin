//! Runs edits one at a time without a lock around them.
//!
//! An edit updates blocks, and a block update fires events. A handler can start another edit, so
//! no lock may be held while an edit runs. The thread that finds the queue idle runs the queued
//! edits in order, its own first. An edit that arrives meanwhile returns at once.

use std::{
    collections::VecDeque,
    sync::{Mutex, MutexGuard, PoisonError},
};

type Edit = Box<dyn FnOnce() + Send>;

#[derive(Default)]
struct Queue {
    pending: VecDeque<Edit>,
    running: bool,
}

/// See the [module documentation](self).
#[derive(Default)]
pub struct SerialEdits(Mutex<Queue>);

impl SerialEdits {
    fn queue(&self) -> MutexGuard<'_, Queue> {
        self.0.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Runs `edit` now, or after the edit that runs.
    pub fn run(&self, edit: impl FnOnce() + Send + 'static) {
        let mut queue = self.queue();
        queue.pending.push_back(Box::new(edit));
        if std::mem::replace(&mut queue.running, true) {
            return;
        }
        drop(queue);
        let _reset = ResetOnPanic(self);
        while let Some(edit) = self.next() {
            edit();
        }
    }

    /// The next edit, or `None` after it marked the queue idle.
    fn next(&self) -> Option<Edit> {
        let mut queue = self.queue();
        let edit = queue.pending.pop_front();
        queue.running = edit.is_some();
        edit
    }
}

/// Marks the queue idle when an edit panics, so that later edits still run.
struct ResetOnPanic<'a>(&'a SerialEdits);

impl Drop for ResetOnPanic<'_> {
    fn drop(&mut self) {
        if std::thread::panicking() {
            self.0.queue().running = false;
        }
    }
}
