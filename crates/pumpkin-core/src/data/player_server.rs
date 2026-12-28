use crate::{
    entity::player::{Player, advancement::AdvancementsCopy},
    server::Server,
    world::snapshot::{FileRides, Outcome, ride_uuids},
};
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_world::data::player_data::{PlayerDataError, PlayerDataStorage};
use rustc_hash::FxHashMap;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError};
use uuid::Uuid;

/// Helper for managing player data in the server context.
///
/// The files change only with a save of the whole server, see [`snapshot`](crate::world::snapshot).
pub struct ServerPlayerData {
    storage: Arc<PlayerDataStorage>,
    /// The entities of the ride in each file.
    file_rides: Arc<FileRides>,
    sessions: Mutex<Sessions>,
    left: Mutex<FxHashMap<Uuid, Arc<LeftPlayer>>>,
}

/// The players whose state no file and no [`LeftPlayer`] has.
#[derive(Default)]
struct Sessions {
    /// From their join until their leave, also between two worlds.
    present: Vec<Arc<Player>>,
    /// Out of the world. Their state waits for the end of the tick, or could not be written.
    parting: Vec<Arc<Player>>,
}

/// The state of a player since its leave. It waits until a save has written it, and a join before
/// that takes it.
pub struct LeftPlayer {
    pub(crate) player: Arc<Player>,
    pub(crate) data: NbtCompound,
    /// The entities of the ride in `data`.
    pub(crate) ride: Vec<Uuid>,
    pub(crate) advancements: Result<Option<AdvancementsCopy>, String>,
    /// Whether `SaveToFile` fired for this state.
    announced: AtomicBool,
}

impl LeftPlayer {
    pub(crate) const fn new(
        player: Arc<Player>,
        data: NbtCompound,
        ride: Vec<Uuid>,
        advancements: Result<Option<AdvancementsCopy>, String>,
    ) -> Self {
        Self {
            player,
            data,
            ride,
            advancements,
            announced: AtomicBool::new(false),
        }
    }
}

/// The players that a save writes.
pub struct SavedPlayers {
    server: Arc<Server>,
    live: Vec<Arc<Player>>,
    left: Vec<Arc<LeftPlayer>>,
}

impl SavedPlayers {
    pub(crate) const fn new(
        server: Arc<Server>,
        live: Vec<Arc<Player>>,
        left: Vec<Arc<LeftPlayer>>,
    ) -> Self {
        Self { server, live, left }
    }

    /// Forgets the states that the files hold now. A state whose own file did not write waits for the
    /// next save. Returns the players for `SaveToFile`: a mod has its own file for each player, which
    /// has to be as new as the one that a join reads, also in the second place.
    pub(crate) fn finish(self, outcome: &Outcome) -> (Arc<Server>, Vec<Arc<Player>>) {
        let mut written = self.live;
        written.retain(|player| outcome.is_readable(&player.gameprofile.id));
        let mut waiting = lock(&self.server.player_data_storage.left);
        for left in self.left {
            let id = left.player.gameprofile.id;
            if !outcome.is_readable(&id) {
                continue;
            }
            let is_newest = waiting
                .get(&id)
                .is_some_and(|newest| Arc::ptr_eq(newest, &left));
            if is_newest && outcome.has_file(&id) && outcome.has_advancements(&id) {
                waiting.remove(&id);
            }
            let is_live = written.iter().any(|player| player.gameprofile.id == id);
            if !is_live && !left.announced.swap(true, Ordering::AcqRel) {
                written.push(left.player.clone());
            }
        }
        drop(waiting);
        (self.server, written)
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

impl ServerPlayerData {
    /// Creates a new `ServerPlayerData` with specified configuration.
    pub fn new(data_path: impl Into<PathBuf>, enabled: bool) -> Self {
        Self {
            storage: Arc::new(PlayerDataStorage::new(data_path, enabled)),
            file_rides: Arc::default(),
            sessions: Mutex::default(),
            left: Mutex::default(),
        }
    }

    /// Ends the leave of a player that is out of its world: its screens close, and from the end of
    /// the tick on its state waits for the next save. A save before that finds the player here.
    pub async fn handle_player_leave(
        &self,
        server: &Arc<Server>,
        player: &Arc<Player>,
    ) -> Result<(), String> {
        server.saves.step(|| {
            let items = player
                .player_screen_handler
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .on_closed(player.as_ref());
            player.return_screen_items(items);
            player.on_handled_screen_closed();
        });
        if player.client.should_persist_player_data() && self.storage.is_save_enabled() {
            self.part(player);
            server.saves.park(server, player).await?;
        }
        Ok(())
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

    /// The player is in a world for the first time: from now on the saves write it. An older session
    /// of the account that did not end is never written again.
    pub(crate) fn enter(&self, player: &Arc<Player>) {
        let present = &mut lock(&self.sessions).present;
        present.retain(|other| other.gameprofile.id != player.gameprofile.id);
        present.push(player.clone());
    }

    fn part(&self, player: &Arc<Player>) {
        let mut sessions = lock(&self.sessions);
        sessions.present.retain(|other| !Arc::ptr_eq(other, player));
        sessions.parting.push(player.clone());
    }

    pub(crate) fn parting(&self) -> Vec<Arc<Player>> {
        lock(&self.sessions).parting.clone()
    }

    pub(crate) fn is_parting(&self, player: &Arc<Player>) -> bool {
        let parting = &lock(&self.sessions).parting;
        parting.iter().any(|other| Arc::ptr_eq(other, player))
    }

    pub(crate) fn leave(&self, player: &Player) {
        let present = &mut lock(&self.sessions).present;
        present.retain(|other| !std::ptr::eq(other.as_ref(), player));
    }

    /// Called in a pass, so a save sees the player once.
    pub(crate) fn park(&self, state: LeftPlayer) {
        let id = state.player.gameprofile.id;
        let parting = &mut lock(&self.sessions).parting;
        parting.retain(|other| !Arc::ptr_eq(other, &state.player));
        lock(&self.left).insert(id, Arc::new(state));
    }

    /// The players whose state is live, wherever they are, and the states that wait.
    pub(crate) fn players_of_save(
        &self,
        server: &Server,
    ) -> (Vec<Arc<Player>>, Vec<Arc<LeftPlayer>>) {
        let left: Vec<_> = lock(&self.left).values().cloned().collect();
        let mut live = {
            let sessions = lock(&self.sessions);
            [sessions.present.as_slice(), &sessions.parting].concat()
        };
        for player in server.get_all_players() {
            let id = player.gameprofile.id;
            if !live.iter().any(|other| other.gameprofile.id == id) {
                live.push(player);
            }
        }
        live.retain(|player| !left.iter().any(|left| Arc::ptr_eq(&left.player, player)));
        (live, left)
    }

    /// The advancements of a player that left, while they wait for a save.
    pub(crate) fn waiting_advancements(&self, uuid: &Uuid) -> Option<AdvancementsCopy> {
        let left = lock(&self.left).get(uuid).cloned()?;
        left.advancements.clone().ok().flatten()
    }

    /// Loads the data of a player, `None` for a new player: the state that waits since its last
    /// leave, or its file.
    ///
    /// After an error the player must not play: it would get default data. The storage logged the
    /// path. [`PlayerDataError::Io`] can pass, any other error stays until an administrator acts.
    pub fn load_data(&self, uuid: &Uuid) -> Result<Option<NbtCompound>, PlayerDataError> {
        // Newer than the file, and than the state of an earlier leave that still waits.
        let is_parting = |player: &Arc<Player>| player.gameprofile.id == *uuid;
        if self.parting().iter().any(is_parting) {
            return Err(PlayerDataError::Io(std::io::Error::other(
                "the state of the last session could not be written yet",
            )));
        }
        let left = lock(&self.left).get(uuid).cloned();
        if let Some(left) = left {
            // A mod reads its own file next, so it has to be as new as the state.
            if !left.announced.swap(true, Ordering::AcqRel) {
                self.fire_save_to_file(&left.player);
            }
            return Ok(Some(left.data.clone()));
        }
        let (found, data) = self.storage.load_player_data(uuid)?;
        if let Some(ride) = data.get_compound("RootVehicle").map(ride_uuids)
            && !ride.is_empty()
        {
            self.file_rides.entry(*uuid).or_insert(ride);
        }
        Ok(found.then_some(data))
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
