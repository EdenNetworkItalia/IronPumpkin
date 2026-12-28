//! What starts a save of the whole server: the autosave timer, a player that left or a chunk that
//! unloaded, `/save-all`, the unload of a world and the stop. [`snapshot`](crate::world::snapshot)
//! takes and writes it.

use std::collections::{BTreeMap, HashSet};
use std::path::Path;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use std::time::{Duration, Instant};

use pumpkin_world::level::Level;
use pumpkin_world::world_info::anvil::AnvilLevelInfo;
use tracing::{error, info};

use pumpkin_data::dimension::Dimension;
use pumpkin_util::text::{TextComponent, color::NamedColor};

use super::{Server, same_folder};
use crate::plugin::api::events::world::{
    world_load::{WorldLoadEvent, WorldUnloadEvent},
    world_save::WorldSaveEvent,
};
use crate::world::World;
use crate::world::snapshot::{HELD, IN_TICK, Outcome, Request, SaveJob, Wait, all_of, copied};

/// The least time between two saves that players that left or unloaded chunks start.
const ASKED_INTERVAL: Duration = Duration::from_secs(30);

/// The unloaded chunks that wait for a save before one starts at once: about 290 MiB, because a chunk
/// of new terrain takes 72 KiB on average. 50 players that fly over new terrain leave about 3600 in
/// [`ASKED_INTERVAL`], so they do not reach it.
const MAX_WAITING_CHUNKS: usize = 4096;

/// When the ticks save.
#[derive(Default)]
pub struct SaveTimer {
    since_autosave: u64,
    last_start: Option<Instant>,
    /// What the saves that a tick started could not write, each with its error.
    failures: BTreeMap<String, String>,
}

impl SaveTimer {
    /// Whether a save starts before the autosave, for what waits in memory.
    fn is_time_for(&self, chunks: usize, is_asked: bool) -> bool {
        let is_early = |start: Instant| start.elapsed() < ASKED_INTERVAL;
        // The chunks of a disk that does not write wait on, and each tick would save again.
        chunks >= MAX_WAITING_CHUNKS && self.failures.is_empty()
            || (chunks > 0 || is_asked) && !self.last_start.is_some_and(is_early)
    }

    /// Notes what a save could not write. Returns the messages for what the save before it wrote or
    /// could not write for another reason, and for what is written again.
    fn note(&mut self, outcome: &Outcome) -> (Vec<String>, Vec<String>) {
        let failures = outcome.failures();
        let failed = failures
            .iter()
            .filter(|(what, error)| self.failures.get(*what) != Some(*error))
            .map(|(what, error)| format!("The server cannot save {what}: {error}"))
            .collect();
        if !outcome.has_written() {
            // It says nothing about the single files.
            self.failures.extend(failures);
            return (failed, Vec::new());
        }
        let before = std::mem::replace(&mut self.failures, failures);
        let written = before
            .into_keys()
            .filter(|what| !self.failures.contains_key(what))
            .map(|what| format!("The server saves {what} again"))
            .collect();
        (failed, written)
    }
}

/// Ends the closing of a world, also after a panic. A caller of the unload can go away before.
struct ClosingWorld {
    server: Arc<Server>,
    world: Arc<World>,
}

impl Drop for ClosingWorld {
    fn drop(&mut self) {
        self.server
            .closing_worlds()
            .retain(|other| !Arc::ptr_eq(other, &self.world));
    }
}

impl Server {
    /// Vanilla `MinecraftServer.tickServer` counts the ticks to the autosave, also of a frozen game.
    pub(crate) fn tick_saves(self: &Arc<Self>) {
        let interval = self.advanced_config.world.autosave_ticks;
        let mut timer = self.save_timer();
        timer.since_autosave = timer.since_autosave.saturating_add(1);
        if self.is_saving_off() {
            return;
        }
        let is_due = interval != 0 && timer.since_autosave >= interval;
        let worlds = self.worlds.load();
        let chunks: usize = worlds.iter().map(|w| w.level.waiting_chunks()).sum();
        if !is_due && !timer.is_time_for(chunks, self.saves.is_asked()) {
            return;
        }
        let Some(running) = self.saves.start_background() else {
            if is_due {
                timer.since_autosave = 0;
                self.saves.note_skipped();
            }
            return;
        };
        timer.since_autosave = 0;
        timer.last_start = Some(Instant::now());
        let server = self.clone();
        self.spawn_task(async move {
            let outcome = server.save_everything(Wait::Background).await;
            let (failed, written) = server.save_timer().note(&outcome);
            for message in failed {
                error!("{message}");
                server.tell_operators(message, NamedColor::Red);
            }
            for message in written {
                info!("{message}");
                server.tell_operators(message, NamedColor::Green);
            }
            drop(running);
        });
    }

    fn tell_operators(&self, message: String, color: NamedColor) {
        let message = TextComponent::text(message).color_named(color);
        for player in self.get_all_players() {
            if player.permission_lvl.load() >= self.basic_config.op_permission_level {
                player.send_system_message(&message);
            }
        }
    }

    fn save_timer(&self) -> MutexGuard<'_, SaveTimer> {
        self.save_timer
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[cfg(test)]
    pub(crate) fn autosave_at_next_tick(&self) {
        self.save_timer().since_autosave = u64::MAX - 1;
    }

    /// As after a save: waiting leaves and unloads start the next one in 30 s.
    #[cfg(test)]
    pub(crate) fn delay_asked_saves(&self) {
        self.save_timer().last_start = Some(Instant::now());
    }

    /// Runs the tick of an autosave and waits for the save that it starts.
    #[cfg(test)]
    pub(crate) async fn run_autosave(self: &Arc<Self>) {
        self.autosave_at_next_tick();
        self.tick_saves();
        self.end_autosave().await;
    }

    #[cfg(test)]
    pub(crate) async fn end_autosave(&self) {
        while self.saves.runs_background() {
            tokio::time::sleep(Duration::from_millis(1)).await;
        }
    }

    /// Whether `/save-off` stopped the saves that the ticks start.
    #[must_use]
    pub fn is_saving_off(&self) -> bool {
        self.saving_off.load(Ordering::Acquire)
    }

    /// `/save-off` and `/save-on`. Returns whether it changed.
    pub fn set_saving_off(&self, off: bool) -> bool {
        self.saving_off.swap(off, Ordering::AcqRel) != off
    }

    /// Vanilla `MinecraftServer.saveEverything`. The events fire before the snapshot, so it has what
    /// their handlers store.
    pub(crate) async fn save_everything(self: &Arc<Self>, wait: Wait) -> Outcome {
        for world in self.worlds.load().iter() {
            let event = WorldSaveEvent::new(format!("{:?}", world.dimension));
            self.plugin_manager.fire(self, event).await;
        }
        self.saves.save(Request::of_server(self), wait).await
    }

    /// Saves everything. It returns once all of it is on the disk, or with the errors of all parts.
    ///
    /// The snapshot is taken at the end of a tick. A caller that the tick waits for, as an event
    /// handler, gets an error at once: the save runs after the tick, and the log has its errors.
    pub async fn save_all(&self) -> Result<(), String> {
        self.save_and_report(Wait::Short).await
    }

    /// Whether the tick does not wait for this caller, so that it can wait for [`Self::save_all`].
    #[must_use]
    pub fn can_wait_for_save(&self) -> bool {
        !self.saves.is_inside()
    }

    /// [`Self::save_all`] for a task that no tick waits for.
    pub(crate) async fn save_all_in_task(&self) -> Result<(), String> {
        self.save_and_report(Wait::ForTick).await
    }

    async fn save_and_report(&self, wait: Wait) -> Result<(), String> {
        let Some(server) = self.shared() else {
            return Err("No world is loaded".to_owned());
        };
        self.management_hub.broadcast_server_saving();
        let outcome = server.save_everything(wait).await;
        let worlds = self.worlds.load_full();
        let fights = worlds.iter().map(|world| world.check_dragon_fight());
        let result = all_of(std::iter::once(outcome.result()).chain(fights));
        if result.is_ok() {
            self.management_hub.broadcast_server_saved();
        }
        result
    }

    /// Saves the whole server and takes the world out of it. A caller that the tick waits for, as an
    /// event handler, gets an error: call it from a task.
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
        // Before the unload event.
        if self.is_saving_off() {
            return Err(failed(HELD.to_owned()));
        }
        if self.saves.is_inside() {
            return Err(failed(IN_TICK.to_owned()));
        }
        let server = self.shared().ok_or("No world is loaded")?;

        if !self.start_closing(&world) {
            return Err(failed("it closes already".to_owned()));
        }
        // A task of the server: the stop waits for it, and a caller that goes away does not end it
        // between two files.
        let closing = ClosingWorld { server, world };
        let task = self.spawn_task(async move { closing.server.close_world(&closing.world).await });
        task.await
            .unwrap_or_else(|err| Err(format!("the unload failed: {err}")))
            .map_err(failed)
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
        world.close_storage(true).await;
        // A handler that still runs can reopen a region after the storage closed.
        world.level.flush_all_regions().await;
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
                let mut info = (**world.level_info.load()).clone();
                info.time = world.get_world_age();
                let folder = world.level.level_folder.root_folder.clone();
                jobs.push(Box::new(move || {
                    AnvilLevelInfo::write_spawn(&info, &folder)
                        .map_err(|err| format!("level.dat in {}: {err}", folder.display()))
                }));
            }
        }
        jobs.push(copied("the maps", || self.map_manager.copy_changed()));
        jobs.push(copied("the saved data", || self.copy_saved_data()));
        jobs
    }

    fn copy_world_info(self: &Arc<Self>) -> SaveJob {
        let mut info = (**self.level_info.load()).clone();
        let worlds = self.worlds.load();
        let overworld = worlds.iter().find(|world| {
            world.dimension == Dimension::OVERWORLD
                && Arc::ptr_eq(&world.level_info, &self.level_info)
        });
        if let Some(overworld) = overworld {
            info.day_time = overworld.get_time_of_day();
            info.time = overworld.get_world_age();
        }
        let server = self.clone();
        Box::new(move || {
            let folder = server.basic_config.get_world_path();
            let written = server.world_info_writer.write_world_info(&info, &folder);
            written.map_err(|err| format!("level.dat: {err}"))
        })
    }
}

pub type SharedTimer = Mutex<SaveTimer>;

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn waiting_leaves_and_chunks_start_a_save_at_most_each_30_s() {
        let mut timer = SaveTimer::default();
        assert!(!timer.is_time_for(0, false));
        assert!(timer.is_time_for(0, true) && timer.is_time_for(1, false));
        timer.last_start = Some(Instant::now());
        assert!(!timer.is_time_for(0, true) && !timer.is_time_for(MAX_WAITING_CHUNKS - 1, true));
        assert!(timer.is_time_for(MAX_WAITING_CHUNKS, false));
        let failures = &mut timer.failures;
        failures.insert("the game".to_owned(), "the disk is full".to_owned());
        assert!(!timer.is_time_for(MAX_WAITING_CHUNKS, false));
        timer.last_start = Instant::now().checked_sub(ASKED_INTERVAL);
        assert!(timer.is_time_for(0, true));
    }
}
