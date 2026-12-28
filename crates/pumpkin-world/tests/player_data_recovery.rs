//! An unreadable player file or world data file is kept, never replaced by default data.
//!
//! Vanilla reference: `PlayerDataStorage.load` and `backup` (an unreadable file is copied to
//! `<uuid>_corrupted_<time>.dat` and `<uuid>.dat_old` is read instead), `PlayerDataStorage.save`
//! and `Util.safeReplaceFile` (a save writes a temporary file, keeps the old file as `.dat_old`,
//! then renames the temporary file into place).
#![allow(clippy::expect_used, clippy::unwrap_used)]

use std::{
    fs,
    path::{Path, PathBuf},
};

use pumpkin_nbt::{
    MAX_NBT_DEPTH, NbtCompound,
    nbt_compress::{read_gzip_compound_tag, write_gzip_compound_tag_to_bytes},
};
use pumpkin_util::math::vector2::Vector2;
use pumpkin_world::{
    data::player_data::PlayerDataStorage,
    world_info::data_files::{
        WeatherData, WorldClocksData, minecraft_data_dir, read_forced_chunks, read_weather,
        read_world_clocks, write_forced_chunks, write_weather, write_world_clocks,
    },
};
use tempfile::TempDir;
use uuid::Uuid;

fn scratch() -> TempDir {
    TempDir::new_in(env!("CARGO_TARGET_TMPDIR")).unwrap()
}

fn player(value: i32) -> NbtCompound {
    let mut data = NbtCompound::new();
    data.put_int("Score", value);
    data
}

/// A compound with `depth` levels around one leaf: the file of a player whose custom data fits
/// the network limit but passes `MAX_NBT_DEPTH` once it sits inside the player file.
fn nested_past_the_limit() -> NbtCompound {
    let mut inner = player(1);
    for _ in 0..MAX_NBT_DEPTH + 8 {
        let mut outer = NbtCompound::new();
        outer.put_compound("n", inner);
        inner = outer;
    }
    inner
}

fn corrupted_copies(dir: &Path, uuid: &Uuid) -> Vec<PathBuf> {
    let prefix = format!("{uuid}_corrupted_");
    let mut copies: Vec<_> = fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .is_some_and(|name| name.to_string_lossy().starts_with(&prefix))
        })
        .collect();
    copies.sort();
    copies
}

fn score(storage: &PlayerDataStorage, uuid: &Uuid) -> Option<i32> {
    match storage.load_player_data(uuid) {
        Ok((true, data)) => data.get_int("Score"),
        _ => None,
    }
}

/// The file of the player is cut short, as after a full disk or a crash during a write.
#[test]
fn a_truncated_player_file_is_kept_and_a_save_does_not_touch_the_copy() {
    let dir = scratch();
    let storage = PlayerDataStorage::new(dir.path(), true);
    let uuid = Uuid::new_v4();
    let path = storage.get_player_data_path(&uuid);

    storage.save_player_data(&uuid, player(7)).unwrap();
    let good = fs::read(&path).unwrap();
    let truncated = good[..good.len() / 2].to_vec();
    fs::write(&path, &truncated).unwrap();

    assert!(
        storage.load_player_data(&uuid).is_err(),
        "no readable copy exists, so the player starts with default data"
    );
    assert_eq!(
        fs::read(&path).unwrap(),
        truncated,
        "the file is not changed"
    );
    assert!(corrupted_copies(dir.path(), &uuid).is_empty());

    // The player does not join, and no save replaces the file until it reads again.
    assert!(storage.save_player_data(&uuid, player(1)).is_err());
    assert_eq!(fs::read(&path).unwrap(), truncated);
    assert!(!path.with_extension("dat_old").exists());
    fs::remove_file(&path).unwrap();
    assert!(!storage.load_player_data(&uuid).unwrap().0);
    storage.save_player_data(&uuid, player(1)).unwrap();
    assert_eq!(score(&storage, &uuid), Some(1));
}

#[test]
fn a_player_file_nested_past_the_limit_is_kept() {
    let dir = scratch();
    let storage = PlayerDataStorage::new(dir.path(), true);
    let uuid = Uuid::new_v4();
    let path = storage.get_player_data_path(&uuid);

    let deep = write_gzip_compound_tag_to_bytes(nested_past_the_limit()).unwrap();
    assert!(
        read_gzip_compound_tag(std::io::Cursor::new(&deep)).is_err(),
        "the file is past the NBT depth limit"
    );
    fs::write(&path, &deep).unwrap();

    assert!(storage.load_player_data(&uuid).is_err());
    assert!(storage.save_player_data(&uuid, player(1)).is_err());
    assert_eq!(fs::read(&path).unwrap(), deep);
    assert!(corrupted_copies(dir.path(), &uuid).is_empty());
}

#[test]
fn the_old_copy_loads_when_the_player_file_is_unreadable() {
    let dir = scratch();
    let storage = PlayerDataStorage::new(dir.path(), true);
    let uuid = Uuid::new_v4();
    let path = storage.get_player_data_path(&uuid);

    storage.save_player_data(&uuid, player(1)).unwrap();
    storage.save_player_data(&uuid, player(2)).unwrap();
    let deep = write_gzip_compound_tag_to_bytes(nested_past_the_limit()).unwrap();
    fs::write(&path, &deep).unwrap();

    assert_eq!(
        score(&storage, &uuid),
        Some(1),
        "`.dat_old` holds the save before"
    );
    assert_eq!(
        fs::read(&path).unwrap(),
        deep,
        "the file is not changed by the read"
    );
    let kept = corrupted_copies(dir.path(), &uuid);
    assert_eq!(kept.len(), 1);
    assert_eq!(fs::read(&kept[0]).unwrap(), deep);

    // The save that follows keeps the unreadable file as `.dat_old` and the copy as it is.
    storage.save_player_data(&uuid, player(3)).unwrap();
    assert_eq!(score(&storage, &uuid), Some(3));
    assert_eq!(fs::read(&kept[0]).unwrap(), deep);
}

#[test]
fn a_save_keeps_the_previous_file_as_old() {
    let dir = scratch();
    let storage = PlayerDataStorage::new(dir.path(), true);
    let uuid = Uuid::new_v4();
    let path = storage.get_player_data_path(&uuid);
    let old = path.with_extension("dat_old");

    storage.save_player_data(&uuid, player(1)).unwrap();
    assert!(!old.exists());
    storage.save_player_data(&uuid, player(2)).unwrap();

    let old_data = read_gzip_compound_tag(fs::File::open(&old).unwrap()).unwrap();
    assert_eq!(old_data.get_int("Score"), Some(1));
    assert_eq!(score(&storage, &uuid), Some(2));
    let mut names: Vec<_> = fs::read_dir(dir.path())
        .unwrap()
        .map(|entry| entry.unwrap().file_name().to_string_lossy().into_owned())
        .collect();
    names.sort();
    assert_eq!(
        names,
        [format!("{uuid}.dat"), format!("{uuid}.dat_old")],
        "no temporary file stays"
    );
}

/// A crash between the two renames of a save leaves `.dat_old` and no `.dat`.
#[test]
fn a_crash_between_the_steps_of_a_save_leaves_a_readable_file() {
    let dir = scratch();
    let storage = PlayerDataStorage::new(dir.path(), true);
    let uuid = Uuid::new_v4();
    let path = storage.get_player_data_path(&uuid);

    storage.save_player_data(&uuid, player(5)).unwrap();
    fs::rename(&path, path.with_extension("dat_old")).unwrap();

    assert_eq!(score(&storage, &uuid), Some(5));
    assert!(corrupted_copies(dir.path(), &uuid).is_empty());
}

#[test]
fn a_missing_player_file_is_a_new_player() {
    let dir = scratch();
    let storage = PlayerDataStorage::new(dir.path(), true);
    let uuid = Uuid::new_v4();

    let (found, data) = storage.load_player_data(&uuid).unwrap();
    assert!(!found);
    assert!(data.child_tags.is_empty());
    assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 0);
}

/// The world loop reads a file, falls back to defaults and saves: the save must not destroy the
/// file that failed to read.
#[test]
fn an_unreadable_world_data_file_survives_the_default_and_the_next_save() {
    let dir = scratch();
    let world = dir.path();
    let mut clocks = WorldClocksData::default();
    clocks.clocks.insert(
        "minecraft:the_end".to_string(),
        pumpkin_world::world_info::data_files::DimensionClock { total_ticks: 99 },
    );
    write_world_clocks(world, &clocks).unwrap();
    let path = minecraft_data_dir(world).join("world_clocks.dat");
    let truncated = fs::read(&path).unwrap()[..20].to_vec();
    fs::write(&path, &truncated).unwrap();

    assert_eq!(read_world_clocks(world), WorldClocksData::default());
    write_world_clocks(world, &WorldClocksData::default()).unwrap();

    let kept: Vec<_> = fs::read_dir(minecraft_data_dir(world))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name().is_some_and(|name| {
                name.to_string_lossy()
                    .starts_with("world_clocks_corrupted_")
            })
        })
        .collect();
    assert_eq!(kept.len(), 1);
    assert_eq!(fs::read(&kept[0]).unwrap(), truncated);
}

#[test]
fn the_old_copy_of_a_world_data_file_is_read() {
    let dir = scratch();
    let world = dir.path();
    let weather = |raining| WeatherData {
        raining,
        data_version: 5023,
        ..WeatherData::default()
    };
    write_weather(world, &weather(true)).unwrap();
    write_weather(world, &weather(false)).unwrap();
    let path = minecraft_data_dir(world).join("weather.dat");
    fs::write(&path, b"cut").unwrap();

    assert!(
        read_weather(world).raining,
        "`weather.dat_old` has the first save"
    );

    // The crash window of a save: `weather.dat` is gone and `weather.dat_old` is whole.
    fs::remove_file(&path).unwrap();
    assert!(read_weather(world).raining);
}

#[test]
fn unreadable_forced_chunks_fall_back_to_the_old_copy_and_stay_on_disk() {
    let dir = scratch();
    let level = dir.path();
    write_forced_chunks(level, [Vector2::new(1, 2)]).unwrap();
    write_forced_chunks(level, [Vector2::new(3, 4)]).unwrap();
    let path = minecraft_data_dir(level).join("chunk_tickets.dat");
    fs::write(&path, b"cut").unwrap();

    assert_eq!(read_forced_chunks(level), [Vector2::new(1, 2)]);
    assert_eq!(fs::read(&path).unwrap(), b"cut");

    write_forced_chunks(level, [Vector2::new(5, 6)]).unwrap();
    assert_eq!(read_forced_chunks(level), [Vector2::new(5, 6)]);
}

/// `Snapshot::keep_stored` reads the file of an online player. A disk error of that read that
/// passes must not stop the later saves of this player.
#[test]
fn review_a_disk_error_that_passed_does_not_stop_the_saves() {
    let dir = scratch();
    let storage = PlayerDataStorage::new(dir.path(), true);
    let uuid = Uuid::new_v4();
    storage.save_player_data(&uuid, player(1)).unwrap();
    let path = storage.get_player_data_path(&uuid);
    let aside = path.with_extension("aside");
    fs::rename(&path, &aside).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(storage.load_player_data(&uuid).is_err());
    fs::remove_dir(&path).unwrap();
    fs::rename(&aside, &path).unwrap();
    storage
        .save_player_data(&uuid, player(2))
        .expect("the disk works again");
}

/// The server cannot replace the file, so the newest state is in the second place. The administrator
/// deletes the file that blocks the save, and the older `.dat_old` copy stays.
#[cfg(unix)]
#[test]
fn review_the_second_place_wins_over_the_old_copy_of_a_deleted_file() {
    use std::os::unix::fs::PermissionsExt;
    let dir = scratch();
    let storage = PlayerDataStorage::new(dir.path(), true);
    let uuid = Uuid::new_v4();
    let save = |value: i32| {
        let ready = storage.prepare_player_data(&uuid, player(value)).unwrap();
        ready.put_in_place().unwrap()
    };
    assert_eq!((save(1), save(2)), (None, None));
    fs::create_dir(dir.path().join("unwritten")).unwrap();
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o555)).unwrap();
    if fs::write(dir.path().join("probe"), b"").is_ok() {
        // No mode stops root.
        return;
    }
    let reason = save(3);
    fs::set_permissions(dir.path(), fs::Permissions::from_mode(0o755)).unwrap();
    assert!(reason.is_some(), "the save used the second place");
    assert_eq!(score(&storage, &uuid), Some(3));

    fs::remove_file(storage.get_player_data_path(&uuid)).unwrap();
    let restarted = PlayerDataStorage::new(dir.path(), true);
    assert_eq!(score(&restarted, &uuid), Some(3), "the newest state");
}
