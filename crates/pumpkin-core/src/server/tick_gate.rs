//! The place between two ticks.
//!
//! Vanilla runs commands on the server thread between two ticks, so nothing else moves a block, an
//! item or an entity while a command reads and writes them. Here commands come from tasks of the
//! runtime: each one waits for the end of the current tick and holds the next tick back. No chunk
//! unloads during a tick or a command, see `Level::hold_unloads`.

use std::cell::Cell;

use super::Server;

thread_local! {
    /// Whether this thread runs inside a tick or between two ticks, with the gate held.
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}

/// Marks the thread for the time of a call.
struct InsideMark(bool);

impl InsideMark {
    fn set() -> Self {
        Self(INSIDE.replace(true))
    }
}

impl Drop for InsideMark {
    fn drop(&mut self) {
        INSIDE.set(self.0);
    }
}

/// Whether this thread holds the gate of a server.
pub fn is_inside_gate() -> bool {
    INSIDE.get()
}

impl Server {
    /// Whether the current thread already belongs to a tick or to a call between two ticks: a
    /// command block, a function, an event handler. Such a caller must not wait for the gate.
    #[must_use]
    pub fn is_inside_tick(&self) -> bool {
        INSIDE.get() || self.simulation_pool.current_thread_index().is_some()
    }

    /// Runs `task` while no tick runs. The gate is fair: a waiting task comes before the next
    /// tick, also when the server is behind.
    pub async fn run_between_ticks<R>(&self, task: impl FnOnce() -> R) -> R {
        if self.is_inside_tick() {
            return task();
        }
        let _gate = self.tick_gate.lock().await;
        self.run_with_gate(task)
    }

    /// [`Self::run_between_ticks`] for a thread that may block. `inside` is
    /// [`Self::is_inside_tick`] of the thread that waits for this one: a handler inside a tick
    /// that hands its work to another thread still holds the gate.
    pub fn run_between_ticks_blocking<R>(&self, inside: bool, task: impl FnOnce() -> R) -> R {
        if inside || self.is_inside_tick() {
            let _mark = InsideMark::set();
            return task();
        }
        let _gate = futures::executor::block_on(self.tick_gate.lock());
        self.run_with_gate(task)
    }

    fn run_with_gate<R>(&self, task: impl FnOnce() -> R) -> R {
        let worlds = self.worlds.load_full();
        let _holds: Vec<_> = worlds
            .iter()
            .map(|world| world.level.hold_unloads())
            .collect();
        let _mark = InsideMark::set();
        task()
    }
}
