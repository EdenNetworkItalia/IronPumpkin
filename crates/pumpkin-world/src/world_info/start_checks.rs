//! What must hold before the server uses a world folder. The checks protect saved data that a
//! default would replace or stop matching.

use std::{
    fs::{self, File},
    io::{self, ErrorKind},
    path::{Path, PathBuf},
};

use crate::data::safe_file::old_path;
use crate::world_info::{WorldInfoError, data_files::minecraft_data_dir};

/// The files that the server reads at the start, in the `data/minecraft` folder of a world or of
/// a dimension.
const DATA_FILES: [&str; 16] = [
    "world_border.dat",
    "chunk_tickets.dat",
    "custom_boss_events.dat",
    "ender_dragon_fight.dat",
    "forced_chunks.dat",
    "game_rules.dat",
    "maps/last_id.dat",
    "raids.dat",
    "random_sequences.dat",
    "scheduled_events.dat",
    "scoreboard.dat",
    "stopwatches.dat",
    "wandering_trader.dat",
    "weather.dat",
    "world_clocks.dat",
    "world_gen_settings.dat",
];

/// The extensions of the region formats.
const REGION_EXTENSIONS: [&str; 3] = ["linear", "mca", "pump"];

/// How deep a dimension id with `/` in it nests under `dimensions/`.
const MAX_DIMENSION_DEPTH: usize = 8;

fn unreadable(path: &Path, cause: io::Error) -> WorldInfoError {
    WorldInfoError::Unreadable {
        path: path.to_path_buf(),
        cause,
    }
}

/// The entries of a folder. A missing folder has none.
fn entries(folder: &Path) -> Result<Vec<PathBuf>, WorldInfoError> {
    let read = match fs::read_dir(folder) {
        Ok(read) => read,
        Err(cause) if cause.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(cause) => return Err(unreadable(folder, cause)),
    };
    read.map(|entry| {
        entry
            .map(|entry| entry.path())
            .map_err(|cause| unreadable(folder, cause))
    })
    .collect()
}

/// The world folder and every folder that can hold a dimension of it, in each layout.
fn dimension_folders(level_folder: &Path) -> Result<Vec<PathBuf>, WorldInfoError> {
    let mut folders = vec![
        level_folder.to_path_buf(),
        level_folder.join("DIM-1"),
        level_folder.join("DIM1"),
    ];
    let mut parents = vec![level_folder.join("dimensions")];
    for _ in 0..MAX_DIMENSION_DEPTH {
        let mut children = Vec::new();
        for parent in &parents {
            children.extend(entries(parent)?.into_iter().filter(|path| {
                path.is_dir()
                    && !matches!(
                        path.file_name().and_then(|name| name.to_str()),
                        Some("data" | "entities" | "poi" | "region")
                    )
            }));
        }
        folders.extend(children.iter().cloned());
        parents = children;
    }
    Ok(folders)
}

/// Reads a file to its end. `false`: it does not exist.
fn probe(path: &Path) -> Result<bool, WorldInfoError> {
    match File::open(path).and_then(|mut file| io::copy(&mut file, &mut io::sink())) {
        Ok(_) => Ok(true),
        Err(cause) if cause.kind() == ErrorKind::NotFound => Ok(false),
        Err(cause) => Err(unreadable(path, cause)),
    }
}

/// Fails for a data file of the world that gives an IO error. A default in its place would be
/// saved over content that nobody has seen. A broken file is not an error here: its reader keeps
/// a copy.
///
/// An `_old` copy counts when its file is absent, as after a crash during a save.
pub fn check_data_files(level_folder: &Path) -> Result<(), WorldInfoError> {
    let mut paths = vec![level_folder.join("level.dat")];
    for folder in dimension_folders(level_folder)? {
        let data = minecraft_data_dir(&folder);
        paths.extend(DATA_FILES.map(|name| data.join(name)));
    }
    for path in paths {
        if !probe(&path)? {
            probe(&old_path(&path))?;
        }
    }
    Ok(())
}

/// Whether a dimension of the world has a region file with content.
pub fn has_region_files(level_folder: &Path) -> Result<bool, WorldInfoError> {
    for folder in dimension_folders(level_folder)? {
        for path in entries(&folder.join("region"))? {
            let is_region = path
                .extension()
                .and_then(|extension| extension.to_str())
                .is_some_and(|extension| REGION_EXTENSIONS.contains(&extension));
            if is_region
                && fs::metadata(&path)
                    .map_err(|cause| unreadable(&path, cause))?
                    .len()
                    > 0
            {
                return Ok(true);
            }
        }
    }
    Ok(false)
}

/// Fails when a new world in `level_folder` would sit on the terrain of an old one, whose seed
/// only the lost `level.dat` knew.
///
/// Call it for the main world when neither `level.dat` nor `level.dat_old` exists. Another world
/// of the server can have region files and no `level.dat`: it takes the seed of the main world.
pub fn check_new_world(level_folder: &Path) -> Result<(), WorldInfoError> {
    if has_region_files(level_folder)? {
        return Err(WorldInfoError::RegionsWithoutLevelDat {
            folder: level_folder.to_path_buf(),
        });
    }
    Ok(())
}

/// Fails for a world that has folders of the layout before Minecraft 26.1. The players of
/// `playerdata/` would join with nothing, and new terrain could start beside `region/`.
pub fn check_layout(level_folder: &Path) -> Result<(), WorldInfoError> {
    let folders: Vec<_> = pumpkin_datafix::file_fixes::legacy_folders(level_folder)
        .map_err(|cause| unreadable(level_folder, cause))?
        .into_iter()
        .map(|(folder, _)| folder.display().to_string())
        .collect();
    if folders.is_empty() {
        return Ok(());
    }
    Err(WorldInfoError::OldLayout {
        folders: folders.join(", "),
    })
}
