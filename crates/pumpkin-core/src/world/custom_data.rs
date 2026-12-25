//! The plugin data of a world, `pumpkin_custom_data.nbt` in the folder of its dimension.

use std::io;
use std::path::PathBuf;
use std::sync::PoisonError;

use pumpkin_nbt::{Nbt, compound::NbtCompound};
use pumpkin_world::data::safe_file::{
    ReadError, read_gzip_or_old, try_exists_with_old, write_replacing,
};
use pumpkin_world::level::Level;
use tracing::error;

use super::World;

const FILE_NAME: &str = "pumpkin_custom_data.nbt";

fn path(level: &Level) -> PathBuf {
    level.level_folder.dim_folder.join(FILE_NAME)
}

/// The file that all dimensions of a save shared. It is only read, by a dimension without a file
/// of its own.
fn shared_path(level: &Level) -> PathBuf {
    level.level_folder.root_folder.join(FILE_NAME)
}

/// The saved data, empty when there is none or when no copy of the file can be read. A broken file
/// stays as a `_corrupted_` copy. An error is an error of the disk: nothing may be saved after it.
fn read(level: &Level) -> io::Result<NbtCompound> {
    let mut path = path(level);
    if !try_exists_with_old(&path)? {
        path = shared_path(level);
    }
    match read_gzip_or_old(&path) {
        Ok(data) => Ok(data.unwrap_or_default()),
        Err(ReadError::Io(error)) => Err(io::Error::new(
            error.kind(),
            format!("{}: {error}", path.display()),
        )),
        Err(error) => {
            error!(
                "The plugin data of the world in {} is damaged and starts empty: {error}",
                path.display()
            );
            Ok(NbtCompound::new())
        }
    }
}

/// The saved data, and the error of the disk that kept it from loading.
pub(super) fn load(level: &Level) -> (NbtCompound, Option<(io::ErrorKind, String)>) {
    match read(level) {
        Ok(data) => (data, None),
        Err(e) => {
            error!("Failed to read the plugin data of the world, nothing is saved to it: {e}");
            (NbtCompound::new(), Some((e.kind(), e.to_string())))
        }
    }
}

impl World {
    /// The disk error that kept the plugin data of this world from loading. The world does not save
    /// its plugin data then.
    pub(crate) fn custom_data_error(&self) -> Option<io::Error> {
        self.custom_data_error
            .as_ref()
            .map(|(kind, message)| io::Error::new(*kind, message.clone()))
    }

    pub(super) fn save_custom_data(&self) -> io::Result<()> {
        if let Some(error) = self.custom_data_error() {
            return Err(error);
        }
        let path = path(&self.level);
        let data = self
            .custom_data
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        // Without a file, data that a plugin removed would come back from the older one.
        if data.is_empty()
            && !try_exists_with_old(&path)?
            && !try_exists_with_old(&shared_path(&self.level))?
        {
            return Ok(());
        }
        std::fs::create_dir_all(&self.level.level_folder.dim_folder)?;
        let bytes = Nbt::from(data).write().map_err(io::Error::other)?;
        write_replacing(&path, &bytes)
    }
}
