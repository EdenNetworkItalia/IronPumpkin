//! One snapshot of all that a save writes, and its write.
//!
//! The files of players, terrain, entities and all other data change only together: a save takes
//! everything in one pass at the end of a tick, as `MinecraftServer.saveEverything` on the server
//! thread, and other threads write it. A crash gives back one moment, so what moved between a
//! player, a container and the ground is in one place.
//!
//! A leave and an unload change only the memory: the state of the player and the records of the
//! chunk wait there for the next save, and a join or a load takes them.

use std::borrow::Cow;
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::panic::{AssertUnwindSafe, Location, catch_unwind};
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, AtomicU8};
use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, TryLockError};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use futures::FutureExt;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_world::chunk::{entity_record, entity_record_uuids};
use pumpkin_world::data::player_data::{PlayerDataError, PlayerDataStorage};
use pumpkin_world::data::second_place::{NoPlace, ReadyFile, check_folder};
use pumpkin_world::level::QueuedTerrain;
use rayon::prelude::*;
use tokio::sync::oneshot;
use tracing::{error, warn};

use crate::plugin::{guest_call, player_events::Deferral};
use crate::server::TickGate;

use super::{
    Arc, DimensionData, EntityBase, EntityChunkRecords, FxHashMap, FxHashSet, NbtCompound,
    Ordering, Player, RemovalReason, Server, Uuid, Vector2, Vector3, World,
    ironpumpkin::UnreadEntities,
};
use crate::data::player_server::{LeftPlayer, SavedPlayers};
use crate::entity::player::advancement::AdvancementsCopy;
use crate::entity::unread::place_record;

/// The time after which a job, or the caller of [`Wait::Short`], no longer waits for the tick.
const STUCK_TICK: Duration = Duration::from_secs(3);

/// How often a leave or an unload reads the world again because something removed one of its entities
/// between the read and the claim.
const CLAIM_TRIES: usize = 3;

/// How many player files a save writes at the same time: each one waits for the disk.
const FILE_WRITERS: usize = 8;

/// The UUIDs of the entities of the ride in each player file, for the files that hold one.
pub type FileRides = DashMap<Uuid, Vec<Uuid>>;

/// Writes a copy that the snapshot took. The error names the file.
pub type SaveJob = Box<dyn FnOnce() -> Result<(), String> + Send>;

type Job = Box<dyn FnOnce(bool) + Send>;

/// A job that waits for the end of the tick. Who takes it out runs it.
#[derive(Clone)]
struct Slot {
    job: Arc<Mutex<Option<Job>>>,
    /// The snapshot of a save: not in a tick, and not beside a [`Saves::step`].
    is_save: bool,
}
type Storage<'a> = Option<(&'a Arc<PlayerDataStorage>, &'a Arc<FileRides>)>;

/// A write that waits for the ones before it. An unload is one too: it puts records into chunks
/// that an earlier snapshot still writes.
type Queue = VecDeque<(Snapshot, oneshot::Sender<Outcome>)>;

type LeftState = Arc<LeftPlayer>;

type Placed = Vec<(Vector2<i32>, Arc<dyn EntityBase>)>;

/// The unload of entity chunks that waits for the end of the tick.
struct Unload {
    world: usize,
    chunks: FxHashSet<Vector2<i32>>,
    done: oneshot::Sender<Vec<Arc<dyn EntityBase>>>,
}

/// What a pass took out of a world, and the write of its records.
struct Unloaded {
    placed: Placed,
    /// The entities that a live copy replaced.
    replaced: Vec<Arc<dyn EntityBase>>,
    write: oneshot::Receiver<Outcome>,
}

/// How long a save waits for the end of the tick.
#[derive(Clone, Copy, PartialEq, Eq)]
pub enum Wait {
    /// The caller can be a task of a plugin whose handler waits for it inside the tick.
    Short,
    /// The caller has its own task.
    ForTick,
    /// As [`Self::ForTick`], for a save that the ticks start: `/save-off` also stops it when it has
    /// started and waits for the end of the tick.
    Background,
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn key(world: &Arc<World>) -> usize {
    Arc::as_ptr(world) as usize
}

fn player_key(player: &Arc<Player>) -> usize {
    Arc::as_ptr(player) as usize
}

thread_local! {
    /// Whether this thread runs a pass or a [`Saves::step`]: a save that it waits for never runs.
    static INSIDE: Cell<bool> = const { Cell::new(false) };
}

pub struct InsideMark(bool);

impl InsideMark {
    pub(super) fn set() -> Self {
        Self(INSIDE.replace(true))
    }
}

impl Drop for InsideMark {
    fn drop(&mut self) {
        INSIDE.set(self.0);
    }
}

struct Ticker {
    thread: std::thread::ThreadId,
    pool: Arc<rayon::ThreadPool>,
}

impl Ticker {
    /// Whether the current thread is part of the tick.
    fn is_current(&self) -> bool {
        self.thread == std::thread::current().id() || self.pool.current_thread_index().is_some()
    }
}

#[derive(Default)]
struct Jobs {
    ticker: Option<Ticker>,
    waiting: Vec<Slot>,
}

/// The time of a tick, see [`Saves::tick`].
pub struct TickMark<'a>(&'a Saves);

impl Drop for TickMark<'_> {
    fn drop(&mut self) {
        self.0.ticks.store(false, Ordering::Release);
    }
}

/// The snapshots of a server: when they run, and the order of their writes. A world without a
/// server has its own.
#[derive(Default)]
pub struct Saves {
    pub(crate) gate: Arc<TickGate>,
    jobs: Mutex<Jobs>,
    /// Whether a tick runs. A command that holds the gate is no tick.
    ticks: AtomicBool,
    /// Whether the log says that this tick makes a leave or an unload wait.
    late: AtomicBool,
    /// Held by each pass, so no pass sees another one half done.
    pass: Mutex<()>,
    /// Held while an entity is in the lists of two worlds or of none.
    world_change: RwLock<()>,
    /// Read by a [`Self::step`], and written by the snapshot of a save.
    steps: RwLock<()>,
    queue: Mutex<Queue>,
    /// The unloads that wait for the end of the tick. The first job of a world takes all of them in
    /// one pass, because a pass reads all entities.
    unloads: Mutex<Vec<Unload>>,
    writer: tokio::sync::Mutex<()>,
    /// The state of the save that the ticks started.
    background: AtomicU8,
    /// Whether the memory has a state since the last snapshot that no file has and that is no longer
    /// in the world.
    asked: AtomicBool,
    /// The players whose saved ride goes live now.
    joining: Mutex<Vec<Arc<Player>>>,
    /// The entities whose last write panicked, in the code of a mod or in ours. Each one stays
    /// live, and its last stored record stays saved.
    unwritable: Mutex<FxHashSet<Uuid>>,
}

/// The time in which a save runs that the ticks started.
pub struct BackgroundSave(Arc<Saves>);

const IDLE: u8 = 0;
const RUNS: u8 = 1;
/// A later save was skipped, and the log says so.
const BLOCKS: u8 = 2;

impl Drop for BackgroundSave {
    fn drop(&mut self) {
        self.0.background.store(IDLE, Ordering::Release);
    }
}

/// Runs the jobs at the end of each tick as long as it lives, and the last ones when it drops.
pub struct ServesJobs(Arc<Saves>);

impl Drop for ServesJobs {
    fn drop(&mut self) {
        let waiting = {
            let mut jobs = lock(&self.0.jobs);
            jobs.ticker = None;
            std::mem::take(&mut jobs.waiting)
        };
        if waiting.is_empty() {
            return;
        }
        let _between = self.0.gate.turn_of_save_blocking(STUCK_TICK);
        for job in &waiting {
            self.0.run(job, false, true);
        }
    }
}

impl Saves {
    /// Called on the thread of the ticker: from now on the jobs wait for [`Self::serve`].
    pub(crate) fn start_serving(self: &Arc<Self>, pool: Arc<rayon::ThreadPool>) -> ServesJobs {
        lock(&self.jobs).ticker = Some(Ticker {
            thread: std::thread::current().id(),
            pool,
        });
        ServesJobs(self.clone())
    }

    /// The point of the tick at which the waiting jobs run: nothing of the tick runs beside them.
    pub(crate) fn serve(&self) {
        let (mut waiting, parallel) = {
            let mut jobs = lock(&self.jobs);
            let Some(ticker) = &jobs.ticker else {
                return;
            };
            let parallel = ticker.pool.current_thread_index().is_some();
            (std::mem::take(&mut jobs.waiting), parallel)
        };
        self.late.store(false, Ordering::Release);
        // A handler inside a step can wait for the end of this tick, so the tick does not wait for the
        // step.
        waiting.retain(|job| !self.run(job, parallel, false));
        lock(&self.jobs).waiting.append(&mut waiting);
    }

    /// Whether this thread is part of a tick, of a call between two ticks, of a pass or of a step, or
    /// runs a Wasm guest that one of them waits for. A save would wait for its own caller.
    pub(crate) fn is_inside(&self) -> bool {
        let ticker = |jobs: &Jobs| jobs.ticker.as_ref().is_some_and(Ticker::is_current);
        INSIDE.get()
            || self.gate.is_inside()
            || self.gate.waits_for_guest()
            || ticker(&lock(&self.jobs))
    }

    /// Marks the time of a tick: no pass runs in the middle of it.
    pub(crate) fn tick(&self) -> TickMark<'_> {
        self.ticks.store(true, Ordering::Release);
        TickMark(self)
    }

    /// Runs `job` at the end of the tick, however long the tick takes, and at once when a command calls
    /// it. When no ticker runs, it waits for the call of a plugin that runs, as a save does. In the
    /// middle of a tick or of a call, a stack can be on its way between two places, or change after
    /// the job read it. `Err` when the caller is a part of the tick: the
    /// tick would wait for it, so the job does not run. The argument tells whether the job may use
    /// the simulation pool. The job fires no event, waits for nothing, and changes only the memory.
    pub(super) async fn at_tick_point<R: Send + 'static>(
        &self,
        job: impl FnOnce(bool) -> R + Send + 'static,
    ) -> Result<R, String> {
        let caller = Location::caller();
        let (job, mut result) = slot(false, job);
        let failed = |_| "The snapshot failed".to_owned();
        let mut inside = None;
        if self.queue_job(&job) {
            // A handler that a Wasm guest runs calls from another thread than the one that waits
            // for it.
            let of_handler = async {
                match self.gate.join_guest(caller).await {
                    Some(entry) => entry,
                    None => std::future::pending().await,
                }
            };
            // The tick can need a handler of the guest that waits here.
            if !self.gate.waits_for_guest()
                && let Some(guest) = guest_call::current()
            {
                guest.give_way();
            }
            let late = async {
                tokio::time::sleep(STUCK_TICK).await;
                if !self.late.swap(true, Ordering::AcqRel) {
                    warn!(
                        "The tick has not ended for {STUCK_TICK:?}. The leaves and unloads wait for its end"
                    );
                }
                std::future::pending::<std::convert::Infallible>().await
            };
            tokio::select! {
                biased;
                result = &mut result => return result.map_err(failed),
                entry = of_handler => match entry {
                    Ok(entry) => inside = Some(entry),
                    // The ticker does not run a job whose caller is gone.
                    Err(error) => if lock(&job.job).take().is_some() {
                        return Err(error.to_string());
                    },
                },
                never = late => match never {},
            }
        }
        if self.is_in_tick() {
            return if lock(&job.job).take().is_some() {
                Err(IN_TICK.to_owned())
            } else {
                result.await.map_err(failed)
            };
        }
        let goes_on = inside.is_some() || self.is_inside();
        let turn = if goes_on || lock(&self.jobs).ticker.is_some() {
            None
        } else {
            self.gate.turn_of_save(STUCK_TICK).await
        };
        self.run(&job, false, true);
        drop((turn, inside));
        result.await.map_err(failed)
    }

    /// Queues the job for the ticker. `false` when no ticker runs, or when the caller is a part of a
    /// tick or of a command.
    fn queue_job(&self, job: &Slot) -> bool {
        let mut jobs = lock(&self.jobs);
        let waits = jobs
            .ticker
            .as_ref()
            .is_some_and(|ticker| !self.gate.is_inside() && !ticker.is_current());
        if waits {
            jobs.waiting.push(job.clone());
        }
        waits
    }

    /// Whether a ticker runs, and it is in the middle of a tick.
    fn is_in_tick(&self) -> bool {
        self.ticks.load(Ordering::Acquire) && lock(&self.jobs).ticker.is_some()
    }

    /// Runs the snapshot of a save at the end of the tick, and at once when no ticker runs: in the
    /// middle of a tick, a stack can be on its way between two places. `Err` when the caller cannot
    /// wait for it. The job still runs then, unless the caller took it back.
    async fn at_tick_end<R: Send + 'static>(
        self: &Arc<Self>,
        wait: Wait,
        slot: &Slot,
        mut result: oneshot::Receiver<R>,
    ) -> Result<R, SaveError> {
        let inside = self.is_inside();
        let queued = {
            let mut jobs = lock(&self.jobs);
            if jobs.ticker.is_some() {
                jobs.waiting.push(slot.clone());
            }
            jobs.ticker.is_some()
        };
        if inside {
            return Err(if queued {
                SaveError::Later
            } else {
                SaveError::Failed
            });
        }
        // The tick, and the events of the write, can need a handler of another guest.
        if let Some(guest) = guest_call::current() {
            guest.give_way();
        }
        let start = Instant::now();
        if !queued {
            loop {
                // A step can wait for this caller or for the gate, as at the end of the tick.
                let between = self.gate.turn_of_save(STUCK_TICK).await;
                if self.run(slot, false, false) {
                    break;
                }
                drop(between);
                if wait == Wait::Short && start.elapsed() > STUCK_TICK {
                    return Err(SaveError::Failed);
                }
                tokio::time::sleep(Duration::from_millis(1)).await;
            }
        }
        let failed = |_| SaveError::Failed;
        if wait != Wait::Short {
            return result.await.map_err(failed);
        }
        let result = tokio::time::timeout(STUCK_TICK, &mut result).await;
        result.map_or(Err(SaveError::Later), |result| result.map_err(failed))
    }

    /// `false` when the job has to wait for a step.
    fn run(&self, slot: &Slot, parallel: bool, waits: bool) -> bool {
        let _steps = if !slot.is_save {
            None
        } else if waits {
            Some(self.steps.write().unwrap_or_else(PoisonError::into_inner))
        } else {
            match self.steps.try_write() {
                Ok(steps) => Some(steps),
                Err(TryLockError::Poisoned(steps)) => Some(steps.into_inner()),
                Err(TryLockError::WouldBlock) => return false,
            }
        };
        // The waiter or the ticker took it.
        let Some(job) = lock(&slot.job).take() else {
            return true;
        };
        let _inside = InsideMark::set();
        let _pass = lock(&self.pass);
        if catch_unwind(AssertUnwindSafe(|| job(parallel))).is_err() {
            error!("A snapshot panicked, so its save failed");
            self.asked.store(true, Ordering::Release);
        }
        true
    }

    /// Runs `f` between two passes, on this thread.
    pub(crate) fn between_passes<R>(&self, f: impl FnOnce() -> R) -> R {
        let _inside = InsideMark::set();
        let _pass = lock(&self.pass);
        f()
    }

    /// Runs `f` once when no save writes its files and no snapshot waits for its write.
    pub(super) async fn between_saves<R>(&self, f: impl FnOnce() -> R) -> R {
        let mut f = Some(f);
        loop {
            // In the order of the calls: the write of a snapshot that waits comes first next time.
            let _writer = self.writer.lock().await;
            let result = self.between_passes(|| {
                let is_idle = lock(&self.queue).is_empty();
                is_idle.then(|| f.take().map(|f| f())).flatten()
            });
            if let Some(result) = result {
                return result;
            }
        }
    }

    /// Runs `f`, which moves an item between a player and the world outside the tick: a snapshot
    /// sees all of it or nothing. It can fire events.
    pub(crate) fn step<R>(&self, f: impl FnOnce() -> R) -> R {
        if INSIDE.get() {
            return f();
        }
        let _step = self.steps.read().unwrap_or_else(PoisonError::into_inner);
        let _inside = InsideMark::set();
        f()
    }

    /// Runs `f`, which takes an entity from the list of one world to the list of another one. The
    /// tracking events of `f` fire after the lock: a handler can save.
    pub(crate) fn change_world<R>(&self, f: impl FnOnce() -> R) -> R {
        let _deferral = Deferral::start();
        let _change = self
            .world_change
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        f()
    }

    /// Notes that the saved ride of the player goes live now, until [`Self::ride_joined`].
    pub(crate) fn ride_joins(&self, player: &Arc<Player>) {
        lock(&self.joining).push(player.clone());
    }

    pub(crate) fn ride_joined(&self, player: &Arc<Player>) {
        let mut joining = lock(&self.joining);
        if let Some(index) = joining.iter().position(|other| Arc::ptr_eq(other, player)) {
            joining.swap_remove(index);
        }
    }

    /// Whether a player that left, an unloaded chunk or a part of a failed save waits for a save.
    pub(crate) fn is_asked(&self) -> bool {
        self.asked.load(Ordering::Acquire)
    }

    /// Starts a save in the background. `None` while the last one is not written: the snapshots of a
    /// disk that is slower than the timer would fill the memory.
    pub(crate) fn start_background(self: &Arc<Self>) -> Option<BackgroundSave> {
        let (acquire, relaxed) = (Ordering::AcqRel, Ordering::Acquire);
        let state = &self.background;
        state
            .compare_exchange(IDLE, RUNS, acquire, relaxed)
            .is_ok()
            .then(|| BackgroundSave(self.clone()))
    }

    /// Logs once that a running save makes the autosaves wait.
    pub(crate) fn note_skipped(&self) {
        let (acquire, relaxed) = (Ordering::AcqRel, Ordering::Acquire);
        let state = &self.background;
        if state
            .compare_exchange(RUNS, BLOCKS, acquire, relaxed)
            .is_ok()
        {
            warn!("The last autosave is not written yet. The next ones are skipped until it is");
        }
    }

    /// Takes a snapshot at the end of the tick and waits for its write.
    pub(crate) async fn save(self: &Arc<Self>, request: Request, wait: Wait) -> Outcome {
        let saves = self.clone();
        let (slot, write) = slot(true, move |parallel| {
            if wait == Wait::Background && request.is_held() {
                return None;
            }
            let snapshot = saves.capture(&request, parallel);
            Some(saves.write(&request.runtime, snapshot))
        });
        match self.at_tick_end(wait, &slot, write).await {
            Ok(None) => Outcome::default(),
            Ok(Some(write)) => write.await.unwrap_or_else(|_| Outcome::failed()),
            Err(SaveError::Failed) => Outcome::failed(),
            Err(SaveError::Later) => Outcome::of_error(LATER),
        }
    }

    /// `PlayerList.remove` for the ride of a player that leaves: the ride leaves the world and goes
    /// into the state of the player in one step. Returns its entities, and the ones that a live copy
    /// replaced: they are out of the world. `None` when the player has no ride of its own, or when
    /// its file cannot hold it: the ride is in the world then.
    pub(crate) async fn take_ride(
        self: &Arc<Self>,
        server: &Arc<Server>,
        player: &Arc<Player>,
    ) -> Option<Vec<Arc<dyn EntityBase>>> {
        let (saves, server, leaving) = (self.clone(), server.clone(), player.clone());
        let take = move |_| {
            let storage = server_storage(&server);
            let mut replaced = Vec::new();
            for _ in 0..CLAIM_TRIES {
                let forest = saves.forest_of_ride(&server, &leaving);
                let id = leaving.gameprofile.id;
                let Some(ride) = forest.ride_of(&leaving).filter(|ride| {
                    !forest.is_ride_moving(ride) && forest.place(ride, storage) == Place::File(id)
                }) else {
                    break;
                };
                let members = forest.members(ride);
                // Before the copy: a mod or a handler can hold the chest of a boat.
                for member in &members {
                    member.close_container();
                }
                // Before the claim: the ride stays in the world when the player cannot be written.
                let part = forest.player_part(&leaving, storage);
                saves.note_unwritable(false, &forest);
                if part.data.is_none() || forest.is_ride_unwritable(ride) {
                    for member in &members {
                        member.open_container();
                    }
                    break;
                }
                let claimed = claim(members.clone(), RemovalReason::UnloadedWithPlayer);
                if claimed.len() == members.len() {
                    leaving.keep_ride(part.root_vehicle);
                    replaced.extend(claimed);
                    return replaced;
                }
                // Something removed one of them since the read.
                replaced.extend(return_to_world(&claimed));
            }
            replaced
        };
        let taken = self.at_tick_point(take).await.ok()?;
        (!taken.is_empty()).then_some(taken)
    }

    /// `PlayerList.remove` for a player that is out of the world: at the end of the tick, its state
    /// starts to wait for the next save, and a join before it takes the state from here.
    pub(crate) async fn park(
        self: &Arc<Self>,
        server: &Arc<Server>,
        player: &Arc<Player>,
    ) -> Result<(), String> {
        self.asked.store(true, Ordering::Release);
        let (saves, server, player) = (self.clone(), server.clone(), player.clone());
        self.at_tick_point(move |_| saves.park_in_pass(&server, &player))
            .await
            // Inside a tick, the next save finds the player.
            .unwrap_or(Ok(()))
    }

    /// Before a join: a leave that could not keep the state of the player tries again, because the
    /// join must not get an older one. `Err` when the state still cannot be written.
    pub(crate) async fn settle(
        self: &Arc<Self>,
        server: &Arc<Server>,
        id: &Uuid,
    ) -> Result<(), String> {
        let parting = server.player_data_storage.parting();
        match parting.iter().find(|player| player.gameprofile.id == *id) {
            Some(player) => self.park(server, player).await,
            None => Ok(()),
        }
    }

    /// The pass of [`Self::park`]. It does nothing when a save has parked the player already.
    fn park_in_pass(&self, server: &Server, player: &Arc<Player>) -> Result<(), String> {
        if !server.player_data_storage.is_parting(player) {
            return Ok(());
        }
        player.freeze();
        let storage = server_storage(server);
        let PlayerPart {
            data,
            root_vehicle,
            ride,
            ..
        } = self
            .forest_of_ride(server, player)
            .player_part(player, storage);
        // The last state stays.
        let mut data = data.ok_or(UNWRITABLE_PLAYER)?;
        if let Some(root_vehicle) = root_vehicle {
            data.put_compound("RootVehicle", root_vehicle);
        }
        let left = LeftPlayer::new(player.clone(), data, ride, copy_advancements(player));
        server.player_data_storage.park(left);
        self.asked.store(true, Ordering::Release);
        Ok(())
    }

    /// Takes the entities of the chunks out of the world, and returns them once the chunks in memory
    /// hold their records. The entities of a chunk whose stored data does not load stay live.
    /// A ride with a player stays, as `PersistentEntitySectionManager` stores only what
    /// `shouldBeSaved` takes, and so does one with an entity that changes its world: the next save
    /// writes what is live then.
    pub(crate) async fn unload(
        self: &Arc<Self>,
        world: &Arc<World>,
        chunks: FxHashSet<Vector2<i32>>,
    ) -> Vec<Arc<dyn EntityBase>> {
        let (done, unloaded) = oneshot::channel();
        lock(&self.unloads).push(Unload {
            world: key(world),
            chunks,
            done,
        });
        let runtime = tokio::runtime::Handle::current();
        let (saves, world) = (self.clone(), world.clone());
        let pass = self
            .at_tick_point(move |parallel| {
                let waiting: Vec<_> = lock(&saves.unloads)
                    .extract_if(.., |unload| unload.world == key(&world))
                    .collect();
                if waiting.is_empty() {
                    return;
                }
                let chunks = waiting.iter().flat_map(|unload| &unload.chunks);
                let chunks: FxHashSet<_> = chunks.copied().collect();
                let unloaded = saves.take_chunks(&runtime, &world, &chunks, parallel);
                runtime.spawn(async move { saves.finish_unload(unloaded, waiting).await });
            })
            .await;
        match pass {
            Ok(()) => unloaded.await.unwrap_or_default(),
            Err(_) => Vec::new(),
        }
    }

    /// The pass of [`Self::unload`].
    fn take_chunks(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        world: &Arc<World>,
        chunks: &FxHashSet<Vector2<i32>>,
        parallel: bool,
    ) -> Unloaded {
        let (mut tries, mut replaced) = (CLAIM_TRIES, Vec::new());
        loop {
            let worlds = [world.clone()];
            let online: Vec<_> = world.players.load().iter().cloned().collect();
            let mut part = WorldPart::new(world.clone(), PartKind::Unload);
            let forest = self.forest(&worlds, &online);
            // Something removes an entity in each try: all stay live, and a later unload of
            // the chunk takes them.
            let leaves = |ride: &Ride| {
                tries > 0
                    && chunks.contains(&forest.nodes[ride.root].chunk)
                    && ride.players.is_empty()
                    && forest.nodes[ride.root].parent.is_none()
                    && !forest.is_ride_moving(ride)
                    && !forest.is_ride_unwritable(ride)
            };
            let mut rides: Vec<_> = forest.rides.iter().filter(|ride| leaves(ride)).collect();
            // Before the copy, as for the ride of a player that leaves.
            for ride in &rides {
                for member in forest.members(ride) {
                    member.close_container();
                }
            }
            let written = map(parallel, &rides, |ride| forest.records(ride.root));
            part.records = chunks
                .iter()
                .map(|pos| (*pos, (true, Vec::new())))
                .collect();
            for (ride, written) in rides.iter().zip(written) {
                if leaves(ride)
                    && let Some((_, records)) = part.records.get_mut(&forest.nodes[ride.root].chunk)
                {
                    records.extend(written);
                }
            }
            self.note_unwritable(false, &forest);
            rides.retain(|ride| {
                let is_leaving = leaves(ride);
                if !is_leaving {
                    for member in forest.members(ride) {
                        member.open_container();
                    }
                }
                is_leaving
            });
            // As `Entity.setRemoved` in the same step as the record: nothing else removes an
            // entity that waits in its chunk.
            let members: Vec<_> = rides.iter().flat_map(|ride| forest.members(ride)).collect();
            let claimed = claim(members.clone(), RemovalReason::UnloadedToChunk);
            if claimed.len() < members.len() {
                // Something removed one of them since the read.
                replaced.extend(return_to_world(&claimed));
                tries -= 1;
                continue;
            }
            part.unread.collect(&part.records, |_| false);
            let placed: Vec<_> = rides
                .iter()
                .flat_map(|ride| {
                    let chunk = forest.nodes[ride.root].chunk;
                    ride.members.iter().map(move |_| chunk)
                })
                .zip(claimed)
                .collect();
            let snapshot = Snapshot {
                worlds: vec![part],
                unwritable: forest.unwritable_places(&worlds),
                ..Snapshot::default()
            };
            if !placed.is_empty() {
                self.asked.store(true, Ordering::Release);
            }
            return Unloaded {
                placed,
                replaced,
                write: self.write(runtime, snapshot),
            };
        }
    }

    /// Waits until the chunks have the records, and gives each unload the entities of its chunks.
    async fn finish_unload(&self, unloaded: Unloaded, waiting: Vec<Unload>) {
        let Unloaded {
            placed,
            replaced,
            write,
        } = unloaded;
        let refused: Option<FxHashSet<_>> = write.await.ok().map(|outcome| {
            let worlds = outcome.worlds.into_iter();
            worlds.flat_map(|world| world.refused).collect()
        });
        // Without an answer no chunk is known to hold its records.
        let (stay, mut placed): (Vec<_>, Vec<_>) = placed.into_iter().partition(|(chunk, _)| {
            refused
                .as_ref()
                .is_none_or(|refused| refused.contains(chunk))
        });
        let mut rest = replaced;
        rest.extend(self.between_passes(|| return_to_world(&entities(stay))));
        for unload in waiting {
            let of_unload = placed.extract_if(.., |(chunk, _)| unload.chunks.contains(chunk));
            rest.extend(of_unload.map(|(_, entity)| entity));
            // The next one takes over what nobody waits for: the entities must leave the lists.
            if let Err(unsent) = unload.done.send(std::mem::take(&mut rest)) {
                rest = unsent;
            }
        }
    }

    /// Takes the last snapshot of the server with this world, and the world out of the server. Both
    /// are one step, so nothing ticks the world after the snapshot. The world comes back when the
    /// save fails.
    pub(crate) async fn close_world(
        self: &Arc<Self>,
        server: &Arc<Server>,
        world: &Arc<World>,
    ) -> Result<(), String> {
        let (saves, server, world_) = (self.clone(), server.clone(), world.clone());
        let (slot, write) = slot(true, move |parallel| {
            // The door first: a player that comes later is refused, and this look finds the others.
            let mut closing = Closing::start(&server, &world_);
            let players = world_.arriving.load(Ordering::SeqCst)
                + world_.players.load().len()
                + world_.players_in_credits.load().len();
            if players > 0 {
                return Err(format!("{players} players are still in this world"));
            }
            if server.is_saving_off() {
                return Err(HELD.to_owned());
            }
            if !server
                .worlds
                .load()
                .iter()
                .any(|other| Arc::ptr_eq(other, &world_))
            {
                return Err("It is unloaded already".to_owned());
            }
            // After the checks: a world that stays open loses no stack and no ride of a join.
            world_.set_entities_refused(true);
            let request = Request::of_server(&server);
            // Before the world leaves the server: a panic changes nothing.
            let snapshot = saves.capture(&request, parallel);
            closing.index = server.take_out(&world_);
            Ok((closing, saves.write(&request.runtime, snapshot)))
        });
        let (mut closing, write) = match self.at_tick_end(Wait::Short, &slot, write).await {
            Ok(taken) => taken?,
            Err(SaveError::Later) if lock(&slot.job).take().is_some() => {
                return Err(IN_TICK.to_owned());
            }
            Err(_) => return Err(FAILED.to_owned()),
        };
        let outcome = write.await.unwrap_or_else(|_| Outcome::failed());
        outcome.world(world)?;
        closing.is_saved = true;
        Ok(())
    }

    /// Queues the snapshot. The writes run in the order of the snapshots.
    fn write(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        snapshot: Snapshot,
    ) -> oneshot::Receiver<Outcome> {
        let (done, outcome) = oneshot::channel();
        lock(&self.queue).push_back((snapshot, done));
        let saves = self.clone();
        runtime.spawn(async move {
            let writer = saves.writer.lock().await;
            let next = lock(&saves.queue).pop_front();
            let Some((mut snapshot, done)) = next else {
                return;
            };
            let players = snapshot.saved_players.take();
            let is_save = snapshot.is_save;
            let written = AssertUnwindSafe(snapshot.write()).catch_unwind().await;
            let outcome = written.unwrap_or_else(|_| {
                error!("The write of a snapshot panicked");
                Outcome::failed()
            });
            if outcome.retried().is_err() {
                saves.asked.store(true, Ordering::Release);
            }
            let events = players.map(|players| players.finish(&outcome));
            drop(writer);
            // A handler can save, so nothing is held.
            if let Some((server, players)) = events {
                for player in &players {
                    server.player_data_storage.fire_save_to_file(player);
                }
            }
            if let Err(outcome) = done.send(outcome)
                && is_save
                && let Err(err) = outcome.result()
            {
                error!("A save failed: {err}");
            }
        });
        outcome
    }

    #[cfg(test)]
    pub(crate) fn runs_background(&self) -> bool {
        self.background.load(Ordering::Acquire) != IDLE
    }

    #[cfg(test)]
    pub(crate) fn has_waiting_job(&self) -> bool {
        let jobs = lock(&self.jobs);
        jobs.waiting.iter().any(|job| lock(&job.job).is_some())
    }

    /// How many unloads wait for the end of the tick.
    #[cfg(test)]
    pub(crate) fn waiting_unloads(&self) -> usize {
        lock(&self.unloads).len()
    }

    #[cfg(test)]
    pub(crate) fn queued_writes(&self) -> usize {
        lock(&self.queue).len()
    }

    /// Holds back all writes until the guard drops.
    #[cfg(test)]
    pub(crate) async fn hold_writes(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.writer.lock().await
    }

    /// The snapshot of a save. The players and the worlds are the ones of this moment.
    fn capture(&self, request: &Request, parallel: bool) -> Snapshot {
        let worlds = request.worlds();
        if let Some(server) = &request.server {
            for player in server.player_data_storage.parting() {
                // After an error the player is written as a live one, which reports it.
                let _ = self.park_in_pass(server, &player);
            }
        }
        let (mut players, left) = request.players();
        // The file of a player that still joins stays. A join can end during the pass, so the pass
        // asks once.
        players.retain(|player| {
            let server = request.server.as_ref();
            player.client.has_joined()
                || server.is_some_and(|server| server.player_data_storage.is_parting(player))
        });
        // Before the read: an activation that the read misses keeps its records.
        let parts = worlds
            .iter()
            .map(|world| (key(world), WorldPart::new(world.clone(), PartKind::All)))
            .collect();
        let forest = self.forest(&worlds, &players);
        let storage = request.server.as_deref().and_then(server_storage);
        let mut snapshot = forest.snapshot(storage, parts, &players, &left, parallel);
        self.note_unwritable(true, &forest);
        snapshot.unwritable = forest.unwritable_places(&worlds);
        snapshot.take_rest(request.server.as_ref(), players, left, parallel);
        self.asked.store(false, Ordering::Release);
        snapshot
    }

    /// Reads the live entities of the worlds, and the place of each one in exactly one ride.
    fn forest(&self, worlds: &[Arc<World>], online: &[Arc<Player>]) -> Forest {
        // Before the lists: an activation adds its entities before it sets the flag.
        let live = worlds
            .iter()
            .map(|world| (key(world), world.live_entity_chunks()))
            .collect();
        // A saved ride that goes live is in the player data until the join ends. The first read
        // finds a join that ends before the read of the lists, the second one a later start.
        let mut saved = SavedRides::default();
        let players: Vec<_> = online
            .iter()
            .chain(lock(&self.joining).iter())
            .cloned()
            .collect();
        saved.read(&players);
        let lists: Vec<_> = {
            let _change = self
                .world_change
                .write()
                .unwrap_or_else(PoisonError::into_inner);
            worlds
                .iter()
                .map(|world| {
                    let players = world.players.load_full();
                    (key(world), world.entities.load_full(), players)
                })
                .collect()
        };
        saved.read(&lock(&self.joining));

        let mut forest = Forest::new(online, live, saved, &lock(&self.unwritable));
        let mut moving = Vec::new();
        let mut listed = FxHashSet::default();
        for (world, entities, players) in lists {
            for player in players.iter() {
                listed.insert(player_key(player));
                forest.nodes.push(Node::of_player(world, player));
            }
            for entity in entities.iter() {
                let node = Node::of_entity(world, entity.clone());
                if forest.saved.entities.contains_key(&node.uuid) {
                    continue;
                }
                match entity.get_entity().removal_reason.load() {
                    None => forest.nodes.push(node),
                    Some(RemovalReason::ChangedDimension) => moving.push(node),
                    Some(_) => {}
                }
            }
        }
        for player in online {
            if listed.insert(player_key(player)) {
                let world = key(&player.world());
                forest.nodes.push(Node::of_player(world, player));
            }
        }
        // An entity on its way to another world is in its old one until the new one has it.
        for mut node in moving {
            if !forest.nodes.iter().any(|other| other.uuid == node.uuid) {
                node.moving = true;
                forest.nodes.push(node);
            }
        }
        forest.link();
        forest
    }

    /// The player and the ride below it, without the other entities of the worlds.
    fn forest_of_ride(&self, server: &Server, player: &Arc<Player>) -> Forest {
        let _change = self
            .world_change
            .write()
            .unwrap_or_else(PoisonError::into_inner);
        let mut saved = SavedRides::default();
        saved.read(std::slice::from_ref(player));
        let live = FxHashMap::default();
        let written = std::slice::from_ref(player);
        let mut forest = Forest::new(written, live, saved, &lock(&self.unwritable));
        let players = server.players.load();
        let mut open: Vec<Arc<dyn EntityBase>> = vec![player.clone()];
        let mut seen = FxHashSet::default();
        while let Some(entity) = open.pop() {
            let base = entity.get_entity();
            if !seen.insert(base.entity_id) {
                continue;
            }
            open.extend(base.get_vehicle());
            open.extend(lock(&base.passengers).iter().cloned());
            let world = key(&base.world.load_full());
            let reason = base.removal_reason.load();
            let mut others = players.iter().chain([player]);
            if let Some(player) = others.find(|other| other.entity_id() == base.entity_id) {
                forest.nodes.push(Node::of_player(world, player));
            } else if entity.get_player().is_some()
                || matches!(reason, None | Some(RemovalReason::ChangedDimension))
            {
                let mut node = Node::of_entity(world, entity.clone());
                // An unknown player keeps the ride in the world too.
                node.moving = reason.is_some() || entity.get_player().is_some();
                forest.nodes.push(node);
            }
        }
        forest.link();
        forest
    }

    /// Remembers which entities this pass could not write.
    fn note_unwritable(&self, all: bool, forest: &Forest) {
        let mut unwritable = lock(&self.unwritable);
        for (&uuid, &written) in lock(&forest.tried).iter() {
            if written {
                unwritable.remove(&uuid);
            } else {
                unwritable.insert(uuid);
            }
        }
        if all && !unwritable.is_empty() {
            let live: FxHashSet<_> = forest.nodes.iter().map(|node| node.uuid).collect();
            unwritable.retain(|uuid| live.contains(uuid));
        }
    }
}

/// Why the caller of a save has no result.
enum SaveError {
    Failed,
    /// The snapshot is still queued.
    Later,
}

const LATER: &str = "The caller is part of a tick, so the save runs at the end of the tick. The log has its result if it fails";
/// The reason for a refused unload.
pub const HELD: &str =
    "/save-off holds the files. Unload it after /save-on: its last save writes all files";
pub const IN_TICK: &str =
    "The tick waits for the caller, so the world cannot close. Unload it from a task of its own";
const FAILED: &str = "The save failed";
const UNWRITABLE_PLAYER: &str = "the player cannot be written";

fn slot<R: Send + 'static>(
    is_save: bool,
    job: impl FnOnce(bool) -> R + Send + 'static,
) -> (Slot, oneshot::Receiver<R>) {
    let (done, result) = oneshot::channel();
    let job: Job = Box::new(move |parallel| {
        let _ = done.send(job(parallel));
    });
    let job = Arc::new(Mutex::new(Some(job)));
    (Slot { job, is_save }, result)
}

/// A world that no player and no entity enters and that can be out of the server. When it drops
/// without the data of the world on the disk, the world is back.
struct Closing {
    server: Arc<Server>,
    world: Arc<World>,
    /// The place of the world in the list of the server that it left.
    index: Option<usize>,
    is_saved: bool,
}

impl Closing {
    fn start(server: &Arc<Server>, world: &Arc<World>) -> Self {
        world.set_door_closed(true);
        Self {
            server: server.clone(),
            world: world.clone(),
            index: None,
            is_saved: false,
        }
    }
}

impl Drop for Closing {
    fn drop(&mut self) {
        if self.is_saved {
            return;
        }
        if let Some(index) = self.index {
            self.server.put_back(index, &self.world);
        }
        self.world.set_entities_refused(false);
        self.world.set_door_closed(false);
    }
}

/// What a save writes: all worlds and players of a server, or one world without a server.
pub struct Request {
    server: Option<Arc<Server>>,
    world: Option<Arc<World>>,
    runtime: tokio::runtime::Handle,
}

impl Request {
    /// Everything, as `MinecraftServer.saveEverything`.
    pub(crate) fn of_server(server: &Arc<Server>) -> Self {
        Self {
            server: Some(server.clone()),
            world: None,
            runtime: server.runtime.clone(),
        }
    }

    /// Everything of the server of `world`: an entity can come from another one.
    pub(crate) fn of_world(world: &Arc<World>) -> Self {
        let server = world.server.upgrade();
        let runtime = server.as_ref().map(|server| server.runtime.clone());
        Self {
            server,
            world: Some(world.clone()),
            runtime: runtime.unwrap_or_else(tokio::runtime::Handle::current),
        }
    }

    fn worlds(&self) -> Vec<Arc<World>> {
        let server = self.server.as_ref();
        let mut worlds = server.map_or_else(Vec::new, |server| server.worlds.load().to_vec());
        if let Some(world) = &self.world
            && !worlds.iter().any(|other| Arc::ptr_eq(other, world))
        {
            worlds.push(world.clone());
        }
        worlds
    }

    fn is_held(&self) -> bool {
        self.server
            .as_ref()
            .is_some_and(|server| server.is_saving_off())
    }

    /// The players whose state is live, and the states that wait since a leave.
    fn players(&self) -> (Vec<Arc<Player>>, Vec<LeftState>) {
        self.server.as_ref().map_or_else(
            || {
                let players = self.world.iter().flat_map(|w| w.players.load().to_vec());
                (players.collect(), Vec::new())
            },
            |server| server.player_data_storage.players_of_save(server),
        )
    }
}

fn server_storage(server: &Server) -> Storage<'_> {
    let data = &server.player_data_storage;
    data.storage()
        .is_save_enabled()
        .then(|| (data.storage(), data.file_rides()))
}

fn can_save(storage: Storage<'_>, player: &Player) -> bool {
    storage.is_some() && player.client.should_persist_player_data()
}

fn copy_advancements(player: &Player) -> Result<Option<AdvancementsCopy>, String> {
    guarded("advancements", || {
        Ok(lock(&player.advancements).copy_for_save())
    })
}

fn entities(placed: Vec<(Vector2<i32>, Arc<dyn EntityBase>)>) -> Vec<Arc<dyn EntityBase>> {
    placed.into_iter().map(|(_, entity)| entity).collect()
}

fn map<T: Sync, R: Send>(parallel: bool, items: &[T], f: impl Fn(&T) -> R + Sync + Send) -> Vec<R> {
    if parallel {
        items.par_iter().map(f).collect()
    } else {
        items.iter().map(f).collect()
    }
}

/// Where the saved copy of an entity is.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum Place {
    /// The chunk of a world, which its address names.
    Chunk(usize, Vector2<i32>),
    /// The file of a player.
    File(Uuid),
}

/// The world and the chunk of each entity that cannot be written, and its inactive passengers.
type Unwritable = FxHashMap<Uuid, (Arc<World>, Vector2<i32>, Vec<NbtTag>)>;

/// The rides of joining players that the player data holds.
#[derive(Default)]
struct SavedRides {
    data: FxHashMap<Uuid, NbtCompound>,
    /// The entities of these rides, each with its player.
    entities: FxHashMap<Uuid, Uuid>,
}

impl SavedRides {
    fn read(&mut self, players: &[Arc<Player>]) {
        for player in players {
            let id = player.gameprofile.id;
            if self.data.contains_key(&id) {
                continue;
            }
            if let Some(ride) = player.kept_ride() {
                let entities = ride_uuids(&ride);
                self.entities
                    .extend(entities.into_iter().map(|entity| (entity, id)));
                self.data.insert(id, ride);
            }
        }
    }
}

/// The UUIDs of the entities in the `RootVehicle` tag of a player, the root with its passengers.
pub fn ride_uuids(root_vehicle: &NbtCompound) -> Vec<Uuid> {
    let mut uuids = Vec::new();
    if let Some(root) = root_vehicle.get_compound("Entity") {
        entity_record_uuids(root, &mut uuids);
    }
    uuids
}

struct Node {
    entity: Arc<dyn EntityBase>,
    player: Option<Arc<Player>>,
    uuid: Uuid,
    world: usize,
    chunk: Vector2<i32>,
    /// On its way to another world, which has it next.
    moving: bool,
    parent: Option<usize>,
    children: Vec<usize>,
}

impl Node {
    fn of_entity(world: usize, entity: Arc<dyn EntityBase>) -> Self {
        let base = entity.get_entity();
        Self {
            uuid: base.entity_uuid,
            world,
            chunk: base.chunk_pos.load(),
            player: None,
            moving: false,
            parent: None,
            children: Vec::new(),
            entity,
        }
    }

    fn of_player(world: usize, player: &Arc<Player>) -> Self {
        Self {
            player: Some(player.clone()),
            ..Self::of_entity(world, player.clone())
        }
    }
}

struct Ride {
    root: usize,
    /// The root and its passengers, without the players and what rides them.
    members: Vec<usize>,
    players: Vec<usize>,
}

/// The rides as one read of each `vehicle` link gives them. A link that changes during the read
/// moves an entity between two rides, never into two or out of all.
struct Forest {
    nodes: Vec<Node>,
    rides: Vec<Ride>,
    /// The node and the ride of each player.
    players: FxHashMap<usize, (usize, Option<usize>)>,
    /// The players that this pass writes.
    written: FxHashSet<usize>,
    live: FxHashMap<usize, FxHashSet<Vector2<i32>>>,
    saved: SavedRides,
    /// The entities that the last pass could not write.
    unwritable: FxHashSet<Uuid>,
    /// The ones of `unwritable` that write again now, and the ones that newly do not.
    tried: Mutex<FxHashMap<Uuid, bool>>,
}

impl Forest {
    fn new(
        written: &[Arc<Player>],
        live: FxHashMap<usize, FxHashSet<Vector2<i32>>>,
        saved: SavedRides,
        unwritable: &FxHashSet<Uuid>,
    ) -> Self {
        Self {
            nodes: Vec::new(),
            rides: Vec::new(),
            players: FxHashMap::default(),
            written: written.iter().map(player_key).collect(),
            live,
            saved,
            unwritable: unwritable.clone(),
            tried: Mutex::default(),
        }
    }

    /// The players and the entities, each in one place.
    fn snapshot(
        &self,
        storage: Storage<'_>,
        mut parts: FxHashMap<usize, WorldPart>,
        players: &[Arc<Player>],
        left: &[LeftState],
        parallel: bool,
    ) -> Snapshot {
        loop {
            let in_chunks = self.unwritable_player_rides();
            let snapshot = self.build(storage, parts, players, left, parallel);
            // An entity of a ride did not write, so the ride belongs to its chunk.
            if self.unwritable_player_rides() == in_chunks {
                return snapshot;
            }
            let worlds = snapshot.worlds.into_iter();
            let worlds = worlds.map(|part| (key(&part.world), part.cleared()));
            parts = worlds.collect();
        }
    }

    fn build(
        &self,
        storage: Storage<'_>,
        mut worlds: FxHashMap<usize, WorldPart>,
        players: &[Arc<Player>],
        left: &[LeftState],
        parallel: bool,
    ) -> Snapshot {
        let places: Vec<_> = self
            .rides
            .iter()
            .map(|ride| self.place(ride, storage))
            .collect();
        for (&world, part) in &mut worlds {
            let live = self.live.get(&world);
            let is_live = |pos: &Vector2<i32>| live.is_some_and(|live| live.contains(pos));
            let of_world = places.iter().filter_map(|place| match place {
                Place::Chunk(other, pos) if *other == world => Some(*pos),
                _ => None,
            });
            let dormant = part.world.level.entity_chunks_with_snapshot();
            let unread = part.world.unread_entity_places().into_iter();
            let positions = of_world
                .chain(live.into_iter().flatten().copied())
                .chain(dormant)
                .chain(unread.map(|(pos, _)| pos));
            let positions = positions.map(|pos| (pos, (is_live(&pos), Vec::new())));
            part.records = positions.collect();
        }
        let rides: Vec<_> = self
            .rides
            .iter()
            .zip(&places)
            .filter_map(|(ride, place)| match *place {
                Place::Chunk(world, pos) => Some((ride, world, pos)),
                Place::File(_) => None,
            })
            .collect();
        let of_rides = map(parallel, &rides, |(ride, ..)| self.records(ride.root));
        for ((_, world, pos), of_ride) in rides.iter().zip(of_rides) {
            if let Some((_, records)) = worlds
                .get_mut(world)
                .and_then(|part| part.records.get_mut(pos))
            {
                records.extend(of_ride);
            }
        }

        let mut seen = FxHashSet::default();
        let players: Vec<_> = players
            .iter()
            .filter(|player| can_save(storage, player) && seen.insert(player.gameprofile.id))
            .collect();
        let left: Vec<_> = left
            .iter()
            .filter(|left| storage.is_some() && seen.insert(left.player.gameprofile.id))
            .collect();
        // After the records: a vehicle that is destroyed meanwhile left its passengers in one of
        // both.
        for part in worlds.values_mut() {
            part.unread
                .collect(&part.records, |player| seen.contains(player));
        }
        let mut parts = map(parallel, &players, |player| {
            self.player_part(player, storage)
        });
        parts.extend(left.into_iter().map(|left| PlayerPart::of_left(left)));
        Snapshot {
            players: parts,
            storage: storage.map(|(storage, rides)| (storage.clone(), rides.clone())),
            worlds: worlds.into_values().collect(),
            is_save: true,
            ..Snapshot::default()
        }
    }

    fn link(&mut self) {
        let index: FxHashMap<i32, usize> = self
            .nodes
            .iter()
            .enumerate()
            .map(|(index, node)| (node.entity.get_entity().entity_id, index))
            .collect();
        for node in &mut self.nodes {
            let vehicle = node.entity.get_entity().get_vehicle();
            // A vehicle that is not in a world holds no passenger.
            node.parent =
                vehicle.and_then(|vehicle| index.get(&vehicle.get_entity().entity_id).copied());
        }
        // Two links read at different times can form a circle.
        for start in 0..self.nodes.len() {
            let (mut at, mut steps) = (start, 0);
            while let Some(parent) = self.nodes[at].parent {
                steps += 1;
                if parent == start || steps > self.nodes.len() {
                    self.nodes[at].parent = None;
                    break;
                }
                at = parent;
            }
        }
        for child in 0..self.nodes.len() {
            if let Some(parent) = self.nodes[child].parent {
                self.nodes[parent].children.push(child);
            }
        }
        for vehicle in 0..self.nodes.len() {
            if self.nodes[vehicle].children.len() > 1 {
                self.sort_passengers(vehicle);
            }
        }
        self.rides = (0..self.nodes.len())
            .filter(|&root| self.is_root(root))
            .map(|root| self.ride(root))
            .collect();
        for (index, node) in self.nodes.iter().enumerate() {
            if let Some(player) = &node.player {
                self.players.insert(player_key(player), (index, None));
            }
        }
        for (index, ride) in self.rides.iter().enumerate() {
            let player = self.only_player(ride).map(player_key);
            if let Some((_, ride)) = player.and_then(|player| self.players.get_mut(&player)) {
                *ride = Some(index);
            }
        }
    }

    /// The seats follow the order of the passengers.
    fn sort_passengers(&mut self, vehicle: usize) {
        let mut children = std::mem::take(&mut self.nodes[vehicle].children);
        let order: Vec<i32> = lock(&self.nodes[vehicle].entity.get_entity().passengers)
            .iter()
            .map(|passenger| passenger.get_entity().entity_id)
            .collect();
        children.sort_by_key(|&child| {
            let id = self.nodes[child].entity.get_entity().entity_id;
            order
                .iter()
                .position(|&other| other == id)
                .unwrap_or(usize::MAX)
        });
        self.nodes[vehicle].children = children;
    }

    /// An entity on a player has its own record: the player does not take it along.
    fn is_root(&self, index: usize) -> bool {
        let node = &self.nodes[index];
        node.player.is_none()
            && node
                .parent
                .is_none_or(|parent| self.nodes[parent].player.is_some())
    }

    fn ride(&self, root: usize) -> Ride {
        let (mut members, mut players) = (Vec::new(), Vec::new());
        let mut open = vec![(root, true)];
        while let Some((index, member)) = open.pop() {
            let node = &self.nodes[index];
            let member = member && node.player.is_none();
            if member {
                members.push(index);
            } else if node.player.is_some() {
                players.push(index);
            }
            open.extend(node.children.iter().map(|&child| (child, member)));
        }
        Ride {
            root,
            members,
            players,
        }
    }

    /// `Entity.hasExactlyOnePlayerPassenger`.
    fn only_player(&self, ride: &Ride) -> Option<&Arc<Player>> {
        match ride.players[..] {
            [player] => self.nodes[player].player.as_ref(),
            _ => None,
        }
    }

    fn ride_of(&self, player: &Arc<Player>) -> Option<&Ride> {
        let (_, ride) = self.players.get(&player_key(player))?;
        ride.map(|ride| &self.rides[ride])
    }

    /// The chunk where each entity is that cannot be written.
    fn unwritable_places(&self, worlds: &[Arc<World>]) -> Unwritable {
        if self.unwritable.is_empty() && lock(&self.tried).is_empty() {
            return Unwritable::default();
        }
        let tried = lock(&self.tried);
        let fails = |uuid: &Uuid| {
            let written = tried.get(uuid).copied();
            !written.unwrap_or_else(|| !self.unwritable.contains(uuid))
        };
        self.nodes
            .iter()
            .filter(|node| node.player.is_none() && fails(&node.uuid))
            .filter_map(|node| {
                let world = worlds.iter().find(|world| key(world) == node.world)?;
                let mut unread = Vec::new();
                node.entity
                    .get_entity()
                    .write_unread_passengers(&mut unread);
                Some((node.uuid, (world.clone(), node.chunk, unread)))
            })
            .collect()
    }

    fn members(&self, ride: &Ride) -> Vec<Arc<dyn EntityBase>> {
        ride.members
            .iter()
            .map(|&index| self.nodes[index].entity.clone())
            .collect()
    }

    /// `Entity.shouldBeSaved`: the file of its only player holds a ride. A ride that no file can
    /// hold is in the chunk of its root, also when a saved ride that did not join waits in the
    /// file: it has one place.
    fn place(&self, ride: &Ride, storage: Storage<'_>) -> Place {
        let root = &self.nodes[ride.root];
        self.only_player(ride)
            .filter(|_| !self.is_ride_unwritable(ride))
            // The file of a player that still joins takes the saved ride.
            .filter(|player| {
                can_save(storage, player)
                    && self.written.contains(&player_key(player))
                    && !self.saved.data.contains_key(&player.gameprofile.id)
            })
            .map_or(Place::Chunk(root.world, root.chunk), |player| {
                Place::File(player.gameprofile.id)
            })
    }

    /// The records of an entity with its passengers. The passengers of an entity that does not write
    /// have their own ones.
    fn records(&self, index: usize) -> Vec<NbtCompound> {
        let node = &self.nodes[index];
        let mut passengers = node
            .children
            .iter()
            .filter(|&&child| self.nodes[child].player.is_none())
            .flat_map(|&child| self.records(child))
            .map(NbtTag::Compound)
            .collect::<Vec<_>>();
        let Some(mut record) = self.write(node) else {
            // The last stored record keeps the inactive passengers.
            return passengers
                .into_iter()
                .filter_map(|passenger| match passenger {
                    NbtTag::Compound(passenger) => Some(passenger),
                    _ => None,
                })
                .collect();
        };
        node.entity
            .get_entity()
            .write_unread_passengers(&mut passengers);
        if !passengers.is_empty() {
            record.put_list("Passengers", passengers);
        }
        vec![record]
    }

    /// The record of the entity alone. The write can call a mod: `None` when it panics.
    fn write(&self, node: &Node) -> Option<NbtCompound> {
        let mut nbt = NbtCompound::new();
        let write = AssertUnwindSafe(|| node.entity.save_nbt_alone(&mut nbt));
        let written = catch_unwind(write).is_ok();
        if written == self.unwritable.contains(&node.uuid) {
            lock(&self.tried).insert(node.uuid, written);
        }
        if !written && !self.unwritable.contains(&node.uuid) {
            let base = node.entity.get_entity();
            let pos = base.pos.load();
            error!(
                "The {} {} at ({}, {}, {}) in {} cannot be saved. It stays in the world with its last saved data, and the other entities are saved",
                base.entity_type.resource_name,
                node.uuid,
                pos.x,
                pos.y,
                pos.z,
                base.world.load().get_world_name(),
            );
        }
        written.then_some(nbt)
    }

    /// Whether the entity cannot be written, in this pass or in the last one.
    fn is_unwritable(&self, index: usize) -> bool {
        let uuid = &self.nodes[index].uuid;
        self.unwritable.contains(uuid) || lock(&self.tried).get(uuid) == Some(&false)
    }

    /// A ride stays whole and in the world while one of its entities cannot be written.
    fn is_ride_unwritable(&self, ride: &Ride) -> bool {
        ride.members.iter().any(|&index| self.is_unwritable(index))
    }

    /// Only the change of the world itself can take an entity of the ride out of the world.
    fn is_ride_moving(&self, ride: &Ride) -> bool {
        ride.members.iter().any(|&index| self.nodes[index].moving)
    }

    fn unwritable_player_rides(&self) -> usize {
        let rides = self.rides.iter();
        rides
            .filter(|ride| self.only_player(ride).is_some() && self.is_ride_unwritable(ride))
            .count()
    }

    fn player_part(&self, player: &Arc<Player>, storage: Storage<'_>) -> PlayerPart {
        let uuid = player.gameprofile.id;
        let node = self.players.get(&player_key(player));
        let node = node.map(|(node, _)| &self.nodes[*node]);
        let mut data = node.and_then(|node| self.write(node));
        if let Some(data) = &mut data
            && player.dies_with_items()
        {
            // The respawn of a dead player clears its inventory and its experience.
            data.put("Health", NbtTag::Float(1.0));
        }
        let mut fallback = None;
        let vehicle = node.and_then(|node| node.parent);
        let root_vehicle = match (vehicle, self.saved.data.get(&uuid)) {
            (Some(vehicle), None) => self
                .ride_of(player)
                .filter(|ride| self.place(ride, storage) == Place::File(uuid))
                .and_then(|ride| {
                    let mut entity = self.records(ride.root).pop()?;
                    let root = &self.nodes[ride.root];
                    let position = player.absent_position().map(|position| {
                        place_record(&mut entity, position);
                        root.entity.get_entity().pos.load()
                    });
                    fallback = Some(Fallback {
                        world: root.entity.get_entity().world.load_full(),
                        chunk: root.chunk,
                        position,
                    });
                    let mut root_vehicle = NbtCompound::new();
                    root_vehicle.put_uuid("Attach", self.nodes[vehicle].uuid);
                    root_vehicle.put_compound("Entity", entity);
                    Some(root_vehicle)
                }),
            (_, Some(saved)) => {
                let mut saved = saved.clone();
                if let Some(data) = &data {
                    player.place_waiting_ride(&mut saved, data);
                }
                Some(saved)
            }
            (None, None) => player.saved_attach(),
        };
        let ride = root_vehicle.as_ref().map(ride_uuids).unwrap_or_default();
        PlayerPart {
            uuid,
            data,
            root_vehicle,
            ride,
            fallback,
            moved: Vec::new(),
        }
    }
}

/// Claims the entities for a removal and takes them out of the lists of their worlds. Returns the
/// claimed ones: something else removed the others before. The caller does the rest of the removal,
/// which fires events.
pub(super) fn claim(
    mut entities: Vec<Arc<dyn EntityBase>>,
    reason: RemovalReason,
) -> Vec<Arc<dyn EntityBase>> {
    entities.retain(|entity| {
        let base = entity.get_entity();
        let claimed = base
            .removal_reason
            .compare_exchange(None, Some(reason))
            .is_ok();
        if claimed {
            base.removed.store(true, Ordering::Release);
        }
        claimed
    });
    remove_from_lists(&entities);
    entities
}

/// Puts claimed entities back into the lists of their worlds. Returns the ones that stay out: a
/// copy with the same UUID went live meanwhile.
fn return_to_world(entities: &[Arc<dyn EntityBase>]) -> Vec<Arc<dyn EntityBase>> {
    let mut replaced = Vec::new();
    for (world, entities) in by_world(entities) {
        let mut returned = Vec::new();
        world.entities.rcu(|list| {
            let live: FxHashSet<_> = list
                .iter()
                .map(|entity| entity.get_entity().entity_uuid)
                .collect();
            returned.clone_from(&entities);
            returned.retain(|entity| !live.contains(&entity.get_entity().entity_uuid));
            let mut list = (**list).clone();
            list.extend(returned.iter().cloned());
            list
        });
        for entity in &returned {
            let base = entity.get_entity();
            base.removed.store(false, Ordering::Release);
            base.removal_reason.store(None);
            entity.open_container();
        }
        replaced.extend(
            entities
                .into_iter()
                .filter(|entity| !returned.iter().any(|other| Arc::ptr_eq(other, entity))),
        );
    }
    replaced
}

fn remove_from_lists<'a>(removed: impl IntoIterator<Item = &'a Arc<dyn EntityBase>>) {
    for (world, removed) in by_world(removed) {
        let ids: FxHashSet<_> = removed
            .iter()
            .map(|entity| entity.get_entity().entity_id)
            .collect();
        world.entities.rcu(|list| {
            let mut list = (**list).clone();
            list.retain(|entity| !ids.contains(&entity.get_entity().entity_id));
            list
        });
    }
}

fn by_world<'a>(
    entities: impl IntoIterator<Item = &'a Arc<dyn EntityBase>>,
) -> impl Iterator<Item = (Arc<World>, Vec<Arc<dyn EntityBase>>)> {
    let mut worlds: FxHashMap<usize, (Arc<World>, Vec<_>)> = FxHashMap::default();
    for entity in entities {
        let world = entity.get_entity().world.load_full();
        let (_, entities) = worlds
            .entry(key(&world))
            .or_insert_with(|| (world, Vec::new()));
        entities.push(entity.clone());
    }
    worlds.into_values()
}

/// Counts the snapshots of a world whose write has not ended. An activation meanwhile keeps the
/// records of the entities that it makes live.
struct Saving(Arc<World>);

impl Saving {
    fn start(world: &Arc<World>) -> Self {
        world.unwritten_snapshots.fetch_add(1, Ordering::SeqCst);
        Self(world.clone())
    }
}

impl Drop for Saving {
    fn drop(&mut self) {
        self.0.unwritten_snapshots.fetch_sub(1, Ordering::SeqCst);
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum PartKind {
    /// Everything of the world, for the files.
    All,
    /// The records of chunks that leave memory. They only go into the chunks, which wait for the
    /// next save.
    Unload,
}

struct WorldPart {
    world: Arc<World>,
    records: EntityChunkRecords,
    unread: UnreadEntities,
    /// The other entity chunks with records that no file has: a chunk that changes later is not part
    /// of this save.
    changed: Vec<Vector2<i32>>,
    terrain: QueuedTerrain,
    dimension: Option<Result<DimensionData, String>>,
    /// The plugin data, the attachments, the forced chunks and the points of interest.
    files: Vec<SaveJob>,
    kind: PartKind,
    /// The chunks whose stored records are needed and do not read.
    unreadable: Vec<Vector2<i32>>,
    saving: Saving,
}

impl WorldPart {
    fn new(world: Arc<World>, kind: PartKind) -> Self {
        Self {
            records: EntityChunkRecords::default(),
            unread: UnreadEntities::new(world.clone()),
            changed: Vec::new(),
            terrain: QueuedTerrain::default(),
            dimension: None,
            files: Vec::new(),
            kind,
            unreadable: Vec::new(),
            saving: Saving::start(&world),
            world,
        }
    }

    fn cleared(mut self) -> Self {
        self.records.clear();
        // The records go back to the world, where the next build finds them.
        self.unread = UnreadEntities::new(self.world.clone());
        self
    }

    /// Copies what [`Forest::snapshot`] does not take. Each part that panics is an error of the save,
    /// and the others are saved.
    fn take_rest(&mut self, parallel: bool) {
        let world = self.world.clone();
        self.files = world.copy_files();
        self.dimension = Some(guarded("the raids and the dragon fight", || {
            Ok(world.capture_dimension_data())
        }));
        self.changed = world.level.changed_entity_chunks();
        // An unload before this snapshot still puts its records into the chunks.
        self.changed.extend(world.entity_chunks_in_unload());
        // Last: only the write of this snapshot frees these copies.
        self.terrain = world.copy_terrain(parallel);
    }

    /// The folder of the world, for a message.
    fn name(&self) -> String {
        let folder = &self.world.level.level_folder.dim_folder;
        folder.display().to_string()
    }

    async fn write(self) -> WorldOutcome {
        let name = self.name();
        let Self {
            world,
            records,
            mut unread,
            changed,
            terrain,
            dimension,
            files,
            kind,
            unreadable,
            saving,
        } = self;
        let mut positions = changed;
        positions.extend(records.keys());
        #[cfg(test)]
        if kind == PartKind::Unload {
            super::tests::pause_unload(&world.level, &positions).await;
        }
        let mut results = Vec::new();
        if kind == PartKind::All {
            let terrain = world.level.write_terrain(terrain).await;
            results.push(terrain.map_err(|err| format!("Failed to save the chunks: {err}")));
        }
        let mut refused = world
            .save_entities_by_chunk(records, &mut unread, kind == PartKind::Unload)
            .await;
        drop(unread);
        refused.extend(unreadable);
        if kind == PartKind::All {
            let entities = world.level.save_entity_chunks(&positions).await;
            results.push(entities.map_err(|err| format!("Failed to save the entities: {err}")));
            // No later save can write them.
            if !refused.is_empty() && world.closing.load(Ordering::Acquire) {
                results.push(Err(format!(
                    "The live entities of {} chunks are not saved, their stored entities do not load",
                    refused.len()
                )));
            }
        }
        results.push(match dimension {
            Some(Ok(data)) => world.write_dimension_data(data).await,
            Some(Err(err)) => Err(err),
            None => Ok(()),
        });
        drop(saving);
        results.push(run(files).await);
        WorldOutcome {
            world: key(&world),
            name,
            result: all_of(results),
            lasting: world.check_custom_data(),
            refused,
        }
    }
}

/// One result with all errors.
pub fn all_of(results: impl IntoIterator<Item = Result<(), String>>) -> Result<(), String> {
    let errors: Vec<_> = results.into_iter().filter_map(Result::err).collect();
    if errors.is_empty() {
        Ok(())
    } else {
        Err(errors.join("; "))
    }
}

/// Runs one part of a save. A panic is the error of this part: its file keeps the old content, and
/// the other parts and the later saves go on.
pub fn guarded<T>(what: &str, part: impl FnOnce() -> Result<T, String>) -> Result<T, String> {
    catch_unwind(AssertUnwindSafe(part)).unwrap_or_else(|_| {
        error!("The save of {what} panicked");
        Err(format!("The save of {what} panicked"))
    })
}

/// Takes the copy of one part. After a panic, the job reports it.
pub fn copied(what: &str, copy: impl FnOnce() -> SaveJob) -> SaveJob {
    guarded(what, || Ok(copy())).unwrap_or_else(|err| Box::new(move || Err(err)))
}

/// Sets the mark of a change again when the write of its copy fails or does not run.
pub struct MarkAgain(Option<Box<dyn FnOnce() + Send>>);

impl MarkAgain {
    pub fn new(mark: impl FnOnce() + Send + 'static) -> Self {
        Self(Some(Box::new(mark)))
    }

    pub fn end(mut self, is_written: bool) {
        if is_written {
            self.0 = None;
        }
    }
}

impl Drop for MarkAgain {
    fn drop(&mut self) {
        if let Some(mark) = self.0.take() {
            mark();
        }
    }
}

/// Runs the jobs in their order, also after an error.
async fn run(jobs: Vec<SaveJob>) -> Result<(), String> {
    if jobs.is_empty() {
        return Ok(());
    }
    let run = || all_of(jobs.into_iter().map(|job| guarded("a file", job)));
    tokio::task::spawn_blocking(run)
        .await
        .unwrap_or_else(|err| Err(format!("The write of the files failed: {err}")))
}

struct PlayerPart {
    uuid: Uuid,
    /// `None` when the player cannot be written. Its file stays as it is.
    data: Option<NbtCompound>,
    root_vehicle: Option<NbtCompound>,
    /// The entities of `root_vehicle`.
    ride: Vec<Uuid>,
    /// The chunk that holds the ride when the write of the file fails.
    fallback: Option<Fallback>,
    /// The stored records of entities that cannot be written, which leave the file with this write.
    moved: Vec<Kept>,
}

impl PlayerPart {
    /// The ride of a player that left is not in the world, so no chunk takes it.
    fn of_left(left: &LeftPlayer) -> Self {
        Self {
            uuid: left.player.gameprofile.id,
            data: Some(left.data.clone()),
            root_vehicle: None,
            ride: left.ride.clone(),
            fallback: None,
            moved: Vec::new(),
        }
    }
}

struct Fallback {
    world: Arc<World>,
    chunk: Vector2<i32>,
    /// The position of the ride, when the player data has another one.
    position: Option<Vector3<f64>>,
}

#[derive(Default)]
struct Snapshot {
    players: Vec<PlayerPart>,
    storage: Option<(Arc<PlayerDataStorage>, Arc<FileRides>)>,
    worlds: Vec<WorldPart>,
    /// The entities without a record in this snapshot. Their last stored records stay.
    unwritable: Unwritable,
    advancements: Vec<(Uuid, Result<AdvancementsCopy, String>)>,
    /// The files of the server.
    files: Vec<SaveJob>,
    saved_players: Option<SavedPlayers>,
    /// `false` for an unload, which changes only the memory.
    is_save: bool,
}

impl Snapshot {
    /// Copies what can be copied only once, because the copy clears a mark. The snapshot is
    /// written for certain now, and nothing has ticked since its first part.
    fn take_rest(
        &mut self,
        server: Option<&Arc<Server>>,
        mut players: Vec<Arc<Player>>,
        left: Vec<LeftState>,
        parallel: bool,
    ) {
        if let Some(server) = server {
            self.files = server.copy_files();
            players.retain(|player| player.client.should_persist_player_data());
            let mut copies: FxHashMap<_, _> = left
                .iter()
                .map(|left| (left.player.gameprofile.id, left.advancements.clone()))
                .collect();
            for player in &players {
                copies.insert(player.gameprofile.id, copy_advancements(player));
            }
            let copies = copies.into_iter();
            self.advancements = copies
                .filter_map(|(player, copy)| Some((player, copy.transpose()?)))
                .collect();
            self.saved_players = Some(SavedPlayers::new(server.clone(), players, left));
        }
        for part in &mut self.worlds {
            part.take_rest(parallel);
        }
    }

    /// Puts the last stored records of the entities that cannot be written back into the snapshot:
    /// in the chunk where the entity is, or where the record is when that chunk leaves memory.
    async fn keep_stored(&mut self) {
        if self.unwritable.is_empty() {
            return;
        }
        let unwritable = std::mem::take(&mut self.unwritable);
        let mut found = Vec::new();
        for part in &mut self.worlds {
            let positions: Vec<_> = part.records.keys().copied().collect();
            for pos in positions {
                let wanted = |uuid: &Uuid| unwritable.contains_key(uuid);
                let level = &part.world.level;
                let Ok(records) = level.stored_entity_records(pos, wanted).await else {
                    // Nothing replaces a record that does not read.
                    part.records.remove(&pos);
                    part.unreadable.push(pos);
                    continue;
                };
                // A chunk that leaves memory keeps what it holds.
                let home = (part.kind == PartKind::Unload).then(|| (part.world.clone(), pos));
                found.extend(records.into_iter().map(|record| (home.clone(), record)));
            }
        }
        for (home, record) in found {
            if let Some((world, chunk, record)) = place_stored(&unwritable, home, record) {
                self.keep_in_chunk(&world, chunk, record);
            }
        }
        let Some((storage, rides)) = &self.storage else {
            return;
        };
        for part in &mut self.players {
            let leaves = |uuid: &Uuid| unwritable.contains_key(uuid) && !part.ride.contains(uuid);
            let held = rides.get(&part.uuid);
            let leaving: Vec<_> = held.into_iter().flat_map(|held| held.clone()).collect();
            let leaving: Vec<_> = leaving.into_iter().filter(leaves).collect();
            if leaving.is_empty() || part.data.is_none() {
                continue;
            }
            let (storage, player) = (storage.clone(), part.uuid);
            let read = tokio::task::spawn_blocking(move || storage.load_player_data(&player));
            let Ok(Ok((_, data))) = read.await else {
                // The file holds the only record, so nothing replaces it.
                part.data = None;
                continue;
            };
            let ride = data
                .get_compound("RootVehicle")
                .and_then(|root_vehicle| root_vehicle.get_compound("Entity"));
            let records = ride.map(std::slice::from_ref).unwrap_or_default();
            part.moved = leaving
                .iter()
                .filter_map(|uuid| entity_record(records, *uuid))
                .filter_map(|record| place_stored(&unwritable, None, record.clone()))
                .collect();
        }
    }

    /// Writes the players, then the worlds, then the files of the server, as
    /// `MinecraftServer.saveEverything`. When the disk does not take a player, the save ends there:
    /// an old player beside new chunks has a stack twice or not at all.
    async fn write(mut self) -> Outcome {
        self.keep_stored().await;
        let mut outcome = Outcome::default();
        if let Err(err) = self.write_players(&mut outcome).await {
            return Outcome::of_error(err);
        }
        for part in std::mem::take(&mut self.worlds) {
            let (world, name) = (key(&part.world), part.name());
            let written = AssertUnwindSafe(part.write()).catch_unwind().await;
            outcome.worlds.push(written.unwrap_or_else(|_| {
                error!("The save of a world panicked");
                WorldOutcome {
                    world,
                    name,
                    result: Err("The save of the world panicked".to_owned()),
                    lasting: Ok(()),
                    refused: Vec::new(),
                }
            }));
        }
        outcome.files = run(std::mem::take(&mut self.files)).await;
        outcome
    }

    /// Writes all files of the players under temporary names, then puts them in place.
    async fn write_players(&mut self, outcome: &mut Outcome) -> Result<(), String> {
        let storage = self.storage.take();
        let advancements = std::mem::take(&mut self.advancements).into_iter();
        let mut advancements: FxHashMap<_, _> = advancements.collect();
        let mut files = Vec::new();
        for part in std::mem::take(&mut self.players) {
            files.push(PlayerFiles {
                uuid: part.uuid,
                advancements: advancements.remove(&part.uuid),
                part: Some(part),
            });
        }
        files.extend(advancements.into_iter().map(|(uuid, copy)| PlayerFiles {
            uuid,
            advancements: Some(copy),
            part: None,
        }));

        let (files_of, rides) = storage.unzip();
        let ready = on_writers(files, move |files| {
            prepare_player(files_of.as_deref(), files)
        });
        let ready: Result<Vec<_>, _> = ready.await?.into_iter().collect();
        let ready = ready.map_err(|err| format!("The save changed no file: {err}"))?;
        let folders = ready.iter().flat_map(ReadyPlayer::second_folders);
        let folders: BTreeSet<_> = folders.collect();
        let held = rides.clone();
        let placed = on_writers(ready, move |player| place_player(rides.as_deref(), player));
        let placed: Result<Vec<_>, _> = placed.await?.into_iter().collect();
        let placed = placed.map_err(|err| format!("The save ended after the players: {err}"))?;
        let unread = on_writers(folders.into_iter().collect(), |folder: PathBuf| {
            let error = check_folder(&folder).err()?;
            Some((folder.display().to_string(), error.to_string()))
        });
        // The files of the players are in place, so nothing ends the save here.
        let unread = unread.await.unwrap_or_default();
        outcome.unread_folders = unread.into_iter().flatten().collect();
        for player in placed {
            if matches!(player.data, Some(Saved::Nowhere(_)))
                // A copy: the records of a world lock before an entry of the map.
                && let Some(held) = held.as_ref().and_then(|rides| rides.get(&player.uuid)).map(|held| held.clone())
            {
                for part in &mut self.worlds {
                    part.unread.give_back(&held);
                }
            }
            let of_player = |saved| (player.uuid, saved);
            outcome.players.extend(player.data.map(of_player));
            let advancements = player.advancements.map(of_player);
            outcome.advancements.extend(advancements);
            for (world, chunk, ride) in player.kept {
                self.keep_in_chunk(&world, chunk, ride);
            }
        }
        Ok(())
    }

    fn keep_in_chunk(&mut self, world: &Arc<World>, chunk: Vector2<i32>, ride: NbtCompound) {
        let mut worlds = self.worlds.iter_mut();
        if let Some(part) = worlds.find(|part| Arc::ptr_eq(&part.world, world)) {
            part.records.entry(chunk).or_default().1.push(ride);
        }
    }
}

/// A record that a chunk takes.
type Kept = (Arc<World>, Vector2<i32>, NbtCompound);

/// The stored record for the chunk `home` or the one where the entity is. Its live passengers have
/// their own records, and only the inactive ones stay in it.
fn place_stored(
    unwritable: &Unwritable,
    home: Option<(Arc<World>, Vector2<i32>)>,
    mut record: NbtCompound,
) -> Option<Kept> {
    let (world, chunk, unread) = unwritable.get(&record.get_uuid("UUID")?)?;
    let (world, chunk) = home.unwrap_or_else(|| (world.clone(), *chunk));
    record.child_tags.remove("Passengers");
    if !unread.is_empty() {
        record.put_list("Passengers", unread.clone());
    }
    Some((world, chunk, record))
}

/// The parts of a ride whose entities are not in `held`.
fn lacking_parts(mut record: NbtCompound, held: &[Uuid]) -> Vec<NbtCompound> {
    let mut lacking = Vec::new();
    if let Some(NbtTag::List(passengers)) = record.child_tags.remove("Passengers") {
        for passenger in passengers {
            if let NbtTag::Compound(passenger) = passenger {
                lacking.extend(lacking_parts(passenger, held));
            }
        }
    }
    let uuid = record.get_uuid("UUID");
    if uuid.is_some_and(|uuid| held.contains(&uuid)) {
        return lacking;
    }
    if !lacking.is_empty() {
        let passengers = lacking.into_iter().map(NbtTag::Compound).collect();
        record.put_list("Passengers", passengers);
    }
    vec![record]
}

/// What a save writes for one player.
struct PlayerFiles {
    uuid: Uuid,
    /// `None` when the server saves no player data.
    part: Option<PlayerPart>,
    advancements: Option<Result<AdvancementsCopy, String>>,
}

/// The same files under temporary names. The error of one is no error of the disk.
struct ReadyPlayer {
    uuid: Uuid,
    data: Option<(PlayerPart, Result<ReadyFile, String>)>,
    advancements: Option<Result<ReadyFile, String>>,
}

impl ReadyPlayer {
    fn second_folders(&self) -> impl Iterator<Item = PathBuf> {
        let data = self.data.iter().map(|(_, file)| file);
        let files = data.chain(&self.advancements);
        files.flatten().map(ReadyFile::second_folder)
    }
}

struct PlacedPlayer {
    uuid: Uuid,
    data: Option<Saved>,
    /// The records that the file does not hold.
    kept: Vec<Kept>,
    advancements: Option<Saved>,
}

/// Where the state of a file is after a save.
pub enum Saved {
    Own,
    /// In its second place, for this reason.
    Second(String),
    /// In no file. The disk has the state of the save before.
    Nowhere(String),
}

impl Saved {
    fn of(second: Option<String>) -> Self {
        second.map_or(Self::Own, Self::Second)
    }

    const fn error(&self) -> Option<&String> {
        match self {
            Self::Own => None,
            Self::Second(error) | Self::Nowhere(error) => Some(error),
        }
    }
}

fn prepare_player(
    storage: Option<&PlayerDataStorage>,
    files: PlayerFiles,
) -> Result<ReadyPlayer, NoPlace> {
    let data = if let (Some(storage), Some(mut part)) = (storage, files.part) {
        let file = part.data.take().map_or_else(
            || Ok(Err(UNWRITABLE_PLAYER.to_owned())),
            |mut data| {
                if let Some(root_vehicle) = &part.root_vehicle {
                    data.put_compound("RootVehicle", root_vehicle.clone());
                }
                ready_file("a player", || storage.prepare_player_data(&part.uuid, data))
            },
        )?;
        Some((part, file))
    } else {
        None
    };
    // Vanilla `PlayerList.save`: after the data. The two of a player whose data does not write stay
    // old together: a reward is in the one, and its advancement in the other.
    let is_old = matches!(data, Some((_, Err(_))));
    let advancements = files
        .advancements
        .filter(|_| !is_old)
        .map(|copy| match copy {
            Ok(copy) => ready_file("advancements", || copy.prepare()),
            Err(err) => Ok(Err(err)),
        });
    Ok(ReadyPlayer {
        uuid: files.uuid,
        data,
        advancements: advancements.transpose()?,
    })
}

/// An error of the disk ends the save. Any other one, also a panic, is the error of this file.
fn ready_file<E: Into<PrepareError>>(
    what: &str,
    prepare: impl FnOnce() -> Result<ReadyFile, E>,
) -> Result<Result<ReadyFile, String>, NoPlace> {
    match guarded(what, || Ok(prepare().map_err(Into::into))) {
        Ok(Ok(file)) => Ok(Ok(file)),
        Ok(Err(PrepareError::NoPlace(err))) => Err(err),
        Ok(Err(PrepareError::Other(err))) | Err(err) => Ok(Err(err)),
    }
}

pub enum PrepareError {
    NoPlace(NoPlace),
    Other(String),
}

impl From<PlayerDataError> for PrepareError {
    fn from(error: PlayerDataError) -> Self {
        match error {
            PlayerDataError::NoPlace(error) => Self::NoPlace(error),
            error => Self::Other(error.to_string()),
        }
    }
}

fn place_player(rides: Option<&FileRides>, player: ReadyPlayer) -> Result<PlacedPlayer, NoPlace> {
    let mut placed = PlacedPlayer {
        uuid: player.uuid,
        data: None,
        kept: Vec::new(),
        advancements: None,
    };
    if let (Some((part, file)), Some(rides)) = (player.data, rides) {
        placed.data = Some(match file {
            Ok(file) => {
                let second = file.put_in_place()?;
                if part.ride.is_empty() {
                    rides.remove(&part.uuid);
                } else {
                    rides.insert(part.uuid, part.ride);
                }
                placed.kept = part.moved;
                Saved::of(second)
            }
            Err(err) => {
                placed.kept = lacking_ride(rides, part);
                Saved::Nowhere(err)
            }
        });
    }
    placed.advancements = match player.advancements {
        Some(Ok(file)) => Some(Saved::of(file.put_in_place()?)),
        Some(Err(err)) => Some(Saved::Nowhere(err)),
        None => None,
    };
    Ok(placed)
}

/// The file still holds the ride of its last save. A chunk takes the rest.
fn lacking_ride(rides: &FileRides, part: PlayerPart) -> Vec<Kept> {
    let held = rides.get(&part.uuid).map(|held| held.clone());
    let (Some(fallback), Some(ride)) = (part.fallback, part.root_vehicle) else {
        return Vec::new();
    };
    let ride = ride.get_compound("Entity").cloned();
    let lacking = ride.map(|ride| lacking_parts(ride, &held.unwrap_or_default()));
    let lacking = lacking.into_iter().flatten().map(|mut record| {
        if let Some(position) = fallback.position {
            place_record(&mut record, position);
        }
        (fallback.world.clone(), fallback.chunk, record)
    });
    lacking.collect()
}

/// Runs `f` for each item on a few threads, because each one waits for the disk.
async fn on_writers<T: Send + 'static, R: Send + 'static>(
    items: Vec<T>,
    f: impl Fn(T) -> R + Clone + Send + 'static,
) -> Result<Vec<R>, String> {
    let share = items.len().div_ceil(FILE_WRITERS).max(1);
    let mut items = items.into_iter();
    let mut writes = Vec::new();
    loop {
        let share: Vec<_> = items.by_ref().take(share).collect();
        if share.is_empty() {
            break;
        }
        let f = f.clone();
        let write = move || share.into_iter().map(f).collect::<Vec<_>>();
        writes.push(tokio::task::spawn_blocking(write));
    }
    let mut results = Vec::new();
    for write in writes {
        let ended = |err| format!("The write of the players ended: {err}");
        results.extend(write.await.map_err(ended)?);
    }
    Ok(results)
}

struct WorldOutcome {
    world: usize,
    name: String,
    result: Result<(), String>,
    /// An error that every later save has too, so it asks for none.
    lasting: Result<(), String>,
    /// The chunks whose stored entities do not load. Their live entities are not saved.
    refused: Vec<Vector2<i32>>,
}

/// What a write did.
pub struct Outcome {
    players: Vec<(Uuid, Saved)>,
    advancements: Vec<(Uuid, Saved)>,
    /// The folders of second files that do not read, each with its error.
    unread_folders: BTreeMap<String, String>,
    worlds: Vec<WorldOutcome>,
    /// The result for the files of the server.
    files: Result<(), String>,
    /// Why the save ended before the chunks.
    error: Option<Cow<'static, str>>,
}

impl Default for Outcome {
    fn default() -> Self {
        Self {
            players: Vec::new(),
            advancements: Vec::new(),
            unread_folders: BTreeMap::new(),
            worlds: Vec::new(),
            files: Ok(()),
            error: None,
        }
    }
}

impl Outcome {
    fn failed() -> Self {
        Self::of_error(FAILED)
    }

    fn of_error(error: impl Into<Cow<'static, str>>) -> Self {
        Self {
            error: Some(error.into()),
            ..Self::default()
        }
    }

    /// Whether the snapshot failed as a whole.
    pub(crate) fn has_failed(&self) -> bool {
        self.error.as_ref().is_some_and(|error| error != LATER)
    }

    /// Whether the files of this save were written, some of them with an error. If not, the disk has
    /// the state of the save before.
    pub(crate) const fn has_written(&self) -> bool {
        self.error.is_none()
    }

    fn error(&self) -> Result<(), String> {
        let error = self.error.as_ref();
        error.map_or(Ok(()), |error| Err(error.to_string()))
    }

    fn data_of(&self, uuid: &Uuid) -> Option<&Saved> {
        let mut players = self.players.iter();
        let (_, saved) = players.find(|(player, _)| player == uuid)?;
        Some(saved)
    }

    /// Whether the data of the player is in its own file.
    pub(crate) fn has_file(&self, uuid: &Uuid) -> bool {
        matches!(self.data_of(uuid), Some(Saved::Own))
    }

    /// Whether a join would read the data of this save, from the own file or from the second place.
    pub(crate) fn is_readable(&self, uuid: &Uuid) -> bool {
        matches!(self.data_of(uuid), Some(Saved::Own | Saved::Second(_)))
    }

    pub(crate) fn has_advancements(&self, uuid: &Uuid) -> bool {
        let mut advancements = self.advancements.iter();
        !advancements.any(|(player, saved)| player == uuid && saved.error().is_some())
    }

    /// The errors of all parts.
    pub(crate) fn result(&self) -> Result<(), String> {
        let players = self.player_errors(|saved| matches!(saved, Saved::Second(_)));
        let worlds = self.worlds.iter().map(|world| world.lasting.clone());
        let folders = self.unread_folders.iter();
        let folders = folders.map(|(folder, error)| Err(format!("The folder {folder}: {error}")));
        let lasting = players.chain(folders).chain(worlds);
        all_of(std::iter::once(self.retried()).chain(lasting))
    }

    /// What this save could not write, each with its error.
    pub(crate) fn failures(&self) -> BTreeMap<String, String> {
        if let Some(error) = &self.error {
            return BTreeMap::from([("the game".to_owned(), error.to_string())]);
        }
        let players = self.players.iter().filter_map(|(player, saved)| {
            let error = saved.error()?;
            Some((format!("the data of {player}"), error.clone()))
        });
        let advancements = self.advancements.iter().filter_map(|(player, saved)| {
            let error = saved.error()?;
            Some((format!("the advancements of {player}"), error.clone()))
        });
        let worlds = self.worlds.iter().filter_map(|world| {
            let error = all_of([world.result.clone(), world.lasting.clone()]).err()?;
            Some((format!("the world in {}", world.name), error))
        });
        let files = self.files.clone().err();
        let files = files.map(|error| ("the files of the server".to_owned(), error));
        let folders = self.unread_folders.iter().map(|(folder, error)| {
            let what = format!("the second files in {folder}");
            let error = format!(
                "{error}. The own files are written, and no join reads them until this folder reads"
            );
            (what, error)
        });
        players
            .chain(advancements)
            .chain(folders)
            .chain(worlds)
            .chain(files)
            .collect()
    }

    /// The errors of the parts that are in no file, and that a later save can write. A state in a
    /// second place is safe, and the next autosave tries its own file.
    fn retried(&self) -> Result<(), String> {
        self.error()?;
        let players = self.player_errors(|saved| matches!(saved, Saved::Nowhere(_)));
        let worlds = self.worlds.iter().map(|world| world.result.clone());
        all_of(players.chain(worlds).chain([self.files.clone()]))
    }

    /// The errors of the files of players that `takes` accepts.
    fn player_errors(
        &self,
        takes: impl Fn(&Saved) -> bool + Copy,
    ) -> impl Iterator<Item = Result<(), String>> {
        let errors = move |what: &'static str, files: &[(Uuid, Saved)]| {
            let files = files.iter().filter(|(_, saved)| takes(saved));
            let errors = files.filter_map(|(player, saved)| {
                let error = saved.error()?;
                Some(Err(format!("The {what} of {player}: {error}")))
            });
            errors.collect::<Vec<_>>()
        };
        let data = errors("data", &self.players);
        data.into_iter()
            .chain(errors("advancements", &self.advancements))
    }

    pub(crate) fn world(&self, world: &Arc<World>) -> Result<(), String> {
        self.error()?;
        let outcome = self
            .worlds
            .iter()
            .find(|outcome| outcome.world == key(world));
        outcome.map_or(Ok(()), |outcome| {
            all_of([outcome.result.clone(), outcome.lasting.clone()])
        })
    }
}
