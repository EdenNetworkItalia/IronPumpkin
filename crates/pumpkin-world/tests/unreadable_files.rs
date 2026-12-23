//! A read error never ends with default data over the only copy of a file.
#![cfg(unix)]
#![allow(clippy::unwrap_used, clippy::expect_used)]

use pumpkin_nbt::{compound::NbtCompound, nbt_compress::write_gzip_compound_tag};
use pumpkin_world::{
    data::safe_file::{backup_corrupted, keep_unreadable, write_atomic},
    world_info::{
        MINIMUM_SUPPORTED_LEVEL_VERSION, MINIMUM_SUPPORTED_WORLD_DATA_VERSION, WorldInfoReader,
        anvil::AnvilLevelInfo,
    },
};
use std::{
    fs,
    os::unix::fs::{MetadataExt, PermissionsExt, chown, symlink},
    path::Path,
};

fn level(name: &str, seed: Option<i64>) -> Vec<u8> {
    let mut data = NbtCompound::new();
    data.put_int("DataVersion", MINIMUM_SUPPORTED_WORLD_DATA_VERSION);
    data.put_int("version", MINIMUM_SUPPORTED_LEVEL_VERSION);
    data.put_string("LevelName", name.to_string());
    if let Some(seed) = seed {
        let mut settings = NbtCompound::new();
        settings.put_long("seed", seed);
        data.put_compound("WorldGenSettings", settings);
    }
    let mut root = NbtCompound::new();
    root.put_compound("Data", data);
    let mut bytes = Vec::new();
    write_gzip_compound_tag(root, &mut bytes).unwrap();
    bytes
}

fn holding(dir: &Path, bytes: &[u8]) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter(|entry| fs::read(entry.as_ref().unwrap().path()).is_ok_and(|b| b == bytes))
        .count()
}

fn corrupted(dir: &Path) -> usize {
    fs::read_dir(dir)
        .unwrap()
        .filter(|e| {
            e.as_ref()
                .unwrap()
                .file_name()
                .to_string_lossy()
                .contains("_corrupted_")
        })
        .count()
}

fn mode(path: &Path, mode: u32) {
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
}

#[test]
fn read_only_folder_keeps_the_only_copy() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.json");
    fs::write(&path, b"[{broken").unwrap();
    mode(dir.path(), 0o555);
    keep_unreadable(&path, &"parse error");
    let _ = write_atomic(&path, b"[]");
    mode(dir.path(), 0o755);
    assert_eq!(holding(dir.path(), b"[{broken"), 1, "the only copy is gone");
}

#[test]
fn a_save_through_a_dangling_link_creates_its_target() {
    let dir = tempfile::tempdir().unwrap();
    let (target, link) = (dir.path().join("target.json"), dir.path().join("ops.json"));
    symlink(&target, &link).unwrap();
    write_atomic(&link, b"[]").unwrap();
    assert!(link.is_symlink(), "the link was replaced by a file");
    assert!(target.exists());
}

#[test]
fn two_breakages_in_one_second_keep_both() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.json");
    // 20 breakages take far less than 20 seconds, so names collide.
    for n in 0..20 {
        fs::write(&path, format!("[{{broken {n}")).unwrap();
        backup_corrupted(&path).unwrap();
    }
    assert_eq!(corrupted(dir.path()), 20);
}

#[test]
fn a_save_keeps_the_group_and_the_mode() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("ops.json");
    fs::write(&path, b"[1]").unwrap();
    let own = fs::metadata(&path).unwrap().gid();
    let groups = std::process::Command::new("id").arg("-G").output().unwrap();
    let Some(other) = String::from_utf8(groups.stdout)
        .unwrap()
        .split_whitespace()
        .filter_map(|g| g.parse::<u32>().ok())
        .find(|g| *g != own && chown(&path, None, Some(*g)).is_ok())
    else {
        return; // The user has no other group.
    };
    mode(&path, 0o660);
    write_atomic(&path, b"[2]").unwrap();
    let after = fs::metadata(&path).unwrap();
    assert_eq!(after.mode() & 0o777, 0o660);
    assert_eq!(after.gid(), other, "the group changed");
}

/// `getUnfixedDataTagWithFallback` falls back only on an IO or NBT error of level.dat itself.
#[test]
fn readable_level_dat_without_seed_is_not_replaced() {
    let dir = tempfile::tempdir().unwrap();
    let path = dir.path().join("level.dat");
    let current = level("Current", None);
    fs::write(&path, &current).unwrap();
    fs::write(dir.path().join("level.dat_old"), level("Stale", Some(7))).unwrap();
    assert!(AnvilLevelInfo.read_world_info(dir.path()).is_err());
    assert_eq!(
        fs::read(&path).unwrap(),
        current,
        "a readable level.dat was replaced"
    );
}

#[test]
fn read_only_folder_with_good_old_copy_starts() {
    let dir = tempfile::tempdir().unwrap();
    fs::write(dir.path().join("level.dat"), b"broken").unwrap();
    fs::write(dir.path().join("level.dat_old"), level("Old", Some(7))).unwrap();
    mode(dir.path(), 0o555);
    let read = AnvilLevelInfo.read_world_info(dir.path());
    mode(dir.path(), 0o755);
    assert_eq!(holding(dir.path(), b"broken"), 1);
    assert_eq!(
        read.map(|level| level.level_name)
            .map_err(|e| e.to_string()),
        Ok("Old".into())
    );
}

/// Run by hand: `FULL_DISK_DIR` is the folder of a tmpfs of a few hundred KiB.
#[test]
#[ignore = "needs a small file system"]
fn a_full_disk_keeps_both_level_files() {
    let dir = std::env::var("FULL_DISK_DIR").unwrap();
    let dir = Path::new(&dir);
    let good = level("Old", Some(7));
    fs::write(dir.join("level.dat_old"), &good).unwrap();
    fs::write(dir.join("level.dat"), b"broken").unwrap();
    fs::write(dir.join("fill"), vec![1u8; 64 << 20]).unwrap_err();
    for start in 1..=3 {
        let read = AnvilLevelInfo.read_world_info(dir);
        assert_eq!(read.unwrap().level_name, "Old", "start {start}");
        assert_eq!(fs::read(dir.join("level.dat")).unwrap(), b"broken");
        assert_eq!(fs::read(dir.join("level.dat_old")).unwrap(), good);
        assert_eq!(corrupted(dir), 0);
        // The name of a kept file has a resolution of one second.
        std::thread::sleep(std::time::Duration::from_millis(1100));
    }

    fs::remove_file(dir.join("fill")).unwrap();
    assert_eq!(
        AnvilLevelInfo.read_world_info(dir).unwrap().level_name,
        "Old"
    );
    assert_eq!(fs::read(dir.join("level.dat")).unwrap(), good);
    assert_eq!(corrupted(dir), 1);
}

/// Run by hand: `MOUNTED_FILE` is a file mounted by itself from a full file system.
#[test]
#[ignore = "needs a mounted file"]
fn a_full_disk_keeps_a_file_that_is_mounted_by_itself() {
    let path = std::env::var("MOUNTED_FILE").unwrap();
    let path = Path::new(&path);
    let before = fs::read(path).unwrap();
    let longer = format!("[{}]", "1,".repeat(20_000));
    write_atomic(path, longer.as_bytes()).unwrap_err();
    assert_eq!(fs::read(path).unwrap(), before);
    write_atomic(path, b"[2]").unwrap();
    assert_eq!(fs::read(path).unwrap(), b"[2]");
}
