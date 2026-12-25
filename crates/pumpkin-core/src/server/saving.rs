//! What starts a save: the autosave timer, `/save-all`, the unload of a world and the stop. [`snapshot`](crate::world::snapshot) takes and writes it.

use std::collections::HashSet;
use std::sync::atomic::Ordering;
use std::sync::{Arc, Mutex, PoisonError};

use tracing::error;

use super::Server;
use crate::plugin::api::events::world::{
    world_load::{WorldLoadEvent, WorldUnloadEvent},
    world_save::WorldSaveEvent,
};
use crate::world::World;
use crate::world::snapshot::{
    Outcome, Periodic, Request, SaveJob, all_of, copied, key,
};

/// When the ticks save.
#[derive(Default)]
pub struct SaveTimer {
    since_autosave: u64,
}

impl Server {
    /// Vanilla `MinecraftServer.tickServer` counts the ticks to the autosave, also of a frozen game.
    pub(crate) fn tick_saves(self: &Arc<Self>) {
        let mut timer = self
            .save_timer
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let interval = self.advanced_config.world.autosave_ticks;
        if interval == 0 {
            return;
        }
        timer.since_autosave += 1;
        if timer.since_autosave >= interval {
            timer.since_autosave = 0;
            drop(timer);
            self.autosave();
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
            tokio::time::sleep(std::time::Duration::from_millis(1)).await;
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
        for player in self.player_data_storage.saved_players(self) {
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
        let result = all_of([outcome.result()].into_iter().chain(fights));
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

        // The handlers can still store data in the world, or cancel.
        let event = WorldUnloadEvent::new(world.clone());
        if self.plugin_manager.fire(&server, event).await.cancelled {
            return Err(failed("a plugin cancelled it".to_owned()));
        }
        if let Err(err) = world.save_for_shutdown().await {
            let event = WorldLoadEvent::new(world);
            self.plugin_manager.fire(&server, event).await;
            return Err(failed(err));
        }
        world.close_storage().await;
        // A handler that still runs can reopen a region after the storage closed.
        world.level.flush_all_regions().await;
        if !Arc::ptr_eq(&world.level_info, &self.level_info)
            && let Err(err) = self.save_world_spawn(&world)
        {
            error!("Failed to save level.dat for {name}: {err}");
        }
        // Break the Level-to-World reference after the last callback.
        world.level.world_portal.store(Arc::new(None));
        self.worlds.rcu(|worlds| {
            let mut worlds = (**worlds).clone();
            worlds.retain(|other| !Arc::ptr_eq(other, &world));
            worlds
        });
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
