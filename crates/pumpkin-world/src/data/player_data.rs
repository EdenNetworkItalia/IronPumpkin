use super::safe_file::{ReadError, Replace, read_gzip_or_old_strict, write_replacing};
use super::second_place::{NoPlace, ReadyFile, newest, prepare};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::nbt_compress::write_gzip_compound_tag_to_bytes;
use std::collections::HashMap;
use std::fs::create_dir_all;
use std::io;
use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, PoisonError};
use tracing::{debug, error};
use uuid::Uuid;

/// Manages the storage and retrieval of player data from disk and memory cache.
///
/// This struct provides functions to load and save player data to/from NBT files,
/// with a memory cache to handle player disconnections temporarily.
pub struct PlayerDataStorage {
    /// Path to the directory where player data is stored
    data_path: PathBuf,
    /// Whether player data saving is enabled
    save_enabled: bool,
    /// The players whose files did not read. Nothing is written for them.
    unreadable: Mutex<HashMap<Uuid, Unreadable>>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Unreadable {
    /// The disk gave an error. The next save reads the file again.
    Disk,
    /// No copy of the file is valid. Only a load that works ends this.
    Broken,
}

#[derive(Debug, thiserror::Error)]
pub enum PlayerDataError {
    #[error("IO error: {0}")]
    Io(#[from] io::Error),
    #[error("NBT error: {0}")]
    Nbt(String),
    #[error("the player file on the disk does not read, so it is not replaced")]
    Unreadable,
    #[error(transparent)]
    NoPlace(#[from] NoPlace),
}

impl From<ReadError> for PlayerDataError {
    fn from(error: ReadError) -> Self {
        match error {
            ReadError::Io(error) => Self::Io(error),
            error @ ReadError::Nbt(_) => Self::Nbt(error.to_string()),
        }
    }
}

impl PlayerDataStorage {
    /// Creates a new `PlayerDataStorage` with the specified data path and cache expiration time.
    pub fn new(data_path: impl Into<PathBuf>, enabled: bool) -> Self {
        let path = data_path.into();
        if !path.exists()
            && let Err(e) = create_dir_all(&path)
        {
            error!(
                "Failed to create player data directory at {}: {e}",
                path.display()
            );
        }

        Self {
            data_path: path,
            save_enabled: enabled,
            unreadable: Mutex::default(),
        }
    }

    fn unreadable(&self) -> MutexGuard<'_, HashMap<Uuid, Unreadable>> {
        self.unreadable
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    #[must_use]
    pub const fn get_data_path(&self) -> &PathBuf {
        &self.data_path
    }

    #[must_use]
    pub const fn is_save_enabled(&self) -> bool {
        self.save_enabled
    }

    pub const fn set_save_enabled(&mut self, enabled: bool) {
        self.save_enabled = enabled;
    }

    /// Returns the path for a player's data file based on their UUID.
    #[must_use]
    pub fn get_player_data_path(&self, uuid: &Uuid) -> PathBuf {
        self.get_data_path().join(format!("{uuid}.dat"))
    }

    /// Loads player data from the `.dat` file of the player.
    ///
    /// As vanilla `PlayerDataStorage.load`, the `.dat_old` copy is read when the file is broken,
    /// and the broken file stays on disk under a `_corrupted_` name. A missing file is a new
    /// player.
    ///
    /// # Arguments
    ///
    /// * `uuid` - The UUID of the player to load data for.
    ///
    /// # Returns
    ///
    /// `(true, data)` when a file was read, `(false, empty)` for a new player, or an error when a
    /// file exists but no copy can be read. [`PlayerDataError::Io`] can pass, any other error means
    /// that the files are broken. After an error no file is changed, and
    /// [`Self::save_player_data`] fails for the player until the file reads.
    pub fn load_player_data(&self, uuid: &Uuid) -> Result<(bool, NbtCompound), PlayerDataError> {
        // If player data saving is disabled, return empty data
        if !self.is_save_enabled() {
            return Ok((false, NbtCompound::new()));
        }

        let Some(mut nbt) = self.read(uuid)? else {
            debug!("No player data file found for {uuid}");
            return Ok((false, NbtCompound::new()));
        };
        debug!("Loaded player data for {uuid} from disk");
        // Vanilla `PlayerDataStorage.load`: a file without a version gets every fix.
        let version = nbt.get_int("DataVersion").unwrap_or(-1);
        pumpkin_datafix::update_to_current(
            pumpkin_datafix::DataFixType::Player,
            &mut nbt,
            version,
            &pumpkin_datafix::FixContext::default(),
        );
        Ok((true, nbt))
    }

    /// Reads the newest state of a player: its file, or the second place of it.
    fn read(&self, uuid: &Uuid) -> Result<Option<NbtCompound>, PlayerDataError> {
        let path = self.get_player_data_path(uuid);
        // Also when the second place is newer: a save must not replace a file that does not read.
        let own = self.read_own(uuid);
        let newest = newest(&path, Replace::KeepOld)?;
        if newest == path {
            return own;
        }
        Ok(read_gzip_or_old_strict(&newest)?)
    }

    /// Reads the file of a player and notes whether a save can replace it.
    fn read_own(&self, uuid: &Uuid) -> Result<Option<NbtCompound>, PlayerDataError> {
        let path = self.get_player_data_path(uuid);
        let error = match read_gzip_or_old_strict(&path) {
            Ok(read) => {
                self.unreadable().remove(uuid);
                return Ok(read);
            }
            Err(error) => error,
        };
        let state = if matches!(error, ReadError::Io(_)) {
            Unreadable::Disk
        } else {
            Unreadable::Broken
        };
        // The player can try again and again: one line is enough.
        if self.unreadable().insert(*uuid, state) != Some(state) {
            error!(
                "Failed to read the player file {} or its .dat_old copy: {error}. Until it reads, \
                 the server does not change the files, and the player can join only with a newer \
                 state in the folder unwritten.",
                path.display()
            );
        }
        Err(error.into())
    }

    /// Saves player data to NBT file and updates cache.
    ///
    /// This function saves the player's data to a .dat file on disk and also
    /// updates the in-memory cache with the latest data.
    ///
    /// # Arguments
    ///
    /// * `uuid` - The UUID of the player to save data for.
    /// * `data` - The NBT compound data to save.
    ///
    /// # Returns
    ///
    /// A Result indicating success or the error that occurred.
    pub fn save_player_data(&self, uuid: &Uuid, data: NbtCompound) -> Result<(), PlayerDataError> {
        // Skip saving if disabled in config
        if !self.is_save_enabled() {
            return Ok(());
        }

        self.check_replaceable(uuid)?;
        let path = self.get_player_data_path(uuid);

        // Ensure parent directory exists
        if let Some(parent) = path.parent()
            && let Err(e) = create_dir_all(parent)
        {
            error!("Failed to create player data directory for {uuid}: {e}");
            return Err(PlayerDataError::Io(e));
        }

        // Write a temporary file, then replace the file and keep the old one as `.dat_old`
        let bytes = encode(uuid, data)?;
        write_replacing(&path, &bytes).map_err(|e| {
            error!("Failed to write player data for {uuid}: {e}");
            PlayerDataError::Io(e)
        })?;
        debug!("Saved player data for {uuid} to disk");
        Ok(())
    }

    /// The first half of a save: no file changes before [`ReadyFile::put_in_place`]. A file that
    /// cannot be replaced gets a second place.
    ///
    /// # Errors
    /// [`PlayerDataError::NoPlace`] when the disk takes the data in neither place.
    pub fn prepare_player_data(
        &self,
        uuid: &Uuid,
        data: NbtCompound,
    ) -> Result<ReadyFile, PlayerDataError> {
        let bytes = encode(uuid, data)?;
        let own = self.check_replaceable(uuid).map_err(io::Error::other);
        let path = self.get_player_data_path(uuid);
        Ok(prepare(&path, bytes, Replace::KeepOld, own)?)
    }

    /// Reads a file again that did not read: an administrator can have repaired it. No join reads
    /// the file while a newer state waits in memory.
    fn check_replaceable(&self, uuid: &Uuid) -> Result<(), PlayerDataError> {
        let state = self.unreadable().get(uuid).copied();
        match state {
            Some(Unreadable::Broken) => {
                self.read_own(uuid)
                    .map_err(|_| PlayerDataError::Unreadable)?;
            }
            Some(Unreadable::Disk) => {
                self.read_own(uuid)?;
            }
            None => {}
        }
        Ok(())
    }
}

fn encode(uuid: &Uuid, data: NbtCompound) -> Result<Vec<u8>, PlayerDataError> {
    write_gzip_compound_tag_to_bytes(data).map_err(|e| {
        error!("Failed to serialize player data for {uuid}: {e}");
        PlayerDataError::Nbt(e.to_string())
    })
}

#[cfg(test)]
mod tests {
    use super::PlayerDataStorage;
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

    /// Two damaged files stay as they are while the second place has the state of the player, also in
    /// the saves after a restart.
    #[test]
    fn damaged_files_stay_while_the_second_place_has_the_state() {
        let dir = tempfile::TempDir::new().unwrap();
        let uuid = uuid::Uuid::from_u128(7);
        let state = |level: i32| {
            let mut data = NbtCompound::new();
            data.put_int("XpLevel", level);
            data
        };
        let file = dir.path().join(format!("{uuid}.dat"));
        let old = dir.path().join(format!("{uuid}.dat_old"));
        let save = |storage: &PlayerDataStorage, level: i32| {
            let ready = storage.prepare_player_data(&uuid, state(level)).unwrap();
            ready.put_in_place().unwrap()
        };

        let storage = PlayerDataStorage::new(dir.path(), true);
        assert!(save(&storage, 1).is_none());
        std::fs::write(&file, b"damaged").unwrap();
        std::fs::write(&old, b"damaged too").unwrap();
        assert!(storage.load_player_data(&uuid).is_err());
        for level in 2..=4 {
            assert!(save(&storage, level).is_some(), "level {level}");
        }
        let restarted = PlayerDataStorage::new(dir.path(), true);
        for level in 5..=7 {
            let (found, data) = restarted.load_player_data(&uuid).unwrap();
            assert!(found);
            assert_eq!(data.get_int("XpLevel"), Some(level - 1));
            assert!(save(&restarted, level).is_some(), "level {level}");
        }
        assert_eq!(std::fs::read(&file).unwrap(), b"damaged");
        assert_eq!(std::fs::read(&old).unwrap(), b"damaged too");

        // The administrator repairs the file: the next save replaces it.
        std::fs::write(&file, std::fs::read(second_of(&file)).unwrap()).unwrap();
        assert!(save(&restarted, 8).is_none());
        let (_, data) = restarted.load_player_data(&uuid).unwrap();
        assert_eq!(data.get_int("XpLevel"), Some(8));
    }

    fn second_of(file: &std::path::Path) -> std::path::PathBuf {
        let folder = file.with_file_name("unwritten");
        let mut files = std::fs::read_dir(folder).unwrap();
        files.next().unwrap().unwrap().path()
    }

    /// Vanilla `PlayerDataStorage.load` runs `DataFixTypes.PLAYER.updateToCurrentVersion`.
    #[test]
    fn a_player_file_of_an_older_version_gets_the_data_fixes() {
        let dir = tempfile::TempDir::new().unwrap();
        let storage = PlayerDataStorage::new(dir.path(), true);
        let uuid = uuid::Uuid::from_u128(7);
        let item = |id: &str, components: NbtCompound| {
            let mut item = NbtCompound::new();
            item.put_string("id", id.into());
            item.put_int("count", 1);
            item.put_compound("components", components);
            NbtTag::Compound(item)
        };
        let mut components = NbtCompound::new();
        components.put_compound("minecraft:consumable", NbtCompound::new());
        let mut player = NbtCompound::new();
        // 26.2: `v5012` renames the map, `v5125` writes the default sound.
        player.put_int("DataVersion", 4903);
        player.put_list(
            "Inventory",
            vec![
                item("minecraft:ocean_explorer_map", NbtCompound::new()),
                item("minecraft:stick", components),
            ],
        );
        storage.save_player_data(&uuid, player).unwrap();

        let (_, loaded) = storage.load_player_data(&uuid).unwrap();
        let items: Vec<_> = loaded
            .get_list("Inventory")
            .unwrap()
            .iter()
            .filter_map(NbtTag::extract_compound)
            .collect();
        assert_eq!(
            items[0].get_string("id"),
            Some("minecraft:ocean_monument_map")
        );
        assert_eq!(
            items[1]
                .get_compound("components")
                .and_then(|c| c.get_compound("minecraft:consumable"))
                .and_then(|c| c.get_string("sound")),
            Some("minecraft:entity.generic.eat")
        );
    }
}
