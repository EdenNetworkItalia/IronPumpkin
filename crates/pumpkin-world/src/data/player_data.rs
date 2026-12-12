use super::safe_file::{read_gzip_or_old, write_replacing};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::nbt_compress::write_gzip_compound_tag_to_bytes;
use std::fs::create_dir_all;
use std::io;
use std::path::PathBuf;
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
}

#[derive(Debug, thiserror::Error)]
pub enum PlayerDataError {
    #[error("IO error: {0}")]
    Io(#[from] io::Error),
    #[error("NBT error: {0}")]
    Nbt(String),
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
        }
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
    /// As vanilla `PlayerDataStorage.load`, a file that fails to read stays on disk under a
    /// `_corrupted_` name and the `.dat_old` copy is read instead. A missing file is a new player.
    ///
    /// # Arguments
    ///
    /// * `uuid` - The UUID of the player to load data for.
    ///
    /// # Returns
    ///
    /// `(true, data)` when a file was read, `(false, empty)` for a new player, or an error when a
    /// file exists but neither it nor its `.dat_old` copy can be read. The unreadable file is not
    /// changed, and the caller starts the player with default data.
    pub fn load_player_data(&self, uuid: &Uuid) -> Result<(bool, NbtCompound), PlayerDataError> {
        // If player data saving is disabled, return empty data
        if !self.is_save_enabled() {
            return Ok((false, NbtCompound::new()));
        }

        // The read logs its own failure with the path
        match read_gzip_or_old(&self.get_player_data_path(uuid)) {
            Ok(Some(nbt)) => {
                debug!("Loaded player data for {uuid} from disk");
                Ok((true, nbt))
            }
            Ok(None) => {
                debug!("No player data file found for {uuid}");
                Ok((false, NbtCompound::new()))
            }
            Err(e) => Err(PlayerDataError::Nbt(e.to_string())),
        }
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

        let path = self.get_player_data_path(uuid);

        // Ensure parent directory exists
        if let Some(parent) = path.parent()
            && let Err(e) = create_dir_all(parent)
        {
            error!("Failed to create player data directory for {uuid}: {e}");
            return Err(PlayerDataError::Io(e));
        }

        // Write a temporary file, then replace the file and keep the old one as `.dat_old`
        let bytes = write_gzip_compound_tag_to_bytes(data).map_err(|e| {
            error!("Failed to serialize player data for {uuid}: {e}");
            PlayerDataError::Nbt(e.to_string())
        })?;
        write_replacing(&path, &bytes).map_err(|e| {
            error!("Failed to write player data for {uuid}: {e}");
            PlayerDataError::Io(e)
        })?;
        debug!("Saved player data for {uuid} to disk");
        Ok(())
    }
}
