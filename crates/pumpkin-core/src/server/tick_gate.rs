//! The place between two ticks.
//!
//! Vanilla runs commands on the server thread between two ticks, so nothing else moves a block, an
//! item or an entity while a command reads and writes them. Here commands come from tasks of the
//! runtime. A tick, a command and the unload of a chunk hold the gate one after another, in the
//! order in which they came.
//!
//! The holder can wait for a plugin: for an event handler, a command or a payload handler, see
//! [`PluginWait`]. The calls of plugins follow the server thread of `NeoForge`:
//!
//! - A call that such a handler makes is a part of it and runs at once. It comes from a thread of
//!   the holder, or from a Wasm guest that this wait called, see [`GuestCall::handler`]. These
//!   nested calls run one at a time, and the wait ends after them.
//! - Any other call is a `MinecraftServer.execute`: it waits for the gate. A Wasm guest gives way
//!   meanwhile, see [`GuestCall::give_way`], so the holder can call each guest that waits here.
//! - A plugin can still build a circle: a handler that waits for a task of its own, or a task that
//!   waits here with a lock that the handler needs. A handler that computes looks the same. So a call
//!   of a plugin ends with an error, and its task does not run, when the holder is in one handler for
//!   [`HANDLER_LIMIT`]. Behind any other work it waits without a limit.
//!
//! No chunk unloads during a tick or a command, see `Level::hold_unloads`. So nothing inside a tick
//! may wait for an unload: see `World::queue_unload`.

use std::cell::RefCell;
use std::collections::HashMap;
use std::panic::Location;
use std::pin::pin;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Condvar, Mutex, MutexGuard, PoisonError};
use std::time::Duration;

use pumpkin_world::level::UnloadHold;
use tokio::sync::OwnedMutexGuard;
use tokio::time::Instant;
use tokio_util::sync::CancellationToken;
use tracing::{error, warn};

use super::Server;
use crate::plugin::guest_call;
#[cfg(doc)]
use crate::plugin::guest_call::GuestCall;

/// How long the call of a plugin waits while the holder is in one handler. A client ends the
/// connection after the same time without a keep alive packet.
const HANDLER_LIMIT: Duration = Duration::from_secs(30);

/// The log says that a call waits for the same tick or command for longer.
const SLOW_HOLDER: Duration = Duration::from_secs(10);

static NEXT_HANDLER: AtomicU64 = AtomicU64::new(0);

thread_local! {
    static INSIDE: RefCell<Option<Inside>> = const { RefCell::new(None) };
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

type Caller = &'static Location<'static>;

/// A call of a plugin waited too long for one tick or one command, and did not run.
#[derive(Clone, Copy, Debug, PartialEq, Eq, thiserror::Error)]
#[error(
    "the call did not run: the tick or the command of {holder} waits for a plugin for {limit:?}",
    limit = HANDLER_LIMIT
)]
pub struct TickWaitError {
    holder: Caller,
}

fn warn_of_stuck_call(limit: Duration) {
    warn!("A call between two ticks has not ended for {limit:?}, a save runs beside it");
}

/// See the [module documentation](self).
#[derive(Default)]
pub struct TickGate {
    between: Arc<Place>,
    /// The calls that the threads of the holder make. A nested call has its own place for the calls
    /// that it leads to.
    nested: Arc<Place>,
    /// The waits for a plugin that a guest call has asked for.
    handlers: Mutex<HashMap<u64, Arc<Handler>>>,
}

/// One call after another runs here.
#[derive(Default)]
struct Place {
    lock: Arc<tokio::sync::Mutex<()>>,
    holder: Mutex<Option<Holder>>,
    /// The threads that work for the holder.
    threads: Mutex<Vec<InHandler>>,
}

/// Since when a thread of a holder waits for one plugin.
type InHandler = Arc<Mutex<Option<Instant>>>;

struct Holder {
    since: Instant,
    caller: Caller,
    /// The log says once that a call waits long for it.
    reported: bool,
}

pub struct Turn {
    place: Arc<Place>,
    _lock: OwnedMutexGuard<()>,
}

impl Drop for Turn {
    fn drop(&mut self) {
        *lock(&self.place.holder) = None;
    }
}

impl Place {
    fn hold(self: &Arc<Self>, lock_owned: OwnedMutexGuard<()>, caller: Caller) -> Turn {
        *lock(&self.holder) = Some(Holder {
            since: Instant::now(),
            caller,
            reported: false,
        });
        Turn {
            place: self.clone(),
            _lock: lock_owned,
        }
    }

    fn try_turn(self: &Arc<Self>, caller: Caller) -> Option<Turn> {
        let free = self.lock.clone().try_lock_owned().ok()?;
        Some(self.hold(free, caller))
    }

    /// Waits for the calls that came before.
    async fn turn(self: &Arc<Self>, caller: Caller) -> Turn {
        if let Some(turn) = self.try_turn(caller) {
            return turn;
        }
        if let Some(guest) = guest_call::current() {
            guest.give_way();
        }
        let lock_owned = self.lock.clone().lock_owned().await;
        self.hold(lock_owned, caller)
    }

    /// [`Self::turn`] for the call of a plugin, see [`HANDLER_LIMIT`].
    async fn turn_in_time(self: &Arc<Self>, caller: Caller) -> Result<Turn, TickWaitError> {
        let start = Instant::now();
        let mut turn = pin!(self.turn(caller));
        loop {
            tokio::select! {
                biased;
                turn = &mut turn => return Ok(turn),
                () = tokio::time::sleep(Duration::from_secs(1)) => {}
            }
            let now = Instant::now();
            let in_handler = lock(&self.threads)
                .iter()
                .filter_map(|since| *lock(since))
                .min();
            let mut holder = lock(&self.holder);
            let Some(holder) = &mut *holder else {
                continue;
            };
            if in_handler.is_some_and(|since| now >= since.max(start) + HANDLER_LIMIT) {
                holder.report_lost(caller);
                return Err(TickWaitError {
                    holder: holder.caller,
                });
            }
            if now >= holder.since.max(start) + SLOW_HOLDER {
                holder.report_slow(caller);
            }
        }
    }
}

impl Holder {
    fn report_slow(&mut self, caller: Caller) {
        if !std::mem::replace(&mut self.reported, true) {
            warn!(
                "A call at {caller} waits for the tick or the command of {} for {SLOW_HOLDER:?}",
                self.caller
            );
        }
    }

    fn report_lost(&self, caller: Caller) {
        let guest = guest_call::current();
        let thread = std::thread::current();
        let plugin = guest.as_ref().map_or_else(
            || thread.name().unwrap_or("a thread without a name"),
            |guest| guest.plugin(),
        );
        let holder = self.caller;
        error!(
            "A call of {plugin} at {caller} does not run, because the tick or the command of \
             {holder} is in one handler of a plugin for {HANDLER_LIMIT:?}. An event handler or a \
             command that waits for a task of its own plugin causes this, and so does a task that \
             calls the server with a lock that the handler needs"
        );
    }
}

/// A part of a wait for a plugin: the calls that the plugin makes meanwhile.
struct Handler {
    /// Where the calls run: the place of the thread that waits.
    place: Arc<Place>,
    ended: CancellationToken,
    running: Mutex<usize>,
    call_ends: Condvar,
}

impl Handler {
    /// Lets no further call in, and waits for the ones that run.
    fn end(&self) {
        let running = lock(&self.running);
        self.ended.cancel();
        drop(
            self.call_ends
                .wait_while(running, |running| *running > 0)
                .unwrap_or_else(PoisonError::into_inner),
        );
    }
}

/// A call that runs inside the wait of a [`Handler`].
struct RunningCall(Arc<Handler>);

impl Drop for RunningCall {
    fn drop(&mut self) {
        *lock(&self.0.running) -= 1;
        self.0.call_ends.notify_all();
    }
}

/// The turn of a call. The wait of the handler that made the call goes on until this drops.
pub struct Entry {
    turn: Turn,
    _call: Option<RunningCall>,
}

/// A thread that belongs to the holder of a gate.
struct Inside {
    gate: Arc<TickGate>,
    /// Where the calls that this thread leads to run.
    nested: Arc<Place>,
    /// The waits for a plugin on this thread, the innermost one last.
    waits: Vec<Wait>,
    next_wait: u64,
    in_handler: InHandler,
}

struct Wait {
    number: u64,
    /// Set when a guest call asks for it.
    handler: Option<(u64, Arc<Handler>)>,
}

/// Marks the thread for the time of a call.
struct InsideMark {
    before: Option<Inside>,
    place: Arc<Place>,
    in_handler: InHandler,
}

impl InsideMark {
    /// `place` is the one that the call holds.
    fn set(gate: &Arc<TickGate>, place: &Arc<Place>, nested: Arc<Place>) -> Self {
        let inside = Inside::new(gate, place, nested);
        let in_handler = inside.in_handler.clone();
        Self {
            before: INSIDE.replace(Some(inside)),
            place: place.clone(),
            in_handler,
        }
    }
}

impl Drop for InsideMark {
    fn drop(&mut self) {
        INSIDE.set(self.before.take());
        lock(&self.place.threads).retain(|other| !Arc::ptr_eq(other, &self.in_handler));
    }
}

impl Inside {
    fn new(gate: &Arc<TickGate>, place: &Place, nested: Arc<Place>) -> Self {
        let in_handler = InHandler::default();
        lock(&place.threads).push(in_handler.clone());
        Self {
            gate: gate.clone(),
            nested,
            waits: Vec::new(),
            next_wait: 0,
            in_handler,
        }
    }
}

/// The time in which a thread waits for a plugin. It does nothing on a thread that does not belong
/// to the holder of a gate.
///
/// Start it before code that runs a plugin or waits for one, and drop it on the same thread. A call
/// that a Wasm guest makes for this wait then runs at once, and the drop waits for its end.
#[must_use = "the wait ends when this drops"]
pub struct PluginWait(Option<u64>);

impl PluginWait {
    pub fn start() -> Self {
        Self(INSIDE.with_borrow_mut(|inside| {
            let inside = inside.as_mut()?;
            let number = inside.next_wait;
            inside.next_wait += 1;
            if inside.waits.is_empty() {
                *lock(&inside.in_handler) = Some(Instant::now());
            }
            inside.waits.push(Wait {
                number,
                handler: None,
            });
            Some(number)
        }))
    }
}

impl Drop for PluginWait {
    fn drop(&mut self) {
        let Some(number) = self.0 else {
            return;
        };
        let ended = INSIDE.with_borrow_mut(|inside| {
            let inside = inside.as_mut()?;
            let index = inside
                .waits
                .iter()
                .rposition(|wait| wait.number == number)?;
            let (id, handler) = inside.waits.remove(index).handler?;
            Some((inside.gate.clone(), id, handler))
        });
        if let Some((gate, id, handler)) = ended {
            lock(&gate.handlers).remove(&id);
            handler.end();
        }
        INSIDE.with_borrow(|inside| {
            if let Some(inside) = inside
                && inside.waits.is_empty()
            {
                *lock(&inside.in_handler) = None;
            }
        });
    }
}

/// The innermost [`PluginWait`] of the current thread. The Wasm host gives it to the guest call
/// that it makes for this wait, see [`GuestCall::handler`](guest_call::GuestCall::handler).
#[must_use]
pub fn waiting_handler() -> Option<u64> {
    INSIDE.with_borrow_mut(|inside| {
        let inside = inside.as_mut()?;
        let wait = inside.waits.last_mut()?;
        let (id, _) = wait.handler.get_or_insert_with(|| {
            let id = NEXT_HANDLER.fetch_add(1, Ordering::Relaxed);
            let handler = Arc::new(Handler {
                place: inside.nested.clone(),
                ended: CancellationToken::new(),
                running: Mutex::new(0),
                call_ends: Condvar::new(),
            });
            lock(&inside.gate.handlers).insert(id, handler.clone());
            (id, handler)
        });
        Some(*id)
    })
}

impl TickGate {
    /// Whether the current thread belongs to the holder.
    pub(crate) fn is_inside(self: &Arc<Self>) -> bool {
        INSIDE.with_borrow(|inside| {
            inside
                .as_ref()
                .is_some_and(|inside| Arc::ptr_eq(&inside.gate, self))
        })
    }

    fn nested_place(self: &Arc<Self>) -> Option<Arc<Place>> {
        INSIDE.with_borrow(|inside| {
            let inside = inside.as_ref()?;
            Arc::ptr_eq(&inside.gate, self).then(|| inside.nested.clone())
        })
    }

    /// Marks a thread that works only for the ticks of the server.
    pub(crate) fn mark_thread_of_ticks(self: &Arc<Self>) {
        INSIDE.set(Some(Inside::new(self, &self.between, self.nested.clone())));
    }

    /// Whether the holder waits for the guest call of the current thread.
    pub(crate) fn waits_for_guest(&self) -> bool {
        guest_call::current()
            .and_then(|guest| guest.handler())
            .is_some_and(|handler| lock(&self.handlers).contains_key(&handler))
    }

    /// A turn inside the wait `handler`. `None` when the wait ends before.
    pub(crate) async fn join(
        &self,
        handler: u64,
        caller: Caller,
    ) -> Option<Result<Entry, TickWaitError>> {
        let handler = lock(&self.handlers).get(&handler)?.clone();
        let turn = tokio::select! {
            biased;
            () = handler.ended.cancelled() => return None,
            turn = handler.place.turn_in_time(caller) => turn,
        };
        let turn = match turn {
            Ok(turn) => turn,
            Err(error) => return Some(Err(error)),
        };
        let mut running = lock(&handler.running);
        if handler.ended.is_cancelled() {
            return None;
        }
        *running += 1;
        drop(running);
        Some(Ok(Entry {
            turn,
            _call: Some(RunningCall(handler)),
        }))
    }

    /// [`Self::join`] for the guest call of the current thread.
    pub(crate) async fn join_guest(&self, caller: Caller) -> Option<Result<Entry, TickWaitError>> {
        self.join(guest_call::current()?.handler()?, caller).await
    }

    /// The turn of a save while no ticker runs. The tasks of the plugins and the console still move
    /// items then. `None` when the call that runs does not end in `limit`: the save goes on beside
    /// it.
    #[track_caller]
    pub(crate) fn turn_of_save(&self, limit: Duration) -> impl Future<Output = Option<Turn>> {
        let turn = self.between.turn(Location::caller());
        async move {
            let turn = tokio::time::timeout(limit, turn).await.ok();
            if turn.is_none() {
                warn_of_stuck_call(limit);
            }
            turn
        }
    }

    /// [`Self::turn_of_save`] for the thread of the ticker.
    #[track_caller]
    pub(crate) fn turn_of_save_blocking(&self, limit: Duration) -> Option<Turn> {
        let start = Instant::now();
        loop {
            if let Some(turn) = self.between.try_turn(Location::caller()) {
                return Some(turn);
            }
            if start.elapsed() > limit {
                warn_of_stuck_call(limit);
                return None;
            }
            std::thread::sleep(Duration::from_millis(1));
        }
    }

    /// The turn of a call that comes from a plugin, and the place for the calls inside it.
    async fn enter(self: &Arc<Self>, caller: Caller) -> Result<(Entry, Arc<Place>), TickWaitError> {
        let (turn, nested) = if let Some(place) = self.nested_place() {
            (place.turn_in_time(caller).await?, Arc::default())
        } else if let Some(entry) = self.join_guest(caller).await {
            return Ok((entry?, Arc::default()));
        } else {
            let turn = self.between.turn_in_time(caller).await?;
            (turn, self.nested.clone())
        };
        let entry = Entry { turn, _call: None };
        Ok((entry, nested))
    }
}

/// Waits on a thread that may block. Code that runs inside this executor cannot start another one,
/// so nothing of a task runs here.
fn block_on<T>(future: impl Future<Output = T>) -> T {
    futures::executor::block_on(tokio::task::unconstrained(future))
}

/// The thread that has this is inside the gate until it drops it. The parts drop in this order.
struct InsideGate {
    _mark: InsideMark,
    _holds: Vec<UnloadHold>,
    _entry: Entry,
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
    /// A call that an event handler, a command or a payload handler makes runs at once, as a part of
    /// the tick or the command that waits for this handler. That is a call on the thread of the
    /// handler. A task that the plugin starts on another thread waits for the end of the tick, so a
    /// handler must not wait for such a task.
    ///
    /// # Errors
    ///
    /// The tick or the command is in one handler of a plugin for 30 seconds. Then `task` does not
    /// run, and the log has an error.
    #[track_caller]
    pub fn run_between_ticks<R>(
        &self,
        task: impl FnOnce() -> R,
    ) -> impl Future<Output = Result<R, TickWaitError>> {
        let caller = Location::caller();
        async move {
            let mut enter = pin!(self.enter_for_plugin(caller));
            // A plugin can have its own executor, and the wait needs a timer.
            let _inside = std::future::poll_fn(|cx| {
                let _runtime = self.runtime.enter();
                enter.as_mut().poll(cx)
            })
            .await?;
            // The task is code of the plugin.
            let _wait = PluginWait::start();
            Ok(task())
        }
    }

    /// [`Self::run_between_ticks`] for a thread that may block.
    ///
    /// # Errors
    ///
    /// See [`Self::run_between_ticks`].
    #[track_caller]
    pub fn run_between_ticks_blocking<R>(
        &self,
        task: impl FnOnce() -> R,
    ) -> Result<R, TickWaitError> {
        let caller = Location::caller();
        let run = || {
            let _inside = {
                // For the time limit.
                let _runtime = self.runtime.enter();
                block_on(self.enter_for_plugin(caller))?
            };
            let _wait = PluginWait::start();
            Ok(task())
        };
        // A Wasm guest that the tick waits for needs the workers of the runtime.
        if tokio::runtime::Handle::try_current().is_ok() {
            tokio::task::block_in_place(run)
        } else {
            run()
        }
    }

    /// Runs `task` while no tick runs, for a call of the server itself, such as the chat or the
    /// console. Inside a tick or a command it runs at once.
    #[track_caller]
    pub(crate) fn run_alone<R>(&self, task: impl FnOnce() -> R) -> impl Future<Output = R> {
        let caller = Location::caller();
        async move {
            if self.is_inside_tick() {
                return task();
            }
            let _inside = self.enter_alone(caller).await;
            task()
        }
    }

    /// [`Self::run_alone`] for a thread that may block.
    #[track_caller]
    pub(crate) fn run_alone_blocking<R>(&self, task: impl FnOnce() -> R) -> R {
        if self.is_inside_tick() {
            return task();
        }
        let _inside = block_on(self.enter_alone(Location::caller()));
        task()
    }

    async fn enter_for_plugin(&self, caller: Caller) -> Result<InsideGate, TickWaitError> {
        let (entry, nested) = self.saves.gate.enter(caller).await?;
        Ok(self.inside_gate(entry, nested))
    }

    async fn enter_alone(&self, caller: Caller) -> InsideGate {
        let gate = &self.saves.gate;
        let entry = Entry {
            turn: gate.between.turn(caller).await,
            _call: None,
        };
        self.inside_gate(entry, gate.nested.clone())
    }

    fn inside_gate(&self, entry: Entry, nested: Arc<Place>) -> InsideGate {
        let holds = self
            .worlds
            .load()
            .iter()
            .map(|world| world.level.hold_unloads())
            .collect();
        InsideGate {
            _mark: InsideMark::set(&self.saves.gate, &entry.turn.place, nested),
            _holds: holds,
            _entry: entry,
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::atomic::AtomicUsize;

    use super::*;
    use crate::plugin::guest_call::{GuestCall, InGuestCall};

    const SOON: Duration = Duration::from_millis(100);

    #[derive(Default)]
    struct Guest {
        handler: Option<u64>,
        gave_way: AtomicUsize,
    }

    impl GuestCall for Guest {
        fn defer(&self, _label: &str, _run: Box<dyn FnOnce() + Send>) {}

        fn plugin(&self) -> &'static str {
            "guest"
        }

        fn give_way(&self) {
            self.gave_way.fetch_add(1, Ordering::Relaxed);
        }

        fn handler(&self) -> Option<u64> {
            self.handler
        }
    }

    type Call = tokio::task::JoinHandle<Result<Entry, TickWaitError>>;

    /// A call of a guest that `handler` made.
    fn call_of(gate: &Arc<TickGate>, handler: Option<u64>) -> (Arc<Guest>, Call) {
        let guest = Arc::new(Guest {
            handler,
            ..Guest::default()
        });
        let gate = gate.clone();
        let call = Box::pin(async move { Ok(gate.enter(Location::caller()).await?.0) });
        let call = InGuestCall::new(guest.clone(), call);
        (guest, tokio::spawn(call))
    }

    async fn holder(gate: &Arc<TickGate>) -> Turn {
        gate.between.turn(Location::caller()).await
    }

    /// A thread of the holder that waits for a plugin.
    struct WaitingThread {
        handler: u64,
        end: std::sync::mpsc::Sender<()>,
        thread: tokio::task::JoinHandle<()>,
    }

    impl WaitingThread {
        fn start(gate: &Arc<TickGate>) -> Self {
            let (end, ended) = std::sync::mpsc::channel();
            let (sender, handler) = std::sync::mpsc::channel();
            let gate = gate.clone();
            let thread = tokio::task::spawn_blocking(move || {
                let _mark = InsideMark::set(&gate, &gate.between, gate.nested.clone());
                let _wait = PluginWait::start();
                sender.send(waiting_handler().unwrap()).unwrap();
                ended.recv().unwrap();
            });
            Self {
                handler: handler.recv().unwrap(),
                end,
                thread,
            }
        }

        async fn end(self) {
            self.end.send(()).unwrap();
            ends(self.thread).await.unwrap();
        }
    }

    async fn ends<T>(future: impl Future<Output = T>) -> T {
        tokio::time::timeout(Duration::from_secs(5), future)
            .await
            .unwrap()
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn only_the_calls_of_the_handler_run_inside_the_holder() {
        let gate = Arc::new(TickGate::default());
        let holder = holder(&gate).await;
        let wait = WaitingThread::start(&gate);
        let handler = wait.handler;

        let (guest, inside) = call_of(&gate, Some(handler));
        drop(ends(inside).await.unwrap().unwrap());
        assert_eq!(guest.gave_way.load(Ordering::Relaxed), 0, "it did not wait");
        let (guest, outside) = call_of(&gate, None);
        tokio::time::sleep(SOON).await;
        assert!(
            !outside.is_finished(),
            "the holder waits for another plugin"
        );
        assert_eq!(guest.gave_way.load(Ordering::Relaxed), 1);

        wait.end().await;
        let (_, late) = call_of(&gate, Some(handler));
        tokio::time::sleep(SOON).await;
        assert!(!late.is_finished(), "the wait of its handler has ended");
        drop(holder);
        drop(ends(outside).await.unwrap().unwrap());
        drop(ends(late).await.unwrap().unwrap());
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_calls_of_two_handlers_run_one_after_the_other() {
        let gate = Arc::new(TickGate::default());
        let _holder = holder(&gate).await;
        // Two threads of a parallel phase.
        let waits = [(); 2].map(|()| WaitingThread::start(&gate));
        let running = call_of(&gate, Some(waits[0].handler)).1;
        let running = ends(running).await.unwrap().unwrap();
        let (guest, waiting) = call_of(&gate, Some(waits[1].handler));
        tokio::time::sleep(SOON).await;
        assert!(!waiting.is_finished());
        assert_eq!(guest.gave_way.load(Ordering::Relaxed), 1);
        drop(running);
        drop(ends(waiting).await.unwrap().unwrap());
        for wait in waits {
            wait.end().await;
        }
    }

    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn the_wait_ends_after_its_calls() {
        let gate = Arc::new(TickGate::default());
        let _holder = holder(&gate).await;
        let wait = WaitingThread::start(&gate);
        let running = ends(call_of(&gate, Some(wait.handler)).1).await.unwrap();
        wait.end.send(()).unwrap();
        tokio::time::sleep(SOON).await;
        assert!(!wait.thread.is_finished(), "a call still runs");
        drop(running.unwrap());
        ends(wait.thread).await.unwrap();
    }

    #[tokio::test(start_paused = true)]
    async fn a_call_of_a_plugin_ends_with_an_error_when_a_handler_does_not_end() {
        let gate = Arc::new(TickGate::default());
        let holder = holder(&gate).await;
        let thread = InHandler::default();
        lock(&gate.between.threads).push(thread.clone());
        let (_, call) = call_of(&gate, None);
        // Slow work, and then one handler after the other.
        tokio::time::sleep(HANDLER_LIMIT * 3).await;
        for _ in 0..3 {
            *lock(&thread) = Some(Instant::now());
            tokio::time::sleep(HANDLER_LIMIT * 2 / 3).await;
        }
        assert!(!call.is_finished());

        let start = Instant::now();
        *lock(&thread) = Some(start);
        let error = call.await.unwrap().err().unwrap();
        let waited = start.elapsed();
        assert!(
            waited >= HANDLER_LIMIT && waited < HANDLER_LIMIT * 2,
            "{waited:?}"
        );
        assert!(error.to_string().contains("tick_gate.rs"), "{error}");
        drop(holder);
        drop(call_of(&gate, None).1.await.unwrap().unwrap());
    }

    #[test]
    fn a_wait_outside_the_holder_is_no_handler() {
        let gate = Arc::new(TickGate::default());
        let _outside = PluginWait::start();
        assert_eq!(waiting_handler(), None);
        let _mark = InsideMark::set(&gate, &gate.between, Arc::default());
        assert!(gate.is_inside());
        assert_eq!(waiting_handler(), None, "it waits for nothing");
        let outer = PluginWait::start();
        let handler = waiting_handler();
        let inner = PluginWait::start();
        assert_ne!(waiting_handler(), handler);
        drop(inner);
        assert_eq!(waiting_handler(), handler);
        drop(outer);
        assert_eq!(waiting_handler(), None);
        assert!(!Arc::new(TickGate::default()).is_inside(), "another server");
    }
}
