use crate::{
    entity::{NBTStorage, player::Player},
    server::Server,
    world::World,
};
use crossbeam::atomic::AtomicCell;
use dashmap::DashMap;
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_world::data::player_data::{PlayerDataError, PlayerDataStorage};
use std::sync::{
    Arc,
    atomic::{AtomicU64, Ordering},
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use tracing::{debug, error};
use uuid::Uuid;

/// The UUIDs of the entities in `RootVehicle.Entity`, the root with its passengers.
fn saved_ride_uuids(nbt: &NbtCompound) -> Vec<Uuid> {
    fn collect(entity: &NbtCompound, uuids: &mut Vec<Uuid>) {
        uuids.extend(entity.get_uuid("UUID"));
        for passenger in entity.get_list("Passengers").into_iter().flatten() {
            if let Some(passenger) = passenger.extract_compound() {
                collect(passenger, uuids);
            }
        }
    }
    let mut uuids = Vec::new();
    if let Some(root) = nbt
        .get_compound("RootVehicle")
        .and_then(|root_vehicle| root_vehicle.get_compound("Entity"))
    {
        collect(root, &mut uuids);
    }
    uuids
}

/// What the file of a player holds.
#[derive(Default)]
struct SavedFile {
    order: u64,
    /// The entities of `RootVehicle.Entity`.
    ride: Vec<Uuid>,
    /// Entities that left `ride` and that no chunk saved since.
    dropped: Vec<Uuid>,
}

/// Orders the writes of the player files: they run on several threads, and an older snapshot must
/// not replace a newer one.
#[derive(Default)]
struct SaveOrder {
    last: AtomicU64,
    files: DashMap<Uuid, SavedFile>,
}

impl SaveOrder {
    /// The order of a snapshot that starts now.
    fn next(&self) -> u64 {
        self.last.fetch_add(1, Ordering::Relaxed) + 1
    }

    /// Writes the snapshot unless the file holds a newer one. Returns whether it wrote.
    fn write(
        &self,
        storage: &PlayerDataStorage,
        uuid: &Uuid,
        order: u64,
        nbt: NbtCompound,
    ) -> Result<bool, PlayerDataError> {
        let mut file = self.files.entry(*uuid).or_default();
        if file.order > order {
            return Ok(false);
        }
        let ride = saved_ride_uuids(&nbt);
        storage.save_player_data(uuid, nbt)?;
        file.order = order;
        let old = std::mem::replace(&mut file.ride, ride);
        file.dropped.extend(old);
        let SavedFile { ride, dropped, .. } = &mut *file;
        dropped.retain(|entity| !ride.contains(entity));
        Ok(true)
    }

    /// Notes the ride of a file that was read from the disk.
    fn note_loaded(&self, uuid: &Uuid, nbt: &NbtCompound) {
        let ride = saved_ride_uuids(nbt);
        if !ride.is_empty() {
            let mut file = self.files.entry(*uuid).or_default();
            if file.order == 0 {
                file.ride = ride;
            }
        }
    }

    /// Writes the chunks of the entities that the file of the player no longer holds. Vanilla
    /// `MinecraftServer.saveEverything` saves the chunks right after the players. The autosave does
    /// not write live entities, so without this a crash loses a vehicle that the player left.
    async fn save_dropped(&self, worlds: &[Arc<World>], uuid: &Uuid) {
        let dropped = self
            .files
            .get_mut(uuid)
            .map(|mut file| std::mem::take(&mut file.dropped))
            .unwrap_or_default();
        if dropped.is_empty() {
            return;
        }
        for world in worlds {
            if let Err(error) = world.save_chunks_of(&dropped).await {
                error!("Failed to save the vehicle that player {uuid} left: {error}");
                // The next save of the player tries again.
                if let Some(mut file) = self.files.get_mut(uuid) {
                    file.dropped.extend(&dropped);
                }
            }
        }
    }
}

/// Helper for managing player data in the server context.
///
/// This struct provides server-wide access to the `PlayerDataStorage` and
/// convenience methods for player handling.
pub struct ServerPlayerData {
    storage: Arc<PlayerDataStorage>,
    order: Arc<SaveOrder>,
    save_interval: Duration,
    last_save: AtomicCell<Instant>,
}

impl ServerPlayerData {
    /// Creates a new `ServerPlayerData` with specified configuration.
    pub fn new(data_path: impl Into<PathBuf>, save_interval: Duration, enabled: bool) -> Self {
        Self {
            storage: Arc::new(PlayerDataStorage::new(data_path, enabled)),
            order: Arc::default(),
            save_interval,
            last_save: AtomicCell::new(Instant::now()),
        }
    }

    /// Handles a player leaving the server.
    ///
    /// This function saves player data when they disconnect.
    ///
    /// # Arguments
    ///
    /// * `player` - The player who left.
    ///
    /// # Returns
    ///
    /// A Result indicating success or the error that occurred.
    pub fn handle_player_leave(&self, player: &Arc<Player>) -> Result<(), PlayerDataError> {
        player
            .player_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .on_closed(player.as_ref());
        player.on_handled_screen_closed();

        self.extract_data_and_save_player(player)
    }

    /// The directory of the player data files.
    #[must_use]
    pub fn data_path(&self) -> &std::path::Path {
        self.storage.get_data_path()
    }

    fn fire_save_to_file(&self, player: &Arc<Player>) {
        if self.storage.is_save_enabled() {
            crate::plugin::player_events::save_to_file(player, self.data_path());
        }
    }

    /// Performs periodic maintenance tasks.
    ///
    /// This function is called synchronously on the server tick loop to check
    /// if it is time to save player data.
    pub fn tick(&self, server: &Server) {
        let now = Instant::now();

        // Only save players periodically based on save_interval
        let last_save = self.last_save.load();
        let should_save = now.duration_since(last_save) >= self.save_interval;

        if should_save && self.storage.is_save_enabled() {
            self.last_save.store(now);
            // Snapshot all online players periodically across all worlds
            let mut snapshots = Vec::new();
            for world in server.worlds.load().iter() {
                for player in world.players.load().iter() {
                    if !player.client.should_persist_player_data() {
                        continue;
                    }
                    let order = self.order.next();
                    let mut nbt = NbtCompound::new();
                    player.write_nbt(&mut nbt);
                    snapshots.push((player.gameprofile.id, order, nbt));
                    self.fire_save_to_file(player);
                }
            }

            if snapshots.is_empty() {
                return;
            }

            let storage = self.storage.clone();
            let save_order = self.order.clone();
            let worlds = server.worlds.load_full();
            let runtime = server.runtime.clone();
            // The tick runs on a simulation thread with no Tokio context, so use the
            // server's runtime handle instead of `tokio::task::spawn_blocking`.
            server.runtime.spawn_blocking(move || {
                for (uuid, order, nbt) in snapshots {
                    if let Err(e) = save_order.write(&storage, &uuid, order, nbt) {
                        error!("Failed to save player data for {uuid}: {e}");
                    }
                    runtime.block_on(save_order.save_dropped(&worlds, &uuid));
                }
                debug!("Periodic player data save completed");
            });
        }
    }

    /// Saves all players' data immediately.
    ///
    /// This function immediately saves all online players' data to disk.
    /// Useful for server shutdown or backup operations.
    pub fn save_all_players(&self, server: &Server) -> Result<(), PlayerDataError> {
        let mut total_players = 0;

        // Save players from all worlds
        for world in server.worlds.load().iter() {
            for player in world
                .players
                .load()
                .iter()
                .filter(|player| player.client.should_persist_player_data())
            {
                self.extract_data_and_save_player(player)?;
                total_players += 1;
            }
        }

        debug!("Saved data for {total_players} online players");
        Ok(())
    }

    /// Loads player data and applies it to a player.
    ///
    /// This function loads a player's data and applies it to their Player instance.
    /// For new players, it creates default data without errors.
    ///
    /// # Arguments
    ///
    /// * `player` - The player to load data for and apply to.
    ///
    /// # Returns
    ///
    /// A Result indicating success or the error that occurred.
    pub fn load_data(&self, uuid: &uuid::Uuid) -> Result<Option<NbtCompound>, PlayerDataError> {
        if let Ok((should_load, data)) = self.storage.load_player_data(uuid) {
            // No data to load means a new player with default data
            self.order.note_loaded(uuid, &data);
            return Ok(should_load.then_some(data));
        }
        // The storage logged the path and the error and kept a copy of the unreadable file, as
        // vanilla does. The next save moves that file to `.dat_old`.
        error!(
            "Player data for {uuid} is unreadable, continuing with default data. The original stays on disk."
        );
        Ok(None)
    }

    /// Extracts and saves data from a player.
    ///
    /// This function extracts NBT data from a player and saves it to disk.
    ///
    /// # Arguments
    ///
    /// * `player` - The player to extract and save data for.
    ///
    /// # Returns
    ///
    /// A Result indicating success or the error that occurred.
    pub fn extract_data_and_save_player(
        &self,
        player: &Arc<Player>,
    ) -> Result<(), PlayerDataError> {
        if !self.storage.is_save_enabled() || !player.client.should_persist_player_data() {
            return Ok(());
        }

        let uuid = player.gameprofile.id;
        let order = self.order.next();
        let mut nbt = NbtCompound::new();
        player.write_nbt(&mut nbt);

        self.order.write(&self.storage, &uuid, order, nbt)?;
        self.fire_save_to_file(player);
        Ok(())
    }

    /// Writes the chunks of the vehicles that the last save of the player took out of its file.
    pub(crate) async fn save_dropped_rides(&self, server: &Server, uuid: &Uuid) {
        self.order.save_dropped(&server.worlds.load(), uuid).await;
    }

    /// Writes the player file so that it holds the ride of the player with the root `root`, without
    /// the save event. Returns `false` when the file does not hold the ride: the player rides
    /// something else, its data is not saved, or the write failed.
    pub(crate) fn save_ride(&self, player: &Player, root: Uuid) -> bool {
        if !self.storage.is_save_enabled() || !player.client.should_persist_player_data() {
            return false;
        }
        loop {
            let order = self.order.next();
            let mut nbt = NbtCompound::new();
            player.write_nbt(&mut nbt);
            let holds_ride = nbt
                .get_compound("RootVehicle")
                .and_then(|root_vehicle| root_vehicle.get_compound("Entity"))
                .is_some_and(|entity| entity.get_uuid("UUID") == Some(root));
            if !holds_ride {
                return false;
            }
            match self
                .order
                .write(&self.storage, &player.gameprofile.id, order, nbt)
            {
                Ok(true) => return true,
                Ok(false) => {}
                // The storage logged the error.
                Err(_) => return false,
            }
        }
    }
}

#[cfg(test)]
mod test {
    use crate::data::player_server::{SaveOrder, ServerPlayerData};
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_world::data::player_data::PlayerDataStorage;
    use std::time::Duration;
    use std::time::Instant;
    use tempfile::tempdir;
    use uuid::Uuid;

    #[tokio::test]
    async fn player_data_storage_new() {
        // Create a temporary directory for testing
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let storage = PlayerDataStorage::new(path.clone(), true);

        assert_eq!(storage.get_data_path().as_path(), path.as_path());
        // Note: save_enabled might be configured differently in your actual code
    }

    #[tokio::test]
    async fn player_data_storage_get_player_data_path() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let storage = PlayerDataStorage::new(path.clone(), true);

        let uuid = Uuid::new_v4();
        let expected_path = path.join(format!("{uuid}.dat"));

        assert_eq!(storage.get_player_data_path(&uuid), expected_path);
    }

    #[tokio::test]
    async fn player_data_storage_save_and_load() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let storage = PlayerDataStorage::new(path, true); // Ensure saving is enabled for this test

        let uuid = Uuid::new_v4();

        // Create test data
        let mut nbt = NbtCompound::new();
        nbt.put_string("TestKey", "TestValue".to_string());
        nbt.put_int("TestInt", 42);

        // Save the data
        storage.save_player_data(&uuid, nbt).unwrap();

        // Load the data
        let (load_success, loaded_nbt) = storage.load_player_data(&uuid).unwrap();

        assert!(load_success);
        assert_eq!(loaded_nbt.get_string("TestKey").unwrap(), "TestValue");
        assert_eq!(loaded_nbt.get_int("TestInt").unwrap(), 42);
    }

    /// The periodic save writes its snapshots on a blocking thread, so the save of a player that
    /// leaves meanwhile can finish first.
    #[test]
    fn an_older_snapshot_does_not_replace_a_newer_one() {
        let temp_dir = tempdir().unwrap();
        let storage = PlayerDataStorage::new(temp_dir.path(), true);
        let order = SaveOrder::default();
        let uuid = Uuid::new_v4();
        let snapshot = |value| {
            let mut nbt = NbtCompound::new();
            nbt.put_int("Snapshot", value);
            nbt
        };

        let periodic = order.next();
        let leave = order.next();
        assert!(order.write(&storage, &uuid, leave, snapshot(2)).unwrap());
        assert!(!order.write(&storage, &uuid, periodic, snapshot(1)).unwrap());

        let (_, data) = storage.load_player_data(&uuid).unwrap();
        assert_eq!(data.get_int("Snapshot"), Some(2));
    }

    #[tokio::test]
    async fn player_data_storage_load_nonexistent() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let storage = PlayerDataStorage::new(path, true); // Ensure saving is enabled for this test

        let uuid = Uuid::new_v4();

        // Try to load non-existent data
        let (load_success, empty_nbt) = storage.load_player_data(&uuid).unwrap();

        assert!(!load_success);
        assert_eq!(empty_nbt.child_tags.len(), 0);
    }

    #[tokio::test]
    async fn player_data_storage_disabled() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let storage = PlayerDataStorage::new(path, false);

        let uuid = Uuid::new_v4();
        let mut nbt = NbtCompound::new();
        nbt.put_string("TestKey", "TestValue".to_string());

        // Save should succeed but do nothing
        let save_result = storage.save_player_data(&uuid, nbt);
        assert!(save_result.is_ok());

        // Load should return empty data
        let (load_success, empty_nbt) = storage.load_player_data(&uuid).unwrap();
        assert!(!load_success);
        assert_eq!(empty_nbt.child_tags.len(), 0);
    }

    #[tokio::test]
    async fn server_player_data_new() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();
        let save_interval = Duration::from_mins(5);

        let player_data = ServerPlayerData::new(path, save_interval, true);

        assert_eq!(player_data.save_interval, save_interval);
        assert!(
            Instant::now().duration_since(player_data.last_save.load()) < Duration::from_secs(1)
        );
    }

    #[tokio::test]
    async fn player_data_file_structure() {
        let temp_dir = tempdir().unwrap();
        let path = temp_dir.path().to_path_buf();

        let uuid = Uuid::new_v4();
        let storage = PlayerDataStorage::new(path, true);

        // Create and save player data
        let mut nbt = NbtCompound::new();
        nbt.put_string("name", "TestPlayer".to_string());
        nbt.put_int("level", 42);
        storage.save_player_data(&uuid, nbt).unwrap();

        // Verify the file exists
        let player_data_path = storage.get_player_data_path(&uuid);
        assert!(player_data_path.exists());

        // Load it again and verify content
        let (success, loaded_data) = storage.load_player_data(&uuid).unwrap();
        assert!(success);
        assert_eq!(loaded_data.get_string("name").unwrap(), "TestPlayer");
        assert_eq!(loaded_data.get_int("level").unwrap(), 42);
    }
}
