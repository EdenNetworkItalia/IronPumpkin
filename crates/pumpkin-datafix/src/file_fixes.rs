//! Vanilla `FileFixerUpper` world directory migrations (v4772: `DimensionStorageFileFix` and
//! `PlayerStorageFileFix`).

use std::{
    collections::HashSet,
    fs, io,
    path::{Path, PathBuf},
};

/// Moves legacy pre-26.1 world folders (`region/`, `DIM-1/`, `DIM1/`, `playerdata/`,
/// `advancements/`, `stats/`, and `data/*.dat`) into the 26.1+ directory layout.
///
/// A data file goes to its place also when a newer file is there. The newer file is then kept
/// under another name, and its path is returned.
///
/// # Errors
/// A folder is in both layouts and both have files: only the operator knows which one is right, and
/// a mix of them can hold an item twice. Nothing moves then.
pub fn upgrade_world_layout(root_folder: &Path) -> io::Result<Vec<PathBuf>> {
    let folders = legacy_folders(root_folder)?;
    let mut conflicts = Vec::new();
    for (source, destination) in &folders {
        if has_entries(source)? && has_entries(destination)? {
            conflicts.push(format!(
                "{} and {}",
                source.display(),
                destination.display()
            ));
        }
    }
    if !conflicts.is_empty() {
        return Err(io::Error::other(format!(
            "the world has these folders in the old and in the new layout: {}. The old folder has \
             the data from before the change of the layout, the new one has what a later start \
             wrote. Copy the world, move the folder that you do not want out of it, together with \
             the folders beside it that belong to it (region, entities and poi, or the player \
             folders), then start again with --force-upgrade. Nothing was moved",
            conflicts.join(", ")
        )));
    }
    for (source, destination) in &folders {
        // One of the two is empty, and `remove_dir` removes only an empty folder.
        if destination.try_exists()? {
            if !has_entries(source)? {
                fs::remove_dir(source)?;
                continue;
            }
            fs::remove_dir(destination)?;
        }
        move_if_absent(source, destination)?;
    }

    let kept = move_data_files(root_folder)?;

    // Clean up empty DIM-1 / DIM1 directories if all contents moved out.
    for empty_dir in ["DIM-1/data", "DIM1/data", "DIM-1", "DIM1"] {
        let _ = fs::remove_dir(root_folder.join(empty_dir));
    }

    Ok(kept)
}

/// Each folder of the old layout that `root_folder` holds, and the place where it belongs.
pub fn legacy_folders(root_folder: &Path) -> io::Result<Vec<(PathBuf, PathBuf)>> {
    let dimensions = root_folder.join("dimensions/minecraft");
    let mut folders = Vec::new();
    // DimensionStorageFileFix: region, entities, poi
    for (source, destination) in [
        (root_folder.to_path_buf(), dimensions.join("overworld")),
        (root_folder.join("DIM-1"), dimensions.join("the_nether")),
        (root_folder.join("DIM1"), dimensions.join("the_end")),
    ] {
        for folder in ["region", "entities", "poi"] {
            folders.push((source.join(folder), destination.join(folder)));
        }
    }
    // PlayerStorageFileFix
    let players = root_folder.join("players");
    for (source, destination) in [
        ("playerdata", "data"),
        ("advancements", "advancements"),
        ("stats", "stats"),
    ] {
        folders.push((root_folder.join(source), players.join(destination)));
    }

    let mut present = Vec::new();
    for folder in folders {
        if folder.0.try_exists()? {
            present.push(folder);
        }
    }
    Ok(present)
}

/// Whether a folder has an entry. A missing folder has none.
fn has_entries(folder: &Path) -> io::Result<bool> {
    match fs::read_dir(folder) {
        Ok(mut entries) => entries.next().transpose().map(|entry| entry.is_some()),
        Err(error) if error.kind() == io::ErrorKind::NotFound => Ok(false),
        Err(error) => Err(error),
    }
}

/// The data files of the old layout that `root_folder` holds. The server does not read them.
pub fn legacy_data_files(root_folder: &Path) -> io::Result<Vec<PathBuf>> {
    Ok(data_moves(root_folder)?
        .into_iter()
        .map(|(source, _)| source)
        .collect())
}

/// Each data file of the old layout and the place where it belongs. Only a regular file counts: a
/// command storage namespace can have the name of one of these files, and it is a folder.
fn data_moves(root_folder: &Path) -> io::Result<Vec<(PathBuf, PathBuf)>> {
    let mut moves = Vec::new();

    // DimensionStorageFileFix: per-dimension data files
    for (src_data, dst_data) in [
        (
            root_folder.join("data"),
            root_folder.join("dimensions/minecraft/overworld/data/minecraft"),
        ),
        (
            root_folder.join("DIM-1/data"),
            root_folder.join("dimensions/minecraft/the_nether/data/minecraft"),
        ),
        (
            root_folder.join("DIM1/data"),
            root_folder.join("dimensions/minecraft/the_end/data/minecraft"),
        ),
    ] {
        for (source, destination) in [
            ("chunks.dat", "chunk_tickets.dat"),
            ("raids.dat", "raids.dat"),
            ("raids_end.dat", "raids.dat"),
            ("world_border.dat", "world_border.dat"),
        ] {
            moves.push((src_data.join(source), dst_data.join(destination)));
        }
    }

    let data_dir = root_folder.join("data");
    if data_dir.is_dir() {
        let mc_data = data_dir.join("minecraft");
        for (source, destination) in [
            ("scoreboard.dat", "scoreboard.dat"),
            ("stopwatches.dat", "stopwatches.dat"),
            ("random_sequences.dat", "random_sequences.dat"),
            ("idcounts.dat", "maps/last_id.dat"),
        ] {
            moves.push((data_dir.join(source), mc_data.join(destination)));
        }
        for entry in fs::read_dir(&data_dir)? {
            let entry = entry?;
            let file_name = entry.file_name();
            let Some(name) = file_name.to_str() else {
                continue;
            };
            if let Some(num) = name
                .strip_prefix("map_")
                .and_then(|s| s.strip_suffix(".dat"))
                && !num.is_empty()
                && num.bytes().all(|b| b.is_ascii_digit())
            {
                moves.push((entry.path(), mc_data.join(format!("maps/{num}.dat"))));
            } else if let Some(ns) = name
                .strip_prefix("command_storage_")
                .and_then(|s| s.strip_suffix(".dat"))
                && is_namespace(ns)
            {
                moves.push((
                    entry.path(),
                    data_dir.join(format!("{ns}/command_storage.dat")),
                ));
            }
        }
    }

    moves.retain(|(source, _)| source.is_file());
    Ok(moves)
}

/// Vanilla `Identifier.isValidNamespace`. It refuses `..`, which would leave the data folder.
fn is_namespace(namespace: &str) -> bool {
    !namespace.is_empty()
        && namespace != ".."
        && namespace
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'-' | b'.'))
}

fn move_data_files(root_folder: &Path) -> io::Result<Vec<PathBuf>> {
    let mut kept = Vec::new();
    // `raids.dat` and `raids_end.dat` have one destination: the first one wins.
    let mut taken = HashSet::new();
    for (source, destination) in data_moves(root_folder)? {
        if !taken.insert(destination.clone()) {
            continue;
        }
        if destination.is_file() {
            let aside = free_name(&destination);
            fs::rename(&destination, &aside)?;
            kept.push(aside);
        }
        move_if_absent(&source, &destination)?;
    }
    Ok(kept)
}

/// A name next to `file` that nothing has.
fn free_name(file: &Path) -> PathBuf {
    let mut number = 0;
    loop {
        let mut name = file.as_os_str().to_owned();
        name.push("_before_upgrade");
        if number > 0 {
            name.push(format!("_{number}"));
        }
        let name = PathBuf::from(name);
        if !name.exists() {
            return name;
        }
        number += 1;
    }
}

fn move_if_absent(src: &Path, dst: &Path) -> io::Result<()> {
    if !src.exists() || dst.exists() {
        return Ok(());
    }
    if let Some(parent) = dst.parent() {
        fs::create_dir_all(parent)?;
    }
    fs::rename(src, dst)
}

#[cfg(test)]
mod tests {
    use super::*;

    /// A run without the upgrade gives `level.dat` the current version and writes new files. The
    /// old data still moves later, and no file is lost.
    #[test]
    fn a_late_upgrade_moves_the_data_files_over_the_newer_ones() -> io::Result<()> {
        let folder = std::env::temp_dir().join(format!(
            "pumpkin-datafix-late-upgrade-{}",
            std::process::id()
        ));
        let data = folder.join("data");
        fs::create_dir_all(data.join("minecraft"))?;
        // A namespace with the name of an old file is a folder.
        fs::create_dir_all(data.join("stopwatches.dat"))?;
        fs::write(data.join("scoreboard.dat"), b"old")?;
        fs::write(data.join("command_storage_mymod.dat"), b"storage")?;
        fs::write(data.join("command_storage_...dat"), b"outside")?;
        fs::write(data.join("minecraft/scoreboard.dat"), b"new")?;

        assert_eq!(legacy_data_files(&folder)?.len(), 2);
        let kept = upgrade_world_layout(&folder)?;

        assert_eq!(fs::read(data.join("minecraft/scoreboard.dat"))?, b"old");
        assert_eq!(
            fs::read(data.join("mymod/command_storage.dat"))?,
            b"storage"
        );
        assert_eq!(kept, [data.join("minecraft/scoreboard.dat_before_upgrade")]);
        assert_eq!(fs::read(&kept[0])?, b"new");
        assert!(data.join("stopwatches.dat").is_dir());
        assert!(!folder.join("command_storage.dat").exists());
        assert!(legacy_data_files(&folder)?.is_empty());
        fs::remove_dir_all(&folder)
    }

    fn write(path: &Path, content: &[u8]) -> io::Result<()> {
        fs::create_dir_all(path.parent().expect("a file in a folder"))?;
        fs::write(path, content)
    }

    /// The folders move also when `level.dat` has the current version. A folder that is in both
    /// layouts stops the upgrade before the first move, unless one of the two is empty.
    #[test]
    fn a_late_upgrade_moves_the_folders_and_never_mixes_two() -> io::Result<()> {
        let folder = std::env::temp_dir().join(format!(
            "pumpkin-datafix-late-folders-{}",
            std::process::id()
        ));
        let overworld = folder.join("dimensions/minecraft/overworld");
        let nether = folder.join("dimensions/minecraft/the_nether");
        write(&folder.join("region/r.0.0.mca"), b"old region")?;
        write(&folder.join("DIM-1/region/r.0.0.mca"), b"old nether")?;
        write(&folder.join("playerdata/a.dat"), b"old player")?;
        write(&folder.join("players/data/a.dat"), b"new player")?;
        write(&folder.join("players/stats/a.json"), b"new stats")?;
        fs::create_dir_all(folder.join("stats"))?;
        fs::create_dir_all(overworld.join("region"))?;

        let error = upgrade_world_layout(&folder).expect_err("the player data is there twice");
        assert!(error.to_string().contains("playerdata"), "{error}");
        assert!(!error.to_string().contains("overworld"), "{error}");
        assert_eq!(fs::read(folder.join("region/r.0.0.mca"))?, b"old region");
        assert_eq!(fs::read(folder.join("playerdata/a.dat"))?, b"old player");
        assert_eq!(fs::read(folder.join("players/data/a.dat"))?, b"new player");

        fs::rename(folder.join("players/data"), folder.join("not_wanted"))?;
        assert!(upgrade_world_layout(&folder)?.is_empty());
        assert_eq!(fs::read(overworld.join("region/r.0.0.mca"))?, b"old region");
        assert_eq!(fs::read(nether.join("region/r.0.0.mca"))?, b"old nether");
        assert_eq!(fs::read(folder.join("players/data/a.dat"))?, b"old player");
        assert_eq!(fs::read(folder.join("players/stats/a.json"))?, b"new stats");
        assert!(!folder.join("DIM-1").exists());
        assert!(legacy_folders(&folder)?.is_empty());
        fs::remove_dir_all(&folder)
    }
}
