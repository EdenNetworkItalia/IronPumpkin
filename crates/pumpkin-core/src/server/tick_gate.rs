//! The place between two ticks.
//!
//! Vanilla runs commands on the server thread between two ticks, so nothing else moves a block, an
//! item or an entity while a command reads and writes them. Here commands come from tasks of the
//! runtime. A tick, a command and the unload of a chunk hold the gate one after another, in the
//! order in which they came.
//!
//! The holder can wait for a plugin: for an event handler, a command or a payload handler. That
//! plugin can be busy with a call that waits for the gate, while it holds the admission of its Wasm
//! store or a lock of its own. Then neither ends. So the gate knows when its holder waits for a
//! plugin:
//!
//! - Each thread of the holder marks the time of such a wait, see [`PluginWait`].
//! - A call that comes from a plugin joins the holder during that time and runs at once, also when
//!   it waited for the gate before. See [`Server::run_between_ticks`].
//! - The other threads of a tick go on meanwhile, so a joined call can run beside a parallel phase
//!   of the tick. That is accepted: a server that stops for good is worse, and the claims of
//!   blocks, slots and entities give each item to one side only.
//! - The snapshots at the end of the tick and the next holder wait for the joined calls.
//! - A call of the server itself, such as the chat or the console, holds nothing that a plugin
//!   needs. It always waits for the gate. See [`Server::run_alone`].
//!
//! No chunk unloads during a tick or a command, see `Level::hold_unloads`. So nothing inside a tick
//! may wait for an unload: see `World::queue_unload`.

use std::cell::RefCell;
use std::pin::pin;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, Weak};

use pumpkin_world::level::UnloadHold;
use tokio::sync::{Notify, OwnedMutexGuard};

use super::Server;

thread_local! {
    /// The gate whose holder this thread belongs to.
    static INSIDE: RefCell<Option<Arc<TickGate>>> = const { RefCell::new(None) };
}

/// See the [module documentation](self).
#[derive(Default)]
pub struct TickGate {
    lock: Arc<tokio::sync::Mutex<()>>,
    state: Mutex<State>,
    /// Wakes the calls that wait for the gate and may join now.
    joins: Notify,
    /// Wakes the holder when a joined call ends.
    ends: Notify,
}

#[derive(Default)]
struct State {
    hold: Weak<Hold>,
    /// How many threads of the holder wait for a plugin.
    plugin_waits: usize,
    joined: usize,
}

/// The gate opens when the call that took it and the calls that joined it have dropped this.
struct Hold {
    _lock: OwnedMutexGuard<()>,
}

/// The part of a call in the hold of the gate.
struct Entry {
    gate: Arc<TickGate>,
    joined: bool,
    _hold: Arc<Hold>,
}

impl Drop for Entry {
    fn drop(&mut self) {
        if self.joined {
            self.gate.state().joined -= 1;
            self.gate.ends.notify_waiters();
        }
    }
}

/// Marks the thread for the time of a call.
struct InsideMark(Option<Arc<TickGate>>);

impl InsideMark {
    fn set(gate: &Arc<TickGate>) -> Self {
        Self(INSIDE.replace(Some(gate.clone())))
    }
}

impl Drop for InsideMark {
    fn drop(&mut self) {
        INSIDE.set(self.0.take());
    }
}

/// The time in which a thread waits for a plugin. It does nothing on a thread that does not belong
/// to the holder of a gate.
///
/// Start it before code that runs a plugin or waits for one. A call that this plugin makes on
/// another thread, as a Wasm guest does, then does not wait for the end of the tick.
#[must_use = "the wait ends when this drops"]
pub struct PluginWait(Option<Arc<TickGate>>);

impl PluginWait {
    pub fn start() -> Self {
        let gate = INSIDE.with_borrow(Clone::clone);
        if let Some(gate) = &gate {
            let first = {
                let mut state = gate.state();
                state.plugin_waits += 1;
                state.plugin_waits == 1
            };
            if first {
                gate.joins.notify_waiters();
            }
        }
        Self(gate)
    }
}

impl Drop for PluginWait {
    fn drop(&mut self) {
        if let Some(gate) = &self.0 {
            gate.state().plugin_waits -= 1;
        }
    }
}

impl TickGate {
    fn state(&self) -> MutexGuard<'_, State> {
        self.state.lock().unwrap_or_else(PoisonError::into_inner)
    }

    /// Whether the current thread belongs to the holder.
    pub(crate) fn is_inside(self: &Arc<Self>) -> bool {
        INSIDE.with_borrow(|gate| gate.as_ref().is_some_and(|gate| Arc::ptr_eq(gate, self)))
    }

    /// Marks a thread that works only for the ticks of the server.
    pub(crate) fn mark_thread_of_ticks(self: &Arc<Self>) {
        INSIDE.set(Some(self.clone()));
    }

    /// Whether the holder waits for a plugin.
    pub(crate) fn waits_for_plugin(&self) -> bool {
        self.state().plugin_waits > 0
    }

    /// Returns when the holder waits for a plugin.
    pub(crate) async fn plugin_wait(&self) {
        loop {
            // It sees each change after its creation, so the check comes second.
            let change = self.joins.notified();
            if self.waits_for_plugin() {
                return;
            }
            change.await;
        }
    }

    /// Lets the waiting calls look again whether they may join.
    pub(crate) fn recheck_joins(&self) {
        self.joins.notify_waiters();
    }

    /// Joins the holder if it waits for a plugin.
    fn join(self: &Arc<Self>) -> Option<Entry> {
        let mut state = self.state();
        if state.plugin_waits == 0 {
            return None;
        }
        let hold = state.hold.upgrade()?;
        state.joined += 1;
        Some(Entry {
            gate: self.clone(),
            joined: true,
            _hold: hold,
        })
    }

    /// Waits for the gate, or joins its holder when `may_join` allows it.
    async fn enter(self: &Arc<Self>, may_join: impl Fn() -> bool) -> Entry {
        let mut lock = pin!(self.lock.clone().lock_owned());
        loop {
            let change = self.joins.notified();
            if may_join()
                && let Some(entry) = self.join()
            {
                return entry;
            }
            tokio::select! {
                biased;
                lock = &mut lock => {
                    let hold = Arc::new(Hold { _lock: lock });
                    self.state().hold = Arc::downgrade(&hold);
                    return Entry {
                        gate: self.clone(),
                        joined: false,
                        _hold: hold,
                    };
                }
                () = change => {}
            }
        }
    }

    /// Waits until no call that joined the current holder runs. Only a tick may call it: it holds
    /// nothing that a joined call needs.
    pub(crate) fn wait_for_joined_calls(&self) {
        block_on(async {
            loop {
                let change = self.ends.notified();
                if self.state().joined == 0 {
                    return;
                }
                change.await;
            }
        });
    }
}

/// Waits on a thread that may block. Code that runs inside this executor cannot start another one,
/// so nothing of a task runs here.
fn block_on<T>(future: impl Future<Output = T>) -> T {
    futures::executor::block_on(tokio::task::unconstrained(future))
}

impl Server {
    /// Whether the current thread already belongs to a tick or to a call between two ticks: a
    /// command block, a function, an event handler. Such a caller does not wait for the gate.
    #[must_use]
    pub fn is_inside_tick(&self) -> bool {
        self.saves.gate.is_inside()
    }

    /// Runs `task` while no tick runs, for a call that comes from a plugin. The gate is fair: a
    /// waiting task comes before the next tick, also when the server is behind.
    ///
    /// While a tick or a command waits for a plugin, `task` runs at once as a part of it. So a
    /// plugin may call this with a lock that its event handlers, commands and payload handlers
    /// take. Other code that the plugin gives to the server, such as the behaviour of a block, must
    /// not take that lock: a tick that runs it does not wait for a plugin.
    pub async fn run_between_ticks<R>(&self, task: impl FnOnce() -> R) -> R {
        self.run_or_join(|| true, task).await
    }

    /// [`Self::run_between_ticks`] for a thread that may block.
    pub fn run_between_ticks_blocking<R>(&self, task: impl FnOnce() -> R) -> R {
        if self.is_inside_tick() {
            return task();
        }
        let run = || {
            let _inside = block_on(self.enter_gate(|| true));
            task()
        };
        // A Wasm guest that the tick waits for needs the workers of the runtime.
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::task::block_in_place(run)
        } else {
            run()
        }
    }

    /// [`Self::run_between_ticks`] for a call of the server itself. It never joins a tick.
    pub(crate) async fn run_alone<R>(&self, task: impl FnOnce() -> R) -> R {
        self.run_or_join(|| false, task).await
    }

    /// [`Self::run_alone`] for a thread that may block.
    pub(crate) fn run_alone_blocking<R>(&self, task: impl FnOnce() -> R) -> R {
        if self.is_inside_tick() {
            return task();
        }
        let _inside = block_on(self.enter_gate(|| false));
        task()
    }

    /// Runs `task` while no tick runs, or as a part of a tick or a command that waits for a plugin
    /// once `may_join` allows it. [`TickGate::recheck_joins`] tells it that its answer changed.
    pub(crate) async fn run_or_join<R>(
        &self,
        may_join: impl Fn() -> bool,
        task: impl FnOnce() -> R,
    ) -> R {
        if self.is_inside_tick() {
            return task();
        }
        let _inside = self.enter_gate(may_join).await;
        task()
    }

    /// The thread that gets the result is inside the gate until it drops it.
    async fn enter_gate(
        &self,
        may_join: impl Fn() -> bool,
    ) -> (InsideMark, Vec<UnloadHold>, Entry) {
        let gate = &self.saves.gate;
        let entry = gate.enter(may_join).await;
        let holds: Vec<_> = self
            .worlds
            .load()
            .iter()
            .map(|world| world.level.hold_unloads())
            .collect();
        // They drop in this order.
        (InsideMark::set(gate), holds, entry)
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::{AtomicBool, Ordering};
    use std::time::Duration;

    use super::*;

    const SOON: Duration = Duration::from_millis(100);
    const LIMIT: Duration = Duration::from_secs(10);

    /// Panics when `future` waits for good.
    async fn ends<T>(future: impl Future<Output = T>) -> T {
        tokio::time::timeout(LIMIT, future).await.unwrap()
    }

    /// Whether `gate` is free after a while.
    async fn is_free(gate: &Arc<TickGate>) -> bool {
        tokio::time::timeout(SOON, gate.enter(|| false))
            .await
            .is_ok()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_plugin_call_joins_only_while_the_holder_waits_for_a_plugin() {
        let gate = Arc::new(TickGate::default());
        let holder = ends(gate.enter(|| true)).await;
        assert!(!holder.joined);

        // It waits before the holder does.
        let waiting = tokio::spawn({
            let gate = gate.clone();
            async move { gate.enter(|| true).await }
        });
        let server_call = tokio::spawn({
            let gate = gate.clone();
            async move { gate.enter(|| false).await }
        });
        tokio::time::sleep(SOON).await;
        assert!(!waiting.is_finished(), "the holder waits for nothing");

        let wait = {
            let _mark = InsideMark::set(&gate);
            PluginWait::start()
        };
        let joined = ends(waiting).await.unwrap();
        assert!(joined.joined);
        tokio::time::sleep(SOON).await;
        assert!(!server_call.is_finished(), "a server call never joins");

        drop((wait, holder));
        tokio::time::sleep(SOON).await;
        assert!(!server_call.is_finished(), "the joined call holds the gate");
        drop(joined);
        assert!(!ends(server_call).await.unwrap().joined);
        assert!(is_free(&gate).await);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn a_call_joins_when_its_answer_changes() {
        let gate = Arc::new(TickGate::default());
        let _holder = ends(gate.enter(|| true)).await;
        let _wait = {
            let _mark = InsideMark::set(&gate);
            PluginWait::start()
        };
        let closing = Arc::new(AtomicBool::new(false));
        let unload = tokio::spawn({
            let (gate, closing) = (gate.clone(), closing.clone());
            async move { gate.enter(|| closing.load(Ordering::Acquire)).await }
        });
        tokio::time::sleep(SOON).await;
        assert!(!unload.is_finished());
        closing.store(true, Ordering::Release);
        gate.recheck_joins();
        assert!(ends(unload).await.unwrap().joined);
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_tick_waits_for_the_joined_calls() {
        let gate = Arc::new(TickGate::default());
        let _tick = ends(gate.enter(|| true)).await;
        let wait = {
            let _mark = InsideMark::set(&gate);
            PluginWait::start()
        };
        let joined = ends(gate.enter(|| true)).await;
        drop(wait);
        let end = tokio::task::spawn_blocking({
            let gate = gate.clone();
            move || gate.wait_for_joined_calls()
        });
        tokio::time::sleep(SOON).await;
        assert!(!end.is_finished());
        drop(joined);
        ends(end).await.unwrap();
    }

    #[test]
    fn a_wait_outside_the_holder_marks_nothing() {
        let gate = Arc::new(TickGate::default());
        let _wait = PluginWait::start();
        assert!(!gate.waits_for_plugin());
        let _mark = InsideMark::set(&gate);
        assert!(gate.is_inside());
        let [outer, inner] = [(); 2].map(|()| PluginWait::start());
        drop(inner);
        assert!(gate.waits_for_plugin(), "the other wait goes on");
        drop(outer);
        assert!(!gate.waits_for_plugin());
        assert!(!Arc::new(TickGate::default()).is_inside(), "another server");
    }
}
