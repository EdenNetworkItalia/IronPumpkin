//! One snapshot of all that a save writes, and its write.
//!
//! Vanilla reads it on the server thread, between two ticks: `MinecraftServer.saveEverything`
//! and `PlayerList.remove`. Here a save waits for the end of the tick ([`Saves::at_tick_point`]),
//! takes everything in one pass, and other threads write the snapshots in their order: the
//! players, then the worlds, then the files of the server. A crash gives back one moment, so what
//! moved between a player, a container and the ground is in one place.

use std::collections::VecDeque;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::atomic::AtomicU8;
use std::sync::{Mutex, MutexGuard, PoisonError, RwLock, Weak};
use std::time::{Duration, Instant};

use dashmap::DashMap;
use futures::FutureExt;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_world::chunk::{entity_record, entity_record_uuids};
use pumpkin_world::data::player_data::{PlayerDataError, PlayerDataStorage};
use pumpkin_world::level::QueuedTerrain;
use rayon::prelude::*;
use tokio::sync::oneshot;
use tracing::{error, warn};

use crate::plugin::player_events::Deferral;

use super::{
    Arc, DimensionData, EntityBase, EntityChunkRecords, FxHashMap, FxHashSet, NbtCompound,
    Ordering, Player, RemovalReason, Server, Uuid, Vector2, Vector3, World,
    ironpumpkin::UnreadEntities,
};
use crate::data::player_server::ServerPlayerData;
use crate::entity::player::advancement::AdvancementsCopy;
use crate::entity::unread::place_record;

/// The time after which a job no longer waits for the tick. The unregister of a proxy waits 10 s
/// for a leave, which has up to four jobs: after one that waited in vain the next do not wait.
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

/// A chunk of a world, which its address names.
pub type ChunkPlace = (usize, Vector2<i32>);

type Job = Box<dyn FnOnce(bool) + Send>;
type Queue = VecDeque<(Snapshot, Vec<Waiter>)>;

/// Who waits for a write, with the players that it asked for.
type Waiter = (Vec<Uuid>, oneshot::Sender<Outcome>);

/// A save of players that waits for the end of the tick.
type Leave = (Vec<Arc<Player>>, oneshot::Sender<Outcome>);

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

/// What a player can have changed since its last write.
#[derive(Default)]
pub struct Touched {
    pub chunks: Vec<ChunkPlace>,
    /// A chunk out of its reach can hold the record of an entity that the player took.
    pub entities: Vec<Uuid>,
}
type Slot = Arc<Mutex<Option<Job>>>;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

pub fn key(world: &Arc<World>) -> usize {
    Arc::as_ptr(world) as usize
}

fn player_key(player: &Arc<Player>) -> usize {
    Arc::as_ptr(player) as usize
}

struct Ticker {
    thread: std::thread::ThreadId,
    pool: Arc<rayon::ThreadPool>,
    served: Instant,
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
    /// How many threads of the tick wait for a plugin.
    in_plugins: usize,
}

/// The snapshots of a server: when they run, and the order of their writes. A world without a
/// server has its own.
#[derive(Default)]
pub struct Saves {
    jobs: Mutex<Jobs>,
    /// Held by each pass, so no pass sees another one half done.
    pass: Mutex<()>,
    /// Held while an entity is in the lists of two worlds or of none.
    world_change: RwLock<()>,
    queue: Mutex<Queue>,
    /// The player saves and the unloads that wait for the end of the tick. The first job of each
    /// kind takes all of them in one pass, because a pass reads all entities: many players can
    /// leave in one tick.
    leaves: Mutex<Vec<Leave>>,
    unloads: Mutex<Vec<Unload>>,
    writer: tokio::sync::Mutex<()>,
    /// The state of each [`Periodic`] save.
    periodic: [AtomicU8; 2],
    /// What the files will hold after the writes that have not ended.
    unwritten: Mutex<Vec<Weak<Contents>>>,
    /// The players whose saved ride goes live now.
    joining: Mutex<Vec<Arc<Player>>>,
    /// The entities whose last write panicked, in the code of a mod or in ours. Each one stays
    /// live, and its last stored record stays saved.
    unwritable: Mutex<FxHashSet<Uuid>>,
}

/// The saves that the ticks start.
#[derive(Clone, Copy)]
pub enum Periodic {
    Everything,
    /// Some changed chunks.
    Eager,
}

/// The time in which a [`Periodic`] save runs.
pub struct PeriodicSave(Arc<Saves>, Periodic);

const IDLE: u8 = 0;
const RUNS: u8 = 1;
/// A later save was skipped, and the log says so.
const BLOCKS: u8 = 2;

impl Drop for PeriodicSave {
    fn drop(&mut self) {
        self.0.periodic[self.1 as usize].store(IDLE, Ordering::Release);
    }
}

/// The time in which a thread of the tick waits for a plugin.
pub struct TickWaits(Option<Arc<Saves>>);

impl Drop for TickWaits {
    fn drop(&mut self) {
        if let Some(saves) = &self.0 {
            lock(&saves.jobs).in_plugins -= 1;
        }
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
        for job in &waiting {
            self.0.run(job, false);
        }
    }
}

impl Saves {
    /// Called on the thread of the ticker: from now on the jobs wait for [`Self::serve`].
    pub(crate) fn start_serving(self: &Arc<Self>, pool: Arc<rayon::ThreadPool>) -> ServesJobs {
        lock(&self.jobs).ticker = Some(Ticker {
            thread: std::thread::current().id(),
            pool,
            served: Instant::now(),
        });
        ServesJobs(self.clone())
    }

    /// The point of the tick at which the waiting jobs run: nothing of the tick runs beside them.
    pub(crate) fn serve(&self) {
        let (waiting, parallel) = {
            let mut jobs = lock(&self.jobs);
            let Some(ticker) = &mut jobs.ticker else {
                return;
            };
            ticker.served = Instant::now();
            let parallel = ticker.pool.current_thread_index().is_some();
            (std::mem::take(&mut jobs.waiting), parallel)
        };
        for job in &waiting {
            self.run(job, parallel);
        }
    }

    /// Marks that this thread waits for a plugin. A Wasm guest runs its calls on another thread, so
    /// a save that comes from it must not wait for the end of this tick.
    pub(crate) fn tick_waits(self: &Arc<Self>) -> TickWaits {
        let mut jobs = lock(&self.jobs);
        let in_tick = jobs.ticker.as_ref().is_some_and(Ticker::is_current);
        jobs.in_plugins += usize::from(in_tick);
        TickWaits(in_tick.then(|| self.clone()))
    }

    /// Runs `job` at the end of the tick, and at once when no ticker runs or when the tick waits for
    /// a plugin, whose handler can be the caller. A tick that does not end delays the job for
    /// [`STUCK_TICK`]. The argument tells whether the job may use the simulation pool. The job
    /// fires no event and waits for nothing.
    pub(crate) async fn at_tick_point<R: Send + 'static>(
        &self,
        job: impl FnOnce(bool) -> R + Send + 'static,
    ) -> Result<R, String> {
        let (done, mut result) = oneshot::channel();
        let job: Job = Box::new(move |parallel| {
            let _ = done.send(job(parallel));
        });
        let job = Arc::new(Mutex::new(Some(job)));
        let failed = |_| "The snapshot failed".to_owned();
        if let Some(deadline) = self.wait_for_tick(&job) {
            if let Ok(result) = tokio::time::timeout_at(deadline.into(), &mut result).await {
                return result.map_err(failed);
            }
            warn!("The tick has not ended for {STUCK_TICK:?}, a save runs beside it");
        }
        self.run(&job, false);
        result.await.map_err(failed)
    }

    /// Queues the job for the ticker. `None` when it cannot wait for the ticker.
    fn wait_for_tick(&self, job: &Slot) -> Option<Instant> {
        let mut jobs = lock(&self.jobs);
        let ticker = jobs.ticker.as_ref()?;
        let deadline = ticker.served + STUCK_TICK;
        if jobs.in_plugins > 0 || ticker.is_current() || deadline <= Instant::now() {
            return None;
        }
        jobs.waiting.push(job.clone());
        Some(deadline)
    }

    fn run(&self, job: &Slot, parallel: bool) {
        // The waiter or the ticker took it.
        let Some(job) = lock(job).take() else {
            return;
        };
        let _pass = lock(&self.pass);
        if catch_unwind(AssertUnwindSafe(|| job(parallel))).is_err() {
            error!("A snapshot panicked, so its save failed");
        }
    }

    /// Runs `f` between two passes, on this thread.
    pub(crate) fn between_passes<R>(&self, f: impl FnOnce() -> R) -> R {
        let _pass = lock(&self.pass);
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

    /// Starts a periodic save. `None` while the last one is not written: the snapshots of a disk that
    /// is slower than the timer would fill the memory.
    pub(crate) fn start_periodic(self: &Arc<Self>, save: Periodic) -> Option<PeriodicSave> {
        let state = &self.periodic[save as usize];
        let (acquire, relaxed) = (Ordering::AcqRel, Ordering::Acquire);
        if state.compare_exchange(IDLE, RUNS, acquire, relaxed).is_ok() {
            return Some(PeriodicSave(self.clone(), save));
        }
        if matches!(save, Periodic::Everything)
            && state
                .compare_exchange(RUNS, BLOCKS, acquire, relaxed)
                .is_ok()
        {
            warn!("The last autosave is not written yet. The next ones are skipped until it is");
        }
        None
    }

    /// Takes a snapshot at the end of the tick and waits for its write.
    pub(crate) async fn save(self: &Arc<Self>, request: Request) -> Outcome {
        let request = Arc::new(request);
        let mut outcome = self.save_once(&request).await;
        if outcome.arena_changed {
            // The respawn of the dragon goes on during the write. The second one skips it.
            outcome = self.save_once(&request).await;
        }
        outcome
    }

    async fn save_once(self: &Arc<Self>, request: &Arc<Request>) -> Outcome {
        let (done, outcome) = oneshot::channel();
        let (saves, request) = (self.clone(), request.clone());
        let pass = if request.all || !request.chunks.is_empty() {
            let waiters = vec![(Vec::new(), done)];
            self.at_tick_point(move |parallel| {
                let snapshot = saves.capture(&request, parallel);
                saves.write_for(waiters, &request.runtime, snapshot, parallel);
            })
            .await
        } else {
            lock(&self.leaves).push((request.players.clone(), done));
            self.at_tick_point(move |parallel| saves.save_leaves(&request, parallel))
                .await
        };
        match pass {
            Ok(()) => outcome.await.unwrap_or_else(|_| Outcome::failed()),
            Err(_) => Outcome::failed(),
        }
    }

    /// Takes the waiting player saves in one snapshot. When it panics, each one gets its own.
    fn save_leaves(self: &Arc<Self>, request: &Request, parallel: bool) {
        let mut groups = vec![self.waiting_leaves()];
        while let Some(leaves) = groups.pop() {
            if leaves.is_empty() {
                continue;
            }
            let players = leaves.iter().flat_map(|(players, _)| players).cloned();
            let request = Request {
                players: players.collect(),
                ..request.clone()
            };
            let snapshot = catch_unwind(AssertUnwindSafe(|| {
                self.capture(&request.widened(), parallel)
            }));
            match snapshot {
                Ok(snapshot) => {
                    let waiters = leaves.into_iter().map(|(players, done)| {
                        let players = players.iter().map(|player| player.gameprofile.id);
                        (players.collect(), done)
                    });
                    self.write_for(waiters.collect(), &request.runtime, snapshot, parallel);
                }
                Err(_) if leaves.len() > 1 => {
                    groups.extend(leaves.into_iter().map(|leave| vec![leave]));
                }
                Err(_) => error!("A snapshot panicked, so its save failed"),
            }
        }
    }

    /// The waiting player saves, each player once: a later save of the same one waits for its own
    /// job, because one write has one result for a file.
    fn waiting_leaves(&self) -> Vec<Leave> {
        let mut seen = FxHashSet::default();
        lock(&self.leaves)
            .extract_if(.., |(players, _)| {
                let ids = || players.iter().map(|player| player.gameprofile.id);
                let first = !ids().any(|id| seen.contains(&id));
                if first {
                    seen.extend(ids());
                }
                first
            })
            .collect()
    }

    /// `PlayerList.remove` for the ride of a player that leaves: the player data with the ride,
    /// the chunks that change with it, and the removal of the ride from the world are one step.
    /// Returns the entities of the ride once the player file holds them. `None` when the player
    /// has no ride of its own, or when the file cannot hold it: the ride is in the world then. A
    /// file that cannot be written still holds the ride of its last save, and only what it lacks
    /// is in the world then. A ride with an entity that changes its world stays in the world too.
    /// The result also has the entities that a live copy replaced: they are out of the world.
    pub(crate) async fn take_ride(
        self: &Arc<Self>,
        server: &Arc<Server>,
        player: &Arc<Player>,
    ) -> Option<Vec<Arc<dyn EntityBase>>> {
        let (saves, leaving) = (self.clone(), player.clone());
        let request = Request::of_players(server, vec![player.clone()]);
        let (mut replaced, taken) = self
            .at_tick_point(move |parallel| {
                let id = leaving.gameprofile.id;
                let request = request.widened();
                let online = request.online();
                let mut replaced = Vec::new();
                for _ in 0..CLAIM_TRIES {
                    let parts = request.parts();
                    let forest = saves.forest(&request.worlds, &online);
                    let storage = server_storage(&request);
                    let Some(ride) = forest.ride_of(&leaving).filter(|ride| {
                        !forest.is_ride_moving(ride)
                            && forest.place(ride, storage) == Place::File(id)
                    }) else {
                        break;
                    };
                    // Before the claim: a snapshot that fails leaves the ride in the world.
                    let snapshot = saves.snapshot(&request, parts, &forest, &online, parallel);
                    if forest.is_ride_unwritable(ride) {
                        break;
                    }
                    let members = forest.members(ride);
                    let claimed = claim(members.clone(), RemovalReason::UnloadedWithPlayer);
                    if claimed.len() < members.len() {
                        // Something removed one of them since the read.
                        replaced.extend(return_to_world(&claimed));
                        continue;
                    }
                    let part = snapshot.players.iter().find(|part| part.uuid == id);
                    leaving.keep_ride(part.and_then(|part| part.root_vehicle.clone()));
                    let write = saves.write(&request.runtime, snapshot, parallel);
                    return (replaced, Some((claimed, write)));
                }
                (replaced, None)
            })
            .await
            .ok()?;
        let Some((mut ride, write)) = taken else {
            return (!replaced.is_empty()).then_some(replaced);
        };
        let outcome = write.await.unwrap_or_else(|_| Outcome::failed());
        if outcome.player(&player.gameprofile.id).is_ok() {
            ride.append(&mut replaced);
            return Some(ride);
        }
        let held = server.player_data_storage.file_rides();
        let held = held.get(&player.gameprofile.id);
        let held = held.map(|held| held.clone()).unwrap_or_default();
        let (mut taken, lacking): (Vec<_>, Vec<_>) = ride
            .into_iter()
            .partition(|entity| held.contains(&entity.get_entity().entity_uuid));
        if !lacking.is_empty() {
            self.between_passes(|| {
                let kept = player.kept_ride();
                player.keep_ride(kept.and_then(|ride| held_root_vehicle(&ride, &held)));
                for entity in &lacking {
                    entity.get_entity().forget_unread_passengers(&held);
                }
                taken.extend(return_to_world(&lacking));
            });
        }
        taken.append(&mut replaced);
        (!taken.is_empty()).then_some(taken)
    }

    /// Takes the entities of the chunks out of the world, and returns them once the chunks hold
    /// their records. The entities of a chunk whose stored data does not load stay live.
    /// A ride with a player stays, as `PersistentEntitySectionManager` stores only what
    /// `shouldBeSaved` takes, and so does one with an entity that changes its world. The chunk keeps
    /// the records of the rides that stay, if no player file holds them.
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
                // As the unload of terrain: a player that dropped an item there is saved soon.
                for player in world
                    .server
                    .upgrade()
                    .iter()
                    .flat_map(|s| s.get_all_players())
                {
                    for pos in &chunks {
                        player.note_unload(&(key(&world), *pos));
                    }
                }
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
            let mut rides: Vec<_> = forest
                .rides
                .iter()
                .filter(|ride| {
                    ride.players.len() != 1 && chunks.contains(&forest.nodes[ride.root].chunk)
                })
                .collect();
            part.records = chunks
                .iter()
                .map(|pos| (*pos, (true, Vec::new())))
                .collect();
            let written = map(parallel, &rides, |ride| forest.records(ride.root));
            // Something removes an entity in each try: all stay live, and a later unload of
            // the chunk takes them.
            let leaves = |ride: &Ride| {
                tries > 0
                    && ride.players.is_empty()
                    && forest.nodes[ride.root].parent.is_none()
                    && !forest.is_ride_moving(ride)
                    && !forest.is_ride_unwritable(ride)
            };
            let mut stay = WorldPart::new(world.clone(), PartKind::Chunks);
            for (ride, written) in rides.iter().zip(written) {
                let chunk = forest.nodes[ride.root].chunk;
                if !leaves(ride) {
                    stay.records.entry(chunk).or_default().1.extend(written);
                } else if let Some((_, records)) = part.records.get_mut(&chunk) {
                    records.extend(written);
                }
            }
            self.note_unwritable(false, &forest);
            rides.retain(|ride| leaves(ride));
            // As `Entity.setRemoved` in the same step as the record: nothing else removes an
            // entity that waits for the disk in its chunk.
            let members: Vec<_> = rides.iter().flat_map(|ride| forest.members(ride)).collect();
            let claimed = claim(members.clone(), RemovalReason::UnloadedToChunk);
            if claimed.len() < members.len() {
                // Something removed one of them since the read.
                replaced.extend(return_to_world(&claimed));
                tries -= 1;
                continue;
            }
            part.unread.collect(&part.records, |_| false);
            // A vehicle that stays has a record too. When something destroyed it since, its
            // passengers are in this record and wait for the next save.
            let mut staying = Vec::new();
            for record in stay.records.values().flat_map(|(_, records)| records) {
                entity_record_uuids(record, &mut staying);
            }
            part.unread.give_back(&staying);
            let placed: Vec<_> = rides
                .iter()
                .flat_map(|ride| {
                    let chunk = forest.nodes[ride.root].chunk;
                    ride.members.iter().map(move |_| chunk)
                })
                .zip(claimed)
                .collect();
            let mut snapshot = Snapshot::new(Vec::new(), None, vec![part, stay]);
            snapshot.unwritable = forest.unwritable_places(&worlds);
            return Unloaded {
                placed,
                replaced,
                write: self.write(runtime, snapshot, parallel),
            };
        }
    }

    /// Waits for the write, and gives each unload the entities of its chunks.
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

    /// Takes the world out of the server and writes its last snapshot. Both are one step, so
    /// nothing ticks the world after the snapshot. The world comes back when the save fails.
    pub(crate) async fn close_world(
        self: &Arc<Self>,
        server: &Arc<Server>,
        world: &Arc<World>,
    ) -> Result<(), String> {
        let (saves, closing) = (self.clone(), world.clone());
        let request = Request::of_server(server).before_close();
        let (index, write) = self
            .at_tick_point(move |parallel| {
                let server = request.server.as_ref().ok_or("The server is gone")?;
                let mut players =
                    closing.players.load().len() + closing.players_in_credits.load().len();
                // Also one whose join has not reached the world yet.
                let joined = server.players.load();
                let of_world = |player: &&Arc<Player>| Arc::ptr_eq(&player.world(), &closing);
                players = players.max(joined.iter().filter(of_world).count());
                if players > 0 {
                    return Err(format!("{players} players are still in this world"));
                }
                let index = server.take_out(&closing).ok_or("It is unloaded already")?;
                let snapshot = saves.capture(&request, parallel);
                Ok((index, saves.write(&request.runtime, snapshot, parallel)))
            })
            .await??;
        let result = write
            .await
            .unwrap_or_else(|_| Outcome::failed())
            .world(world);
        if result.is_err() {
            self.between_passes(|| server.put_back(index, world));
        }
        result
    }

    fn write(
        self: &Arc<Self>,
        runtime: &tokio::runtime::Handle,
        snapshot: Snapshot,
        parallel: bool,
    ) -> oneshot::Receiver<Outcome> {
        let (done, outcome) = oneshot::channel();
        self.write_for(vec![(Vec::new(), done)], runtime, snapshot, parallel);
        outcome
    }

    /// Queues the snapshot. The writes run in the order of the snapshots. Player saves that wait
    /// together are one write, so players that leave together do not wait for each other's disk
    /// syncs.
    fn write_for(
        self: &Arc<Self>,
        waiters: Vec<Waiter>,
        runtime: &tokio::runtime::Handle,
        mut snapshot: Snapshot,
        parallel: bool,
    ) {
        snapshot.take_rest(parallel);
        let mut unwritten = lock(&self.unwritten);
        unwritten.retain(|contents| contents.strong_count() > 0);
        unwritten.push(Arc::downgrade(&snapshot.contents));
        drop(unwritten);
        lock(&self.queue).push_back((snapshot, waiters));
        let saves = self.clone();
        runtime.spawn(async move {
            let _writer = saves.writer.lock().await;
            let (snapshots, waiters): (Vec<_>, Vec<_>) = saves.next_write().into_iter().unzip();
            let files: Vec<_> = snapshots.iter().map(Snapshot::files).collect();
            let Some(snapshot) = snapshots.into_iter().reduce(Snapshot::merge) else {
                return;
            };
            let mut outcome = snapshot.write().await;
            for (files, waiters) in files.iter().zip(waiters) {
                let mut rest = outcome.of_files(files);
                let last = waiters.len().saturating_sub(1);
                for (index, (players, done)) in waiters.into_iter().enumerate() {
                    // The last one also gets the errors of players that nobody asked for.
                    let _ = done.send(if index == last {
                        std::mem::take(&mut rest)
                    } else {
                        rest.of_files(&players)
                    });
                }
            }
        });
    }

    /// The first snapshot of the queue, with the player saves behind it if it is one. A second save
    /// of the same player waits for the next write.
    fn next_write(&self) -> Vec<(Snapshot, Vec<Waiter>)> {
        let mut queue = lock(&self.queue);
        let count = Self::joined(&queue).max(1).min(queue.len());
        queue.drain(..count).collect()
    }

    fn joined(queue: &Queue) -> usize {
        let mut files = FxHashSet::default();
        queue
            .iter()
            .take_while(|(snapshot, _)| {
                snapshot.is_player_save()
                    && snapshot.files().into_iter().all(|file| files.insert(file))
            })
            .count()
    }

    #[cfg(test)]
    pub(crate) fn joined_writes(&self) -> usize {
        Self::joined(&lock(&self.queue))
    }

    #[cfg(test)]
    pub(crate) fn runs_periodic(&self) -> bool {
        let mut states = self.periodic.iter();
        states.any(|state| state.load(Ordering::Acquire) != IDLE)
    }

    #[cfg(test)]
    pub(crate) fn has_waiting_job(&self) -> bool {
        !lock(&self.jobs).waiting.is_empty()
    }

    /// How many player saves and unloads wait for the end of the tick.
    #[cfg(test)]
    pub(crate) fn waiting_requests(&self) -> usize {
        lock(&self.leaves).len() + lock(&self.unloads).len()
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

    fn capture(&self, request: &Request, parallel: bool) -> Snapshot {
        if !request.chunks.is_empty() {
            return request.terrain();
        }
        let online = request.online();
        // Before the read: an activation that the read misses keeps its records.
        let parts = request.parts();
        let forest = self.forest(&request.worlds, &online);
        self.snapshot(request, parts, &forest, &online, parallel)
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

        let mut forest = Forest {
            nodes: Vec::new(),
            rides: Vec::new(),
            players: FxHashMap::default(),
            live,
            saved,
            unwritable: lock(&self.unwritable).clone(),
            tried: Mutex::default(),
        };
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

    fn snapshot(
        &self,
        request: &Request,
        worlds: FxHashMap<usize, WorldPart>,
        forest: &Forest,
        online: &[Arc<Player>],
        parallel: bool,
    ) -> Snapshot {
        let of_request: FxHashSet<_> = worlds.keys().copied().collect();
        let mut selection = Selection::of(request, request.players.clone(), online, &of_request);
        let mut in_chunks = forest.unwritable_player_rides();
        let mut snapshot = self.build(request, &selection, worlds, forest, online, parallel);
        loop {
            // An entity of a ride did not write, so the ride belongs to its chunk.
            let rides = forest.unwritable_player_rides();
            // A ride can add a player, which adds what it touched.
            let written = online.iter().filter(|player| {
                let id = player.gameprofile.id;
                snapshot.players.iter().any(|part| part.uuid == id)
            });
            let added: Vec<_> = written
                .filter(|player| !selection.has(player))
                .cloned()
                .collect();
            if rides == in_chunks && added.is_empty() {
                break;
            }
            in_chunks = rides;
            if !added.is_empty() {
                let players = selection.players.into_iter().chain(added).collect();
                selection = Selection::of(request, players, online, &of_request);
            }
            let worlds = std::mem::take(&mut snapshot.worlds).into_iter();
            let worlds = worlds.map(|part| (key(&part.world), part.cleared()));
            let worlds = worlds.collect();
            snapshot = self.build(request, &selection, worlds, forest, online, parallel);
        }
        self.note_unwritable(request.all, forest);
        snapshot.unwritable = forest.unwritable_places(&request.worlds);
        for part in &mut snapshot.worlds {
            let world = key(&part.world);
            let of_world = selection.chunks.iter().filter(|(other, _)| *other == world);
            part.changed = of_world.map(|(_, pos)| *pos).collect();
        }
        snapshot.players_to_save = selection.players;
        snapshot.touched = selection.touched;
        snapshot.server = request.server.clone().filter(|_| request.all);
        snapshot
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

    fn build(
        &self,
        request: &Request,
        selection: &Selection,
        mut worlds: FxHashMap<usize, WorldPart>,
        forest: &Forest,
        online: &[Arc<Player>],
        parallel: bool,
    ) -> Snapshot {
        let storage = server_storage(request);
        let places: Vec<_> = forest
            .rides
            .iter()
            .map(|ride| forest.place(ride, storage))
            .collect();
        let written = if request.all {
            self.all_places(request, forest, online, &places, &worlds)
        } else {
            self.moved_places(request, selection, forest, online, &places, &worlds)
        };

        for place in &written {
            if let Place::Chunk(world, pos) = *place
                && let Some(part) = worlds.get_mut(&world)
            {
                let live = forest
                    .live
                    .get(&world)
                    .is_some_and(|live| live.contains(&pos));
                part.records.insert(pos, (live, Vec::new()));
            }
        }
        let rides: Vec<_> = forest
            .rides
            .iter()
            .zip(&places)
            .filter_map(|(ride, place)| match *place {
                Place::Chunk(world, pos) if worlds.contains_key(&world) => {
                    written.contains(place).then_some((ride, world, pos))
                }
                _ => None,
            })
            .collect();
        let of_rides = map(parallel, &rides, |(ride, ..)| forest.records(ride.root));
        for ((_, world, pos), of_ride) in rides.iter().zip(of_rides) {
            if let Some((_, records)) = worlds
                .get_mut(world)
                .and_then(|part| part.records.get_mut(pos))
            {
                records.extend(of_ride);
            }
        }

        let mut seen = FxHashSet::default();
        let players: Vec<_> = request
            .players
            .iter()
            .chain(online)
            .filter(|player| {
                can_save(storage, player)
                    && written.contains(&Place::File(player.gameprofile.id))
                    && seen.insert(player.gameprofile.id)
            })
            .collect();
        // After the records: a vehicle that is destroyed meanwhile left its passengers in one of
        // both.
        for part in worlds.values_mut() {
            part.unread
                .collect(&part.records, |player| seen.contains(player));
        }
        let players = map(parallel, &players, |player| {
            forest.player_part(player, storage, request)
        });
        if request.all {
            for part in worlds.values_mut() {
                part.dimension = Some(part.world.capture_dimension_data());
            }
        }
        Snapshot::new(
            players,
            storage.map(|(storage, rides)| (storage.clone(), rides.clone())),
            worlds.into_values().collect(),
        )
    }

    /// Every chunk with live entities, and every file of a requested player or with a ride.
    fn all_places(
        &self,
        request: &Request,
        forest: &Forest,
        online: &[Arc<Player>],
        places: &[Place],
        worlds: &FxHashMap<usize, WorldPart>,
    ) -> FxHashSet<Place> {
        let mut written: FxHashSet<_> = places.iter().copied().collect();
        for (&world, part) in worlds {
            let live = forest.live.get(&world).into_iter().flatten().copied();
            let dormant = part.world.level.entity_chunks_with_snapshot();
            let unread = part.world.unread_entity_places();
            let unread = unread.into_iter().map(|(pos, _)| pos);
            written.extend(
                live.chain(dormant)
                    .chain(unread)
                    .map(|pos| Place::Chunk(world, pos)),
            );
        }
        let requested = request.players.iter().map(|player| player.gameprofile.id);
        written.extend(requested.map(Place::File));
        if let Some((_, rides)) = server_storage(request) {
            let unwritten = self.unwritten();
            written.extend(
                online
                    .iter()
                    .map(|player| player.gameprofile.id)
                    .filter(|id| {
                        rides.contains_key(id)
                            || unwritten.iter().any(|contents| {
                                contents.iter().any(|(place, ride)| {
                                    *place == Place::File(*id) && !ride.is_empty()
                                })
                            })
                    })
                    .map(Place::File),
            );
        }
        written
    }

    fn unwritten(&self) -> Vec<Arc<Contents>> {
        lock(&self.unwritten)
            .iter()
            .filter_map(Weak::upgrade)
            .collect()
    }

    /// The files and the chunks of the selection, and what changes with their entities. An entity that
    /// enters or leaves one of these places takes along the place where it was or is, until no
    /// written place shares an entity with a place that is not written.
    fn moved_places(
        &self,
        request: &Request,
        selection: &Selection,
        forest: &Forest,
        online: &[Arc<Player>],
        places: &[Place],
        worlds: &FxHashMap<usize, WorldPart>,
    ) -> FxHashSet<Place> {
        let players = selection.players.iter();
        let mut written: FxHashSet<_> = players
            .map(|player| Place::File(player.gameprofile.id))
            .collect();
        // The records of a chunk that is not live are its stored ones.
        let live = |(world, pos): &&ChunkPlace| {
            let live = forest.live.get(world);
            live.is_some_and(|live| live.contains(pos))
        };
        let chunks = selection.chunks.iter().filter(live);
        written.extend(chunks.map(|&(world, pos)| Place::Chunk(world, pos)));
        let Some((_, file_rides)) = server_storage(request) else {
            return written;
        };
        // What each place holds now, and what its file holds or gets.
        let mut held: Vec<(Place, Vec<Uuid>)> = Vec::new();
        for (ride, place) in forest.rides.iter().zip(places) {
            held.push((*place, forest.uuids(ride)));
        }
        for (entity, player) in &forest.saved.entities {
            held.push((Place::File(*player), vec![*entity]));
        }
        for (&world, part) in worlds {
            let unread = part.world.unread_entity_places().into_iter();
            held.extend(unread.map(|(pos, uuids)| (Place::Chunk(world, pos), uuids)));
        }
        let current = held.len();
        for player in online.iter().chain(&request.players) {
            let id = player.gameprofile.id;
            if let Some(ride) = file_rides.get(&id) {
                held.push((Place::File(id), ride.clone()));
            }
        }
        let on_disk = held.len();
        for contents in self.unwritten() {
            held.extend(contents.iter().cloned());
        }
        let of_written = |held: &[(Place, Vec<Uuid>)]| -> FxHashSet<Uuid> {
            held.iter()
                .filter(|(place, _)| written.contains(place))
                .flat_map(|(_, uuids)| uuids)
                .copied()
                .collect()
        };
        let now = of_written(&held[..current]);
        let elsewhere = held[current..].iter().any(|(place, uuids)| {
            !written.contains(place) && uuids.iter().any(|uuid| now.contains(uuid))
        });
        // Only the player files are in `held` yet, so this does not answer for a written chunk. A
        // write that waits can fail, so what it would do is not enough.
        let writes_chunks = written
            .iter()
            .any(|place| matches!(place, Place::Chunk(..)));
        let taken = selection.touched.iter();
        let taken: Vec<_> = taken.flat_map(|(_, touched)| &touched.entities).collect();
        if !writes_chunks
            && taken.is_empty()
            && !elsewhere
            && now == of_written(&held[current..on_disk])
            && of_written(&held[on_disk..]).is_subset(&now)
        {
            return written;
        }
        // The chunk of a ride takes it when the player file cannot be written.
        let mut fallbacks: FxHashMap<Place, Place> = FxHashMap::default();
        for (ride, place) in forest.rides.iter().zip(places) {
            let root = &forest.nodes[ride.root];
            fallbacks.insert(*place, Place::Chunk(root.world, root.chunk));
        }
        for (&world, part) in worlds {
            let chunks = part.world.level.entity_chunk_contents();
            held.extend(
                chunks
                    .into_iter()
                    .map(|(pos, uuids)| (Place::Chunk(world, pos), uuids)),
            );
        }

        let mut contents: FxHashMap<Place, Vec<Uuid>> = FxHashMap::default();
        let mut holders: FxHashMap<Uuid, Vec<Place>> = FxHashMap::default();
        for (place, uuids) in held {
            for uuid in &uuids {
                holders.entry(*uuid).or_default().push(place);
            }
            contents.entry(place).or_default().extend(uuids);
        }
        for uuid in taken {
            // An item that the player took is still in the chunk that stored it last.
            written.extend(holders.remove(uuid).unwrap_or_default());
        }
        let mut open: Vec<_> = written.iter().copied().collect();
        while let Some(place) = open.pop() {
            if let Some(chunk) = fallbacks.remove(&place)
                && written.insert(chunk)
            {
                open.push(chunk);
            }
            for uuid in contents.remove(&place).unwrap_or_default() {
                for holder in holders.remove(&uuid).unwrap_or_default() {
                    if written.insert(holder) {
                        open.push(holder);
                    }
                }
            }
        }
        written
    }
}

/// Which players and entities a save writes.
#[derive(Clone)]
pub struct Request {
    server: Option<Arc<Server>>,
    runtime: tokio::runtime::Handle,
    worlds: Vec<Arc<World>>,
    /// The players whose file is written also without a ride.
    players: Vec<Arc<Player>>,
    /// The terrain and the block entities of these chunks, and nothing else.
    chunks: Vec<ChunkPlace>,
    /// Everything: all live entities, the changed chunks, and the data of the worlds and of the
    /// server. Else only `players`, and what moves between them and other places.
    all: bool,
    /// Also the worlds that `/save-off` stopped.
    forced: bool,
    /// Also the worlds that close.
    closing: bool,
}

impl Request {
    pub(crate) fn of_players(server: &Arc<Server>, players: Vec<Arc<Player>>) -> Self {
        Self {
            server: Some(server.clone()),
            runtime: server.runtime.clone(),
            worlds: server.worlds.load().to_vec(),
            players,
            chunks: Vec::new(),
            all: false,
            forced: false,
            closing: false,
        }
    }

    pub(crate) fn of_chunks(server: &Arc<Server>, chunks: Vec<ChunkPlace>) -> Self {
        Self {
            chunks,
            ..Self::of_players(server, Vec::new())
        }
    }

    /// The chunks of [`Self::of_chunks`], without the entities: the records of the entities that walked
    /// between chunks would need most other chunks too. A chunk that a player touched since the choice
    /// waits for its player.
    fn terrain(&self) -> Snapshot {
        let players = self.server.iter().flat_map(|server| {
            let players = server.get_all_players().into_iter();
            players.chain(server.leaving_players())
        });
        let touched: FxHashSet<_> = players.flat_map(|player| player.touched_chunks()).collect();
        let mut worlds = self.parts();
        for chunk in self.chunks.iter().filter(|chunk| !touched.contains(chunk)) {
            if let Some(part) = worlds.get_mut(&chunk.0) {
                part.changed.push(chunk.1);
            }
        }
        worlds.retain(|_, part| !part.changed.is_empty());
        Snapshot::new(Vec::new(), None, worlds.into_values().collect())
    }

    /// Everything, as `MinecraftServer.saveEverything`.
    pub(crate) fn of_server(server: &Arc<Server>) -> Self {
        Self {
            all: true,
            forced: true,
            ..Self::of_players(server, ServerPlayerData::saved_players(server))
        }
    }

    /// Everything of the server of `world`: an entity can come from another one.
    pub(crate) fn of_world(world: &Arc<World>) -> Self {
        let mut request = world.server.upgrade().map_or_else(
            || Self {
                server: None,
                runtime: tokio::runtime::Handle::current(),
                worlds: Vec::new(),
                players: Vec::new(),
                chunks: Vec::new(),
                all: true,
                forced: true,
                closing: false,
            },
            |server| Self::of_server(&server),
        );
        if !request.worlds.iter().any(|other| Arc::ptr_eq(other, world)) {
            request.worlds.push(world.clone());
        }
        request
    }

    /// The save of a player becomes one of everything when a plugin changed the data of a world since
    /// its last write: any player can have given what the data holds, or got what it no longer holds.
    fn widened(&self) -> Self {
        let mut request = self.clone();
        let worlds = self.parts();
        let mut worlds = worlds.values();
        if let Some(server) = &self.server
            && !self.all
            && !self.players.is_empty()
            && worlds.any(|part| part.world.custom_data_changed.load(Ordering::Acquire))
        {
            request.all = true;
            for player in ServerPlayerData::saved_players(server) {
                if !request
                    .players
                    .iter()
                    .any(|other| Arc::ptr_eq(other, &player))
                {
                    request.players.push(player);
                }
            }
        }
        request
    }

    pub(crate) const fn unforced(mut self) -> Self {
        self.forced = false;
        self
    }

    pub(crate) const fn before_close(mut self) -> Self {
        self.closing = true;
        self
    }

    /// The part of each world that the save writes.
    fn parts(&self) -> FxHashMap<usize, WorldPart> {
        let kind = if self.all {
            PartKind::All
        } else {
            PartKind::Chunks
        };
        self.worlds
            .iter()
            .filter(|world| self.closing || !world.closing.load(Ordering::Acquire))
            .filter(|world| self.forced || world.level.save_enabled.load(Ordering::Relaxed))
            .map(|world| (key(world), WorldPart::new(world.clone(), kind)))
            .collect()
    }

    /// The players of the worlds, and the ones that change their world now.
    fn online(&self) -> Vec<Arc<Player>> {
        let mut online = self.players.clone();
        for world in &self.worlds {
            online.extend(world.players.load().iter().cloned());
            online.extend(world.players_in_credits.load().iter().cloned());
        }
        if let Some(server) = &self.server {
            let players = server.players.load();
            let active = players
                .iter()
                .filter(|player| !player.client.closed() && !player.get_entity().is_removed());
            online.extend(active.cloned());
            online.extend(server.leaving_players());
        }
        let mut seen = FxHashSet::default();
        online.retain(|player| seen.insert(player_key(player)));
        online
    }
}

/// What a save writes that does not write everything: the requested players and chunks, each chunk
/// that such a player touched since its last write, and each player that touched such a chunk or the
/// same entity, as a thrown stack. One without the other is a copy or a loss of what the player took
/// or gave.
#[derive(Default)]
struct Selection {
    players: Vec<Arc<Player>>,
    chunks: FxHashSet<ChunkPlace>,
    /// The chunks that this save writes with their players.
    touched: Vec<(Arc<Player>, Touched)>,
}

impl Selection {
    fn has(&self, player: &Arc<Player>) -> bool {
        self.players.iter().any(|other| Arc::ptr_eq(other, player))
    }

    /// `players` and what goes with them and with the chunks of the request. `worlds` are the worlds
    /// that the save writes.
    fn of(
        request: &Request,
        players: Vec<Arc<Player>>,
        online: &[Arc<Player>],
        worlds: &FxHashSet<usize>,
    ) -> Self {
        let mut selection = Self {
            players,
            ..Self::default()
        };
        let mut open: Vec<_> = online
            .iter()
            .filter(|player| player.client.should_persist_player_data())
            .filter_map(|player| {
                let mut touched = player.touched();
                touched.chunks.retain(|(world, _)| worlds.contains(world));
                (!touched.chunks.is_empty()).then(|| (player.clone(), touched))
            })
            .collect();
        if request.all {
            selection.touched = open;
            return selection;
        }
        let mut entities = FxHashSet::default();
        loop {
            let Self {
                players, chunks, ..
            } = &selection;
            let joined: Vec<_> = open
                .extract_if(.., |(player, touched)| {
                    players.iter().any(|other| Arc::ptr_eq(other, player))
                        || touched.chunks.iter().any(|chunk| chunks.contains(chunk))
                        || touched
                            .entities
                            .iter()
                            .any(|entity| entities.contains(entity))
                })
                .collect();
            if joined.is_empty() {
                return selection;
            }
            for (player, touched) in joined {
                selection.chunks.extend(&touched.chunks);
                entities.extend(touched.entities.iter().copied());
                if !selection.has(&player) {
                    selection.players.push(player.clone());
                }
                selection.touched.push((player, touched));
            }
        }
    }
}

fn server_storage(request: &Request) -> Option<(&Arc<PlayerDataStorage>, &Arc<FileRides>)> {
    let data = &request.server.as_ref()?.player_data_storage;
    data.storage()
        .is_save_enabled()
        .then(|| (data.storage(), data.file_rides()))
}

fn can_save(storage: Option<(&Arc<PlayerDataStorage>, &Arc<FileRides>)>, player: &Player) -> bool {
    storage.is_some() && player.client.should_persist_player_data()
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

type Contents = Vec<(Place, Vec<Uuid>)>;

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
    live: FxHashMap<usize, FxHashSet<Vector2<i32>>>,
    saved: SavedRides,
    /// The entities that the last pass could not write.
    unwritable: FxHashSet<Uuid>,
    /// The ones of `unwritable` that write again now, and the ones that newly do not.
    tried: Mutex<FxHashMap<Uuid, bool>>,
}

impl Forest {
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

    fn uuids(&self, ride: &Ride) -> Vec<Uuid> {
        let mut uuids = Vec::new();
        for &index in &ride.members {
            let node = &self.nodes[index];
            uuids.push(node.uuid);
            node.entity.get_entity().unread_passenger_uuids(&mut uuids);
        }
        uuids
    }

    /// `Entity.shouldBeSaved`: the file of its only player holds a ride. A ride that no file can
    /// hold is in the chunk of its root, also when a saved ride that did not join waits in the
    /// file: it has one place.
    fn place(
        &self,
        ride: &Ride,
        storage: Option<(&Arc<PlayerDataStorage>, &Arc<FileRides>)>,
    ) -> Place {
        let root = &self.nodes[ride.root];
        self.only_player(ride)
            .filter(|_| !self.is_ride_unwritable(ride))
            // The file of a player that still joins takes the saved ride.
            .filter(|player| {
                can_save(storage, player) && !self.saved.data.contains_key(&player.gameprofile.id)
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

    fn player_part(
        &self,
        player: &Arc<Player>,
        storage: Option<(&Arc<PlayerDataStorage>, &Arc<FileRides>)>,
        request: &Request,
    ) -> PlayerPart {
        let uuid = player.gameprofile.id;
        let node = self.players.get(&player_key(player));
        let node = node.map(|(node, _)| &self.nodes[*node]);
        let data = node.and_then(|node| self.write(node));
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
                    fallback = request
                        .worlds
                        .iter()
                        .find(|world| key(world) == root.world)
                        .map(|world| Fallback {
                            world: world.clone(),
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
    /// All live entities.
    All,
    /// The listed chunks.
    Chunks,
    /// Chunks that leave memory: the chunk system writes them.
    Unload,
}

struct WorldPart {
    world: Arc<World>,
    records: EntityChunkRecords,
    unread: UnreadEntities,
    dimension: Option<DimensionData>,
    /// The chunks whose terrain and block entities are written, if not all.
    changed: Vec<Vector2<i32>>,
    terrain: QueuedTerrain,
    /// The plugin data, the attachments, the forced chunks and the points of interest.
    files: Vec<SaveJob>,
    kind: PartKind,
    /// The chunks whose stored records are needed and do not read.
    unreadable: Vec<Vector2<i32>>,
    saving: Vec<Saving>,
}

impl WorldPart {
    fn new(world: Arc<World>, kind: PartKind) -> Self {
        Self {
            records: EntityChunkRecords::default(),
            unread: UnreadEntities::new(world.clone()),
            dimension: None,
            changed: Vec::new(),
            terrain: QueuedTerrain::default(),
            files: Vec::new(),
            kind,
            unreadable: Vec::new(),
            saving: vec![Saving::start(&world)],
            world,
        }
    }

    fn cleared(mut self) -> Self {
        self.records.clear();
        // The records go back to the world, where the next build finds them.
        self.unread = UnreadEntities::new(self.world.clone());
        self.dimension = None;
        self
    }

    async fn write(self) -> WorldOutcome {
        let Self {
            world,
            records,
            mut unread,
            dimension,
            changed: _,
            terrain,
            files: _,
            kind,
            unreadable,
            saving,
        } = self;
        let terrain = world
            .level
            .write_terrain(terrain, kind == PartKind::All)
            .await
            .map_err(|err| format!("Failed to save the chunks: {err}"));
        let positions: Vec<_> = records.keys().copied().collect();
        #[cfg(test)]
        if kind == PartKind::Unload {
            super::tests::pause_unload(&world.level, &positions).await;
        }
        let mut refused = world
            .save_entities_by_chunk(records, &mut unread, kind == PartKind::Unload)
            .await;
        drop(unread);
        refused.extend(unreadable);
        let written = match kind {
            PartKind::All => world.level.save_dirty_entity_chunks(true).await,
            PartKind::Chunks => world.level.save_entity_chunks(&positions).await,
            PartKind::Unload => Ok(()),
        };
        let mut entities = written.map_err(|err| format!("Failed to save the entities: {err}"));
        // No later save can write them.
        if !refused.is_empty() && world.closing.load(Ordering::Acquire) {
            entities = entities.and(Err(format!(
                "The live entities of {} chunks are not saved, their stored entities do not load",
                refused.len()
            )));
        }
        let mut arena_changed = false;
        let dimension = match dimension {
            Some(data) => world.write_dimension_data(data, &mut arena_changed).await,
            None => Ok(()),
        };
        drop(saving);
        WorldOutcome {
            world: key(&world),
            result: all_of([terrain, entities, dimension]),
            refused,
            arena_changed,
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

struct Fallback {
    world: Arc<World>,
    chunk: Vector2<i32>,
    /// The position of the ride, when the player data has another one.
    position: Option<Vector3<f64>>,
}

struct Snapshot {
    players: Vec<PlayerPart>,
    storage: Option<(Arc<PlayerDataStorage>, Arc<FileRides>)>,
    worlds: Vec<WorldPart>,
    contents: Arc<Contents>,
    /// The contents of the merged snapshots.
    merged: Vec<Arc<Contents>>,
    /// The entities without a record in this snapshot. Their last stored records stay.
    unwritable: Unwritable,
    /// The players whose advancements the save writes.
    players_to_save: Vec<Arc<Player>>,
    advancements: Vec<(Uuid, Result<AdvancementsCopy, String>)>,
    touched: Vec<(Arc<Player>, Touched)>,
    /// Set when the save writes everything.
    server: Option<Arc<Server>>,
    files: Vec<SaveJob>,
}

impl Snapshot {
    fn new(
        players: Vec<PlayerPart>,
        storage: Option<(Arc<PlayerDataStorage>, Arc<FileRides>)>,
        worlds: Vec<WorldPart>,
    ) -> Self {
        let mut contents: Contents = players
            .iter()
            .map(|part| (Place::File(part.uuid), part.ride.clone()))
            .collect();
        for part in &worlds {
            for (pos, (_, records)) in &part.records {
                let mut uuids = Vec::new();
                for record in records {
                    entity_record_uuids(record, &mut uuids);
                }
                part.unread.uuids(*pos, &mut uuids);
                contents.push((Place::Chunk(key(&part.world), *pos), uuids));
            }
        }
        Self {
            players,
            storage,
            worlds,
            contents: Arc::new(contents),
            merged: Vec::new(),
            unwritable: Unwritable::default(),
            players_to_save: Vec::new(),
            advancements: Vec::new(),
            touched: Vec::new(),
            server: None,
            files: Vec::new(),
        }
    }

    /// Copies what can be copied only once, because the copy clears a mark. The snapshot is
    /// written for certain now, and nothing has ticked since its first part.
    fn take_rest(&mut self, parallel: bool) {
        if let Some(server) = self.server.take() {
            self.files = server.copy_files();
        }
        for player in std::mem::take(&mut self.players_to_save) {
            if player.client.should_persist_player_data() {
                let copy = guarded("advancements", || {
                    Ok(lock(&player.advancements).copy_for_save())
                });
                let copy = copy.transpose();
                self.advancements
                    .extend(copy.map(|copy| (player.gameprofile.id, copy)));
            }
        }
        for part in &mut self.worlds {
            if part.kind == PartKind::All {
                part.files = part.world.copy_files();
            }
        }
        // Last: only the write of this snapshot frees these copies.
        for part in &mut self.worlds {
            part.terrain = match part.kind {
                PartKind::All => part.world.copy_terrain(None, parallel),
                PartKind::Chunks => part.world.copy_terrain(Some(&part.changed), parallel),
                PartKind::Unload => QueuedTerrain::default(),
            };
        }
        for (player, touched) in std::mem::take(&mut self.touched) {
            player.forget_touched(&touched);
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
                let home = (part.kind == PartKind::Unload).then(|| (part.world.clone(), pos));
                found.extend(records.into_iter().map(|record| (home.clone(), record)));
            }
        }
        for (home, record) in found {
            if let Some((world, chunk, record)) = place_stored(&unwritable, home, record) {
                self.keep_in_chunk(world, chunk, record);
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

    fn files(&self) -> Vec<Uuid> {
        self.players.iter().map(|part| part.uuid).collect()
    }

    fn is_player_save(&self) -> bool {
        let mut worlds = self.worlds.iter();
        self.files.is_empty() && worlds.all(|part| part.kind == PartKind::Chunks)
    }

    /// Adds a later player save with other players. Its chunks replace the ones of this one.
    fn merge(mut self, later: Self) -> Self {
        self.players.extend(later.players);
        self.storage = self.storage.or(later.storage);
        self.unwritable.extend(later.unwritable);
        self.merged.push(later.contents);
        self.advancements.extend(later.advancements);
        for part in later.worlds {
            let mut worlds = self.worlds.iter_mut();
            if let Some(world) = worlds.find(|world| Arc::ptr_eq(&world.world, &part.world)) {
                world.records.extend(part.records);
                world.unread.merge(part.unread);
                world.unreadable.extend(part.unreadable);
                world.saving.extend(part.saving);
                world.terrain.extend(part.terrain);
            } else {
                self.worlds.push(part);
            }
        }
        self
    }

    /// Writes the players, then the worlds, then the files of the server, as
    /// `MinecraftServer.saveEverything`.
    async fn write(mut self) -> Outcome {
        self.keep_stored().await;
        let mut outcome = Outcome::default();
        if let Some(storage) = self.storage.take()
            && !self.players.is_empty()
        {
            let mut players = std::mem::take(&mut self.players);
            let share = players.len().div_ceil(FILE_WRITERS);
            let mut writes = Vec::new();
            while !players.is_empty() {
                let rest = players.split_off(share.min(players.len()));
                let (storage, players) = (storage.clone(), std::mem::replace(&mut players, rest));
                writes.push(tokio::task::spawn_blocking(move || {
                    write_players(&storage, players)
                }));
            }
            let mut written = Vec::new();
            let mut failed = false;
            for write in writes {
                match write.await {
                    Ok(files) => written.extend(files),
                    Err(_) => failed = true,
                }
            }
            if failed {
                // Without the files, the chunks must not drop the rides. Only this write has the
                // rest.
                for part in std::mem::take(&mut self.worlds) {
                    let _ = part.world.level.write_terrain(part.terrain, false).await;
                    self.files.extend(part.files);
                }
                let _ = run(std::mem::take(&mut self.files)).await;
                return Outcome::failed();
            }
            for (uuid, error, kept) in written {
                if error.is_some()
                    // A copy: the records of a world lock before an entry of the map.
                    && let Some(held) = storage.1.get(&uuid).map(|held| held.clone())
                {
                    for part in &mut self.worlds {
                        part.unread.give_back(&held);
                    }
                }
                outcome.players.push((uuid, error));
                for (world, chunk, ride) in kept {
                    self.keep_in_chunk(world, chunk, ride);
                }
            }
        }
        // Vanilla `PlayerList.save`: after the data. The two of a player whose data did not write
        // stay old together: a reward is in the one, and its advancement in the other.
        let mut advancements = std::mem::take(&mut self.advancements);
        advancements.retain(|(player, _)| outcome.player(player).is_ok());
        outcome.advancements = write_advancements(advancements).await;
        for mut part in std::mem::take(&mut self.worlds) {
            let (world, files) = (key(&part.world), std::mem::take(&mut part.files));
            let written = AssertUnwindSafe(part.write()).catch_unwind().await;
            let mut written = written.unwrap_or_else(|_| {
                error!("The save of a world panicked");
                WorldOutcome {
                    world,
                    result: Err("The save of the world panicked".to_owned()),
                    refused: Vec::new(),
                    arena_changed: false,
                }
            });
            written.result = all_of([written.result, run(files).await]);
            outcome.worlds.push(written);
        }
        outcome.files = run(std::mem::take(&mut self.files)).await;
        outcome.arena_changed = outcome.worlds.iter().any(|world| world.arena_changed);
        outcome
    }

    fn keep_in_chunk(&mut self, world: Arc<World>, chunk: Vector2<i32>, ride: NbtCompound) {
        let index = self
            .worlds
            .iter()
            .position(|part| Arc::ptr_eq(&part.world, &world) && part.kind != PartKind::Unload)
            .unwrap_or_else(|| {
                self.worlds.push(WorldPart::new(world, PartKind::Chunks));
                self.worlds.len() - 1
            });
        let records = &mut self.worlds[index].records;
        records.entry(chunk).or_default().1.push(ride);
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

/// Splits a ride into the parts whose entities are in `held`, and the other parts.
fn split_ride(mut record: NbtCompound, held: &[Uuid]) -> (Vec<NbtCompound>, Vec<NbtCompound>) {
    let (mut kept, mut lacking) = (Vec::new(), Vec::new());
    if let Some(NbtTag::List(passengers)) = record.child_tags.remove("Passengers") {
        for passenger in passengers {
            if let NbtTag::Compound(passenger) = passenger {
                let (kept_part, lacking_part) = split_ride(passenger, held);
                kept.extend(kept_part);
                lacking.extend(lacking_part);
            }
        }
    }
    let is_held = record
        .get_uuid("UUID")
        .is_some_and(|uuid| held.contains(&uuid));
    let own = if is_held { &mut kept } else { &mut lacking };
    let passengers = std::mem::take(own);
    if !passengers.is_empty() {
        let passengers = passengers.into_iter().map(NbtTag::Compound).collect();
        record.put_list("Passengers", passengers);
    }
    own.push(record);
    (kept, lacking)
}

/// The `RootVehicle` tag with only the entities in `held`. The first one is the root, and carries
/// the ones that lost their vehicle.
fn held_root_vehicle(root_vehicle: &NbtCompound, held: &[Uuid]) -> Option<NbtCompound> {
    let (kept, _) = split_ride(root_vehicle.get_compound("Entity")?.clone(), held);
    let mut kept = kept.into_iter();
    let mut root = kept.next()?;
    let mut passengers = root.get_list("Passengers").unwrap_or_default().to_vec();
    passengers.extend(kept.map(NbtTag::Compound));
    let uuid = root.get_uuid("UUID")?;
    if !passengers.is_empty() {
        root.put_list("Passengers", passengers);
    }
    let attach = root_vehicle.get_uuid("Attach");
    let mut held_vehicle = NbtCompound::new();
    let attach = attach
        .filter(|attach| held.contains(attach))
        .unwrap_or(uuid);
    held_vehicle.put_uuid("Attach", attach);
    held_vehicle.put_compound("Entity", root);
    Some(held_vehicle)
}

/// Writes the files, and returns for each player the error and the records that the file does not
/// hold.
fn write_players(
    (storage, rides): &(Arc<PlayerDataStorage>, Arc<FileRides>),
    players: Vec<PlayerPart>,
) -> Vec<(Uuid, Option<PlayerDataError>, Vec<Kept>)> {
    let write = |part: PlayerPart| {
        let written = match part.data {
            Some(mut data) => {
                if let Some(root_vehicle) = &part.root_vehicle {
                    data.put_compound("RootVehicle", root_vehicle.clone());
                }
                storage.save_player_data(&part.uuid, data)
            }
            None => Err(PlayerDataError::Nbt(
                "the player cannot be written".to_owned(),
            )),
        };
        if let Err(err) = written {
            // The file still holds the ride of its last save. A chunk takes the rest.
            let held = rides.get(&part.uuid);
            let held = held.map(|held| held.clone()).unwrap_or_default();
            let ride = part.root_vehicle.as_ref();
            let lacking = part.fallback.zip(ride).map(|(fallback, ride)| {
                let ride = ride.get_compound("Entity").cloned();
                let lacking = ride.map(|ride| split_ride(ride, &held).1);
                let lacking = lacking.into_iter().flatten();
                lacking
                    .map(|mut record| {
                        if let Some(position) = fallback.position {
                            place_record(&mut record, position);
                        }
                        (fallback.world.clone(), fallback.chunk, record)
                    })
                    .collect()
            });
            return (part.uuid, Some(err), lacking.unwrap_or_default());
        }
        if part.ride.is_empty() {
            rides.remove(&part.uuid);
        } else {
            rides.insert(part.uuid, part.ride);
        }
        (part.uuid, None, part.moved)
    };
    players.into_iter().map(write).collect()
}

/// Returns the errors.
async fn write_advancements(
    copies: Vec<(Uuid, Result<AdvancementsCopy, String>)>,
) -> Vec<(Uuid, String)> {
    let share = copies.len().div_ceil(FILE_WRITERS).max(1);
    let mut copies = copies.into_iter();
    let mut writes = Vec::new();
    loop {
        let share: Vec<_> = copies.by_ref().take(share).collect();
        if share.is_empty() {
            break;
        }
        writes.push(tokio::task::spawn_blocking(move || {
            let write = |(player, copy): (Uuid, Result<AdvancementsCopy, String>)| {
                let written = copy.and_then(|copy| {
                    guarded("advancements", || {
                        copy.write().map_err(|err| err.to_string())
                    })
                });
                let error = written.err()?;
                Some((player, format!("The advancements of {player}: {error}")))
            };
            share.into_iter().filter_map(write).collect::<Vec<_>>()
        }));
    }
    let mut errors = Vec::new();
    for write in writes {
        errors.extend(write.await.unwrap_or_else(|err| {
            vec![(
                Uuid::nil(),
                format!("The write of advancements failed: {err}"),
            )]
        }));
    }
    errors
}

#[derive(Clone)]
struct WorldOutcome {
    world: usize,
    result: Result<(), String>,
    /// The chunks whose stored entities do not load. Their live entities are not saved.
    refused: Vec<Vector2<i32>>,
    arena_changed: bool,
}

/// What a write did.
pub struct Outcome {
    players: Vec<(Uuid, Option<PlayerDataError>)>,
    /// The errors of the advancements.
    advancements: Vec<(Uuid, String)>,
    worlds: Vec<WorldOutcome>,
    /// The result for the files of the server.
    files: Result<(), String>,
    /// The arena of the dragon changed during the write, so its fight is not saved.
    arena_changed: bool,
    failed: bool,
}

impl Default for Outcome {
    fn default() -> Self {
        Self {
            players: Vec::new(),
            advancements: Vec::new(),
            worlds: Vec::new(),
            files: Ok(()),
            arena_changed: false,
            failed: false,
        }
    }
}

impl Outcome {
    fn failed() -> Self {
        Self {
            failed: true,
            ..Self::default()
        }
    }

    /// The outcome for the snapshot with these player files.
    fn of_files(&mut self, files: &[Uuid]) -> Self {
        Self {
            players: self
                .players
                .extract_if(.., |(player, _)| files.contains(player))
                .collect(),
            advancements: self.advancements.clone(),
            worlds: self.worlds.clone(),
            files: self.files.clone(),
            arena_changed: self.arena_changed,
            failed: self.failed,
        }
    }

    fn player(&self, uuid: &Uuid) -> Result<(), String> {
        let error = self.players.iter().find(|(player, _)| player == uuid);
        match error {
            Some((_, Some(error))) => Err(error.to_string()),
            _ if self.failed => Err("The save failed".to_owned()),
            _ => Ok(()),
        }
    }

    /// The errors of all parts.
    pub(crate) fn result(&self) -> Result<(), String> {
        if self.failed {
            return Err("The save failed".to_owned());
        }
        let players = self.players.iter().map(|(player, error)| {
            let error = error.as_ref();
            error.map_or(Ok(()), |error| {
                Err(format!("The data of {player}: {error}"))
            })
        });
        let advancements = self.advancements.iter();
        let advancements = advancements.map(|(_, error)| Err(error.clone()));
        let worlds = self.worlds.iter().map(|world| world.result.clone());
        all_of(
            players
                .chain(advancements)
                .chain(worlds)
                .chain([self.files.clone()]),
        )
    }

    /// Whether the file of the player is written.
    pub(crate) fn has_file(&self, player: &Player) -> bool {
        self.players
            .iter()
            .any(|(uuid, error)| *uuid == player.gameprofile.id && error.is_none())
    }

    pub(crate) fn advancements_of(&self, player: &Player) -> Result<(), String> {
        let errors = self.advancements.iter();
        let mut errors = errors.filter(|(uuid, _)| *uuid == player.gameprofile.id);
        errors
            .next()
            .map_or(Ok(()), |(_, error)| Err(error.clone()))
    }

    /// The error of the file of the player.
    pub(crate) fn take_error(&mut self, player: &Player) -> Result<(), PlayerDataError> {
        if self.failed {
            return Err(PlayerDataError::Io(std::io::Error::other(
                "The save failed",
            )));
        }
        let id = player.gameprofile.id;
        let mut players = self.players.iter_mut();
        let error = players.find(|(uuid, _)| *uuid == id);
        error
            .and_then(|(_, error)| error.take())
            .map_or(Ok(()), Err)
    }

    pub(crate) fn world(&self, world: &Arc<World>) -> Result<(), String> {
        if self.failed {
            return Err("The save failed".to_owned());
        }
        let outcome = self
            .worlds
            .iter()
            .find(|outcome| outcome.world == key(world));
        outcome.map_or(Ok(()), |outcome| outcome.result.clone())
    }
}
