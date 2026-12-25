use crate::{
    entity::player::Player,
    server::Server,
    world::snapshot::{FileRides, Periodic, Request, ride_uuids},
};
use crossbeam::atomic::AtomicCell;
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_world::data::player_data::{PlayerDataError, PlayerDataStorage};
use std::sync::Arc;
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};
use tracing::{debug, error};

/// Helper for managing player data in the server context.
///
/// This struct provides server-wide access to the `PlayerDataStorage` and
/// convenience methods for player handling.
pub struct ServerPlayerData {
    storage: Arc<PlayerDataStorage>,
    /// The entities of the ride in each file.
    file_rides: Arc<FileRides>,
    save_interval: Duration,
    last_save: AtomicCell<Instant>,
}

impl ServerPlayerData {
    /// Creates a new `ServerPlayerData` with specified configuration.
    pub fn new(data_path: impl Into<PathBuf>, save_interval: Duration, enabled: bool) -> Self {
        Self {
            storage: Arc::new(PlayerDataStorage::new(data_path, enabled)),
            file_rides: Arc::default(),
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
    pub async fn handle_player_leave(&self, player: &Arc<Player>) -> Result<(), PlayerDataError> {
        player
            .player_screen_handler
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .on_closed(player.as_ref());
        player.on_handled_screen_closed();

        self.extract_data_and_save_player(player).await
    }

    /// The directory of the player data files.
    #[must_use]
    pub fn data_path(&self) -> &std::path::Path {
        self.storage.get_data_path()
    }

    pub(crate) const fn storage(&self) -> &Arc<PlayerDataStorage> {
        &self.storage
    }

    pub(crate) const fn file_rides(&self) -> &Arc<FileRides> {
        &self.file_rides
    }

    pub(crate) fn fire_save_to_file(&self, player: &Arc<Player>) {
        if self.storage.is_save_enabled() {
            crate::plugin::player_events::save_to_file(player, self.data_path());
        }
    }

    /// Performs periodic maintenance tasks.
    ///
    /// This function is called synchronously on the server tick loop to check
    /// if it is time to save player data.
    pub fn tick(&self, server: &Arc<Server>) {
        let now = Instant::now();

        // Only save players periodically based on save_interval
        let last_save = self.last_save.load();
        if now.duration_since(last_save) >= self.save_interval && self.storage.is_save_enabled() {
            self.last_save.store(now);
            if let Some(running) = server.saves.start_periodic(Periodic::Players)
                && let Some(save) = self.save_players(server)
            {
                server.runtime.spawn(async move {
                    let _ = save.await;
                    drop(running);
                });
            }
        }
    }

    #[cfg(test)]
    pub(crate) fn save_at_next_tick(&self) {
        let long_ago = Instant::now().checked_sub(self.save_interval);
        self.last_save.store(long_ago.unwrap());
    }

    /// The online players whose data is saved.
    pub(crate) fn saved_players(&self, server: &Server) -> Vec<Arc<Player>> {
        if !self.storage.is_save_enabled() {
            return Vec::new();
        }
        let mut players = server.get_all_players();
        players.retain(|player| player.client.should_persist_player_data());
        players
    }

    /// Saves all online players at the end of the tick, with the chunks that change with the rides
    /// in the files. Returns the save, or `None` without a player to save.
    pub(crate) fn save_players(&self, server: &Arc<Server>) -> Option<tokio::task::JoinHandle<()>> {
        let players = self.saved_players(server);
        if players.is_empty() {
            return None;
        }
        for player in &players {
            self.fire_save_to_file(player);
        }
        let request = Request::of_players(server, players);
        let saves = server.saves.clone();
        // The write logs its errors.
        Some(server.runtime.spawn(async move {
            saves.save(request).await;
            debug!("Periodic player data save completed");
        }))
    }

    /// Saves all players' data immediately.
    ///
    /// This function immediately saves all online players' data to disk.
    /// Useful for server shutdown or backup operations. The caller saves the worlds after it.
    pub async fn save_all_players(&self, server: &Arc<Server>) -> Result<(), PlayerDataError> {
        let players = self.saved_players(server);
        let total_players = players.len();
        self.save(server, players).await?;
        debug!("Saved data for {total_players} online players");
        Ok(())
    }

    async fn save(
        &self,
        server: &Arc<Server>,
        players: Vec<Arc<Player>>,
    ) -> Result<(), PlayerDataError> {
        let request = Request::of_players(server, players.clone());
        server.saves.save(request).await.players()?;
        for player in &players {
            self.fire_save_to_file(player);
        }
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
            if let Some(ride) = data.get_compound("RootVehicle").map(ride_uuids)
                && !ride.is_empty()
            {
                self.file_rides.entry(*uuid).or_insert(ride);
            }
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
    pub async fn extract_data_and_save_player(
        &self,
        player: &Arc<Player>,
    ) -> Result<(), PlayerDataError> {
        if !self.storage.is_save_enabled() || !player.client.should_persist_player_data() {
            return Ok(());
        }

        let Some(server) = player.world().server.upgrade() else {
            return Ok(());
        };
        self.save(&server, vec![player.clone()]).await
    }
}

#[cfg(test)]
mod test {
    use crate::data::player_server::ServerPlayerData;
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
