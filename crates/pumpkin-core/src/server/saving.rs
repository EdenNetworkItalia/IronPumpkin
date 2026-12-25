//! What starts a save: the autosave timer, the eager save of changed chunks, `/save-all`, the
//! unload of a world and the stop. [`snapshot`](crate::world::snapshot) takes and writes it.

use std::collections::HashSet;
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use pumpkin_world::level::Level;
use rustc_hash::FxHashMap;
use tracing::error;

use pumpkin_data::dimension::Dimension;

use super::{Server, same_folder};
use crate::data::player_server::ServerPlayerData;
use crate::entity::player::Player;
use crate::plugin::api::events::world::{
    world_load::{WorldLoadEvent, WorldUnloadEvent},
    world_save::WorldSaveEvent,
};
use crate::world::World;
use crate::world::snapshot::{
    ChunkPlace, Outcome, Periodic, PeriodicSave, Request, SaveJob, all_of, copied, key,
};

/// Vanilla `ChunkMap.saveChunksEagerly`: the most chunks in one tick.
const EAGER_CHUNKS_PER_TICK: usize = 20;
/// Vanilla `ChunkMap.EAGER_CHUNK_SAVE_COOLDOWN_IN_MILLIS`: the least time between two eager saves
/// of a chunk.
const EAGER_COOLDOWN: Duration = Duration::from_secs(10);
/// The ticks between two searches for changed chunks, and for players whose chunks unloaded.
const SEARCH_TICKS: u64 = 20;

/// When the ticks save.
#[derive(Default)]
pub struct SaveTimer {
    ticks: u64,
    since_autosave: u64,
    /// The changed chunks that the next ticks save.
    changed: Vec<ChunkPlace>,
    /// The end of the cooldown of each chunk that an eager save wrote.
    cooldown: FxHashMap<ChunkPlace, Instant>,
}

impl Server {
    /// Vanilla `MinecraftServer.tickServer` counts the ticks to the autosave, also of a frozen game.
    pub(crate) fn tick_saves(self: &Arc<Self>) {
        let mut timer = self
            .save_timer
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        timer.ticks = timer.ticks.wrapping_add(1);
        if timer.ticks.is_multiple_of(SEARCH_TICKS) {
            self.save_users_of_unloaded_chunks();
        }
        let interval = self.advanced_config.world.autosave_ticks;
        if interval == 0 {
            return;
        }
        timer.since_autosave += 1;
        if timer.since_autosave >= interval {
            timer.since_autosave = 0;
            drop(timer);
            self.autosave();
        } else {
            self.save_chunks_eagerly(&mut timer);
        }
    }

    #[cfg(test)]
    pub(crate) fn autosave_at_next_tick(&self) {
        self.save_timer.lock().unwrap().since_autosave = u64::MAX - 1;
    }

    /// Runs the tick of an autosave and waits for the save that it starts.
    #[cfg(test)]
    pub(crate) async fn run_autosave(self: &Arc<Self>) {
        self.autosave_at_next_tick();
        self.tick_saves();
        while self.saves.runs_periodic() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    /// Vanilla `MinecraftServer.autoSave`. It writes nothing while `/save-off` holds all worlds: the
    /// files of a backup fit together then, and a crash gives back one moment.
    fn autosave(self: &Arc<Self>) {
        let worlds = self.worlds.load();
        if !worlds.iter().any(|world| world.saves_on_its_own()) {
            return;
        }
        let Some(running) = self.saves.start_periodic(Periodic::Everything) else {
            return;
        };
        let server = self.clone();
        self.spawn_task(async move {
            if let Err(err) = server.save_everything(false).await.result() {
                error!("The autosave failed: {err}");
            }
            drop(running);
        });
    }

    fn save_users_of_unloaded_chunks(self: &Arc<Self>) {
        let mut players = ServerPlayerData::saved_players(self);
        players.retain(|player| player.take_unload_note());
        if !players.is_empty() {
            self.save_in_background(Request::of_players(self, players), None);
        }
    }

    fn save_in_background(self: &Arc<Self>, request: Request, running: Option<PeriodicSave>) {
        let saves = self.saves.clone();
        self.spawn_task(async move {
            if let Err(err) = saves.save(request).await.result() {
                error!("A save between two autosaves failed: {err}");
            }
            drop(running);
        });
    }

    /// Vanilla `ChunkMap.saveChunksEagerly`: the terrain and the block entities. A chunk that an
    /// online player touched waits for the next save of this player: in vanilla, a crash after the
    /// eager save copies a stack that the player put into a chest, or a block that it placed.
    fn save_chunks_eagerly(self: &Arc<Self>, timer: &mut SaveTimer) {
        let SaveTimer {
            ticks,
            changed,
            cooldown,
            ..
        } = timer;
        if changed.is_empty() && ticks.is_multiple_of(SEARCH_TICKS) {
            let now = Instant::now();
            cooldown.retain(|_, end| *end > now);
            let players = self.get_all_players();
            let touched: HashSet<_> = players
                .iter()
                .flat_map(|player| player.touched_chunks())
                .collect();
            for world in self.worlds.load().iter() {
                if world.saves_on_its_own() {
                    let chunks = world.changed_chunks().into_iter();
                    let chunks = chunks.map(|pos| (key(world), pos));
                    changed.extend(
                        chunks.filter(|chunk| {
                            !cooldown.contains_key(chunk) && !touched.contains(chunk)
                        }),
                    );
                }
            }
        }
        if changed.is_empty() {
            return;
        }
        // The last one is not on the disk yet.
        let Some(running) = self.saves.start_periodic(Periodic::Eager) else {
            return;
        };
        let rest = changed.len().saturating_sub(EAGER_CHUNKS_PER_TICK);
        let chunks = changed.split_off(rest);
        let end = Instant::now() + EAGER_COOLDOWN;
        cooldown.extend(chunks.iter().map(|chunk| (*chunk, end)));
        self.save_in_background(Request::of_chunks(self, chunks), Some(running));
    }

    /// Vanilla `MinecraftServer.saveEverything`, with the worlds that `/save-off` holds if `forced`.
    /// The events fire before the snapshot, so it has what their handlers store.
    pub(crate) async fn save_everything(self: &Arc<Self>, forced: bool) -> Outcome {
        for world in self.worlds.load().iter() {
            if forced || world.saves_on_its_own() {
                let event = WorldSaveEvent::new(format!("{:?}", world.dimension));
                self.plugin_manager.fire(self, event).await;
            }
        }
        let request = Request::of_server(self);
        let request = if forced { request } else { request.unforced() };
        let outcome = self.saves.save(request).await;
        for player in ServerPlayerData::saved_players(self) {
            if outcome.has_file(&player) {
                self.player_data_storage.fire_save_to_file(&player);
            }
        }
        outcome
    }

    /// Saves everything. It returns once all of it is on the disk, or with the errors of all parts.
    pub async fn save_all(&self) -> Result<(), String> {
        let Some(server) = self.shared() else {
            return Err("No world is loaded".to_owned());
        };
        self.management_hub.broadcast_server_saving();
        let outcome = server.save_everything(true).await;
        let worlds = self.worlds.load_full();
        let fights = worlds.iter().map(|world| world.check_dragon_fight());
        let result = all_of(std::iter::once(outcome.result()).chain(fights));
        match &result {
            Ok(()) => self.management_hub.broadcast_server_saved(),
            Err(err) => error!("The save failed: {err}"),
        }
        result
    }

    pub async fn unload_world(&self, name: &str) -> Result<(), String> {
        let world = self
            .get_world_by_name(name)
            .ok_or_else(|| format!("World '{name}' not found"))?;
        let worlds = self.worlds.load_full();
        if worlds
            .first()
            .is_some_and(|first| Arc::ptr_eq(first, &world))
        {
            return Err("Cannot unload the primary/default world".to_string());
        }
        let failed = |err| format!("Cannot unload world '{name}': {err}");
        let players = world.players.load().len() + world.players_in_credits.load().len();
        if players > 0 {
            return Err(failed(format!("{players} players are still in this world")));
        }
        let server = self.shared().ok_or("No world is loaded")?;

        if !self.start_closing(&world) {
            return Err(failed("it closes already".to_owned()));
        }
        // A task of the server: the stop waits for it, and a caller that goes away does not end it
        // between two files.
        let closing = world.clone();
        let task = self.spawn_task(async move { server.close_world(&closing).await });
        let result = task
            .await
            .unwrap_or_else(|err| Err(format!("the unload failed: {err}")));
        self.closing_worlds()
            .retain(|other| !Arc::ptr_eq(other, &world));
        result.map_err(failed)
    }

    async fn close_world(self: &Arc<Self>, world: &Arc<World>) -> Result<(), String> {
        // The handlers can still store data in the world, or cancel.
        let event = WorldUnloadEvent::new(world.clone());
        if self.plugin_manager.fire(self, event).await.cancelled {
            return Err("a plugin cancelled it".to_owned());
        }
        if let Err(err) = world.save_and_leave(self).await {
            let event = WorldLoadEvent::new(world.clone());
            self.plugin_manager.fire(self, event).await;
            return Err(err);
        }
        world.close_storage().await;
        // A handler that still runs can reopen a region after the storage closed.
        world.level.flush_all_regions().await;
        if !Arc::ptr_eq(&world.level_info, &self.level_info)
            && let Err(err) = self.save_world_spawn(world)
        {
            error!("Failed to save level.dat of an unloaded world: {err}");
        }
        // Break the Level-to-World reference after the last callback.
        world.level.world_portal.store(Arc::new(None));
        Ok(())
    }

    fn closing_worlds(&self) -> MutexGuard<'_, Vec<Arc<World>>> {
        self.closing_worlds
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// `false` when the world closes already.
    fn start_closing(&self, world: &Arc<World>) -> bool {
        let mut closing = self.closing_worlds();
        let starts = !closing.iter().any(|other| Arc::ptr_eq(other, world));
        if starts {
            closing.push(world.clone());
        }
        starts
    }

    /// Two levels on the same files would write over each other. Ask after a look at the loaded
    /// worlds: a world is here before it leaves them.
    pub(super) fn check_not_closing(
        &self,
        path: &Path,
        dimension: &Dimension,
    ) -> Result<(), String> {
        let folder = Level::dimension_folder(path, dimension);
        let closes = self
            .closing_worlds()
            .iter()
            .any(|world| same_folder(&world.level.level_folder.dim_folder, &folder));
        if closes {
            return Err(format!("the world at {} still closes", path.display()));
        }
        Ok(())
    }

    /// The players that leave and whose last save has not run. They are in no world any more, and
    /// the chunks that they touched must not reach the disk without their files.
    pub(crate) fn leaving_players(&self) -> Vec<Arc<Player>> {
        let mut players = self.online_profiles.players();
        players.retain(|player| player.is_leaving() && !player.touched_chunks().is_empty());
        players
    }

    /// Fires the unload of each world, as `NeoForge` does in `MinecraftServer.stopServer`. The last
    /// save comes after it.
    pub(crate) async fn fire_unload_events(self: &Arc<Self>) {
        for world in self.worlds.load_full().iter() {
            let event = WorldUnloadEvent::new(world.clone());
            self.plugin_manager.fire(self, event).await;
        }
    }

    /// Takes the world out of the list, and returns its place there. `None` when it is not in it.
    pub(crate) fn take_out(&self, world: &Arc<World>) -> Option<usize> {
        let mut index = None;
        self.worlds.rcu(|worlds| {
            let mut worlds = (**worlds).clone();
            index = worlds.iter().position(|other| Arc::ptr_eq(other, world));
            if let Some(index) = index {
                worlds.remove(index);
            }
            worlds
        });
        index
    }

    pub(crate) fn put_back(&self, index: usize, world: &Arc<World>) {
        self.worlds.rcu(|worlds| {
            let mut worlds = (**worlds).clone();
            worlds.insert(index.min(worlds.len()), world.clone());
            worlds
        });
    }

    /// The copies of the files that belong to no world: `level.dat`, the maps and the saved data.
    pub(crate) fn copy_files(self: &Arc<Self>) -> Vec<SaveJob> {
        // `level.dat` has the game time of the timers in the saved data. In the vanilla order it is
        // the first.
        let mut jobs = vec![copied("level.dat", || self.copy_world_info())];
        let mut folders = HashSet::from([Arc::as_ptr(&self.level_info)]);
        for world in self.worlds.load().iter() {
            if folders.insert(Arc::as_ptr(&world.level_info)) {
                let (server, world) = (self.clone(), world.clone());
                jobs.push(Box::new(move || {
                    let folder = world.level.level_folder.root_folder.display();
                    server
                        .save_world_spawn(&world)
                        .map_err(|err| format!("level.dat in {folder}: {err}"))
                }));
            }
        }
        jobs.push(copied("the maps", || self.map_manager.copy_changed()));
        jobs.push(copied("the saved data", || self.copy_saved_data()));
        jobs
    }

    fn copy_world_info(self: &Arc<Self>) -> SaveJob {
        let (server, times) = (self.clone(), self.saved_times());
        Box::new(move || {
            // The rest of the data is the last one: a command can write it before this job runs.
            server
                .write_world_info(times)
                .map_err(|err| format!("level.dat: {err}"))
        })
    }
}

impl World {
    /// Whether the periodic saves write this world.
    pub(crate) fn saves_on_its_own(&self) -> bool {
        self.level.save_enabled.load(Ordering::Relaxed) && !self.closing.load(Ordering::Acquire)
    }
}

pub type SharedTimer = Mutex<SaveTimer>;
