//! The plugin data of a world, `pumpkin_dimension_data.nbt` in the folder of its dimension.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::PoisonError;

use pumpkin_nbt::{Nbt, compound::NbtCompound};
use pumpkin_world::data::safe_file::{
    ReadError, read_gzip_or_old, try_exists_with_old, write_replacing,
};
use pumpkin_world::level::Level;
use tracing::error;

use super::World;

const FILE_NAME: &str = "pumpkin_dimension_data.nbt";
/// The file in the root folder of a save that all its dimensions shared.
const SHARED_FILE_NAME: &str = "pumpkin_custom_data.nbt";
/// The name of the shared file after its import.
const IMPORTED_FILE_NAME: &str = "pumpkin_custom_data.nbt_imported";
/// The folders of a dimension that hold its own files.
const DATA_FOLDERS: [&str; 4] = ["region", "entities", "poi", "data"];

fn path(level: &Level) -> PathBuf {
    level.level_folder.dim_folder.join(FILE_NAME)
}

fn encode(data: NbtCompound) -> io::Result<Vec<u8>> {
    let bytes = Nbt::from(data).write().map_err(io::Error::other)?;
    Ok(bytes.to_vec())
}

/// The data of a file, empty when there is none or when no copy of the file can be read. A broken
/// file stays as a `_corrupted_` copy. An error is an error of the disk.
fn read_file(path: &Path) -> io::Result<NbtCompound> {
    match read_gzip_or_old(path) {
        Ok(data) => Ok(data.unwrap_or_default()),
        Err(ReadError::Io(error)) => Err(io::Error::new(
            error.kind(),
            format!("{}: {error}", path.display()),
        )),
        Err(error) => {
            error!(
                "The plugin data in {} is damaged and starts empty: {error}",
                path.display()
            );
            Ok(NbtCompound::new())
        }
    }
}

/// The folders of all dimensions on the disk, also of a dimension whose data pack is absent.
fn dimension_folders(root: &Path) -> io::Result<Vec<PathBuf>> {
    let mut folders = vec![root.to_path_buf(), root.join("DIM-1"), root.join("DIM1")];
    let mut open = vec![root.join("dimensions")];
    while let Some(folder) = open.pop() {
        if !folder.try_exists()? {
            continue;
        }
        for entry in std::fs::read_dir(folder)? {
            let entry = entry?;
            let is_data = DATA_FOLDERS.iter().any(|name| entry.file_name() == *name);
            if !is_data && entry.path().is_dir() {
                open.push(entry.path());
                folders.push(entry.path());
            }
        }
    }
    folders.retain(|folder| folder.join("region").is_dir());
    Ok(folders)
}

/// Copies the data of the shared file to each dimension that exists and has no file of its own.
///
/// The new name of the shared file says that this is done, so a dimension that is added later
/// starts empty. After a crash before that, the next start goes on.
fn import_shared(root: &Path) -> io::Result<()> {
    let shared = root.join(SHARED_FILE_NAME);
    if !shared.try_exists()? {
        return Ok(());
    }
    let data = read_file(&shared)?;
    if !data.is_empty() {
        let bytes = encode(data)?;
        for folder in dimension_folders(root)? {
            let path = folder.join(FILE_NAME);
            if !try_exists_with_old(&path)? {
                write_replacing(&path, &bytes)?;
            }
        }
    }
    std::fs::rename(shared, root.join(IMPORTED_FILE_NAME))
}

/// The saved data, and the error of the disk that kept it from loading. Nothing may be saved after
/// an error.
pub(super) fn load(level: &Level) -> (NbtCompound, Option<(io::ErrorKind, String)>) {
    let read =
        import_shared(&level.level_folder.root_folder).and_then(|()| read_file(&path(level)));
    match read {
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
        let _save = self
            .custom_data_save
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let path = path(&self.level);
        let data = self
            .custom_data
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        if data.is_empty() && !try_exists_with_old(&path)? {
            return Ok(());
        }
        std::fs::create_dir_all(&self.level.level_folder.dim_folder)?;
        write_replacing(&path, &encode(data)?)
    }
}
