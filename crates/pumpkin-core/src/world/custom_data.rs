//! The plugin data of a world, `pumpkin_dimension_data.nbt` in the folder of its dimension.

use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, PoisonError, atomic::Ordering};

use pumpkin_data::dimension::Dimension;
use pumpkin_nbt::{Nbt, compound::NbtCompound};
use pumpkin_world::data::safe_file::{
    ReadError, read_gzip_or_old, try_exists_with_old, write_replacing,
};
use pumpkin_world::level::Level;
use tracing::{error, info};

use super::{
    World,
    snapshot::{MarkAgain, SaveJob, guarded},
};

const FILE_NAME: &str = "pumpkin_dimension_data.nbt";
/// The file in the root folder of a save that all its dimensions shared.
const SHARED_FILE_NAME: &str = "pumpkin_custom_data.nbt";
/// The name of the shared file after its import.
const IMPORTED_FILE_NAME: &str = "pumpkin_custom_data.nbt_imported";

fn path(level: &Level) -> PathBuf {
    level.level_folder.dim_folder.join(FILE_NAME)
}

fn encode(data: NbtCompound) -> io::Result<Vec<u8>> {
    let bytes = Nbt::from(data).try_write().map_err(io::Error::other)?;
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

/// Moves the data of the shared file to the overworld. A copy for each dimension would multiply what
/// it holds, and the file does not say which dimension wrote it. A folder without an overworld
/// belongs to a world of a plugin, which gets the data. Data that the dimension has already stays.
/// The shared file keeps its bytes under its new name, which says that this is done.
fn import_shared(level: &Level) -> io::Result<()> {
    let root = &level.level_folder.root_folder;
    let shared = root.join(SHARED_FILE_NAME);
    if !shared.try_exists()? {
        return Ok(());
    }
    let data = read_file(&shared)?;
    let overworld = Level::dimension_folder(root, &Dimension::OVERWORLD);
    let folder = if overworld.join("region").try_exists()? {
        &overworld
    } else {
        &level.level_folder.dim_folder
    };
    let path = folder.join(FILE_NAME);
    if !data.is_empty() && !try_exists_with_old(&path)? {
        std::fs::create_dir_all(folder)?;
        write_replacing(&path, &encode(data)?)?;
    }
    let imported = root.join(IMPORTED_FILE_NAME);
    std::fs::rename(shared, &imported)?;
    info!(
        "The plugin data that all dimensions shared is in {} now. The old file stays as {}",
        path.display(),
        imported.display()
    );
    Ok(())
}

/// The saved data, and the error of the disk that kept it from loading. Nothing may be saved after
/// an error.
pub(super) fn load(level: &Level) -> (NbtCompound, Option<(io::ErrorKind, String)>) {
    let read = import_shared(level).and_then(|()| read_file(&path(level)));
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

    /// A copy of the plugin data, for its write. Each full save writes it, also without a change, so
    /// that the older copy of the file is as good as the file.
    pub(super) fn copy_custom_data(self: &Arc<Self>) -> SaveJob {
        if self.custom_data_error.is_some() {
            return Box::new(|| Ok(()));
        }
        let data = self
            .custom_data
            .lock()
            .unwrap_or_else(PoisonError::into_inner);
        let changed = self.custom_data_changed.swap(false, Ordering::AcqRel);
        let (data, world) = (data.clone(), self.clone());
        let mark = changed.then(|| {
            let world = self.clone();
            MarkAgain::new(move || world.custom_data_changed.store(true, Ordering::Release))
        });
        Box::new(move || {
            let written = guarded("the plugin data", || {
                world.write_custom_data(data).map_err(|err| err.to_string())
            });
            if let Some(mark) = mark {
                mark.end(written.is_ok());
            }
            written.map_err(|err| {
                let path = path(&world.level);
                format!("The plugin data in {}: {err}", path.display())
            })
        })
    }

    /// The file did not read, so nothing replaces it, and a change since then is lost at the stop.
    pub(super) fn check_custom_data(&self) -> Result<(), String> {
        let changed = self.custom_data_changed.load(Ordering::Acquire);
        match self.custom_data_error() {
            Some(error) if changed => {
                let path = path(&self.level);
                Err(format!("The plugin data in {}: {error}", path.display()))
            }
            _ => Ok(()),
        }
    }

    fn write_custom_data(&self, data: NbtCompound) -> io::Result<()> {
        let path = path(&self.level);
        if data.is_empty() && !try_exists_with_old(&path)? {
            return Ok(());
        }
        std::fs::create_dir_all(&self.level.level_folder.dim_folder)?;
        write_replacing(&path, &encode(data)?)
    }
}
