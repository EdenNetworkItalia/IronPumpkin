use crate::{
    entity::player::Player,
    server::Server,
    world::snapshot::{FileRides, Request, ride_uuids},
};
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_world::data::player_data::{PlayerDataError, PlayerDataStorage};
use std::path::PathBuf;
use std::sync::Arc;

/// Helper for managing player data in the server context.
///
/// This struct provides server-wide access to the `PlayerDataStorage` and
/// convenience methods for player handling.
pub struct ServerPlayerData {
    storage: Arc<PlayerDataStorage>,
    /// The entities of the ride in each file.
    file_rides: Arc<FileRides>,
}

impl ServerPlayerData {
    /// Creates a new `ServerPlayerData` with specified configuration.
    pub fn new(data_path: impl Into<PathBuf>, enabled: bool) -> Self {
        Self {
            storage: Arc::new(PlayerDataStorage::new(data_path, enabled)),
            file_rides: Arc::default(),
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

    /// The online players that a save writes: the data and the advancements, as the configuration
    /// asks for each.
    pub(crate) fn saved_players(server: &Server) -> Vec<Arc<Player>> {
        let mut players = server.get_all_players();
        for leaving in server.leaving_players() {
            if !players.iter().any(|player| Arc::ptr_eq(player, &leaving)) {
                players.push(leaving);
            }
        }
        players.retain(|player| player.client.should_persist_player_data());
        players
    }

    /// Saves all online players at the end of the tick, with the chunks that change with them.
    #[cfg(test)]
    pub(crate) fn save_players(&self, server: &Arc<Server>) -> Option<tokio::task::JoinHandle<()>> {
        let players = Self::saved_players(server);
        if players.is_empty() {
            return None;
        }
        let request = Request::of_players(server, players);
        let saves = server.saves.clone();
        Some(server.runtime.spawn(async move {
            saves.save(request).await;
        }))
    }

    /// Loads the data of a player, `None` for a new player.
    ///
    /// After an error the player must not play: it would get default data. The storage logged the
    /// path. [`PlayerDataError::Io`] can pass, any other error stays until an administrator acts.
    pub fn load_data(&self, uuid: &uuid::Uuid) -> Result<Option<NbtCompound>, PlayerDataError> {
        let (found, data) = self.storage.load_player_data(uuid)?;
        if let Some(ride) = data.get_compound("RootVehicle").map(ride_uuids)
            && !ride.is_empty()
        {
            self.file_rides.entry(*uuid).or_insert(ride);
        }
        Ok(found.then_some(data))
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
        if !player.client.should_persist_player_data() {
            return Ok(());
        }

        let Some(server) = player.world().server.upgrade() else {
            return Ok(());
        };
        let request = Request::of_players(&server, vec![player.clone()]);
        let mut outcome = server.saves.save(request).await;
        outcome.take_error(player)?;
        self.fire_save_to_file(player);
        // The write logged what else failed.
        outcome
            .advancements_of(player)
            .map_err(PlayerDataError::Nbt)
    }
}

#[cfg(test)]
mod test {
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_world::data::player_data::PlayerDataStorage;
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
