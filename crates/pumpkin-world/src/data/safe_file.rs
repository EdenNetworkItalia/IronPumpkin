//! Crash-safe saves of single files and reads that never lose the original.
//!
//! A save writes a temporary file, keeps the current file as `<name>_old` and then renames the
//! temporary file into place, as vanilla `Util.safeReplaceFile` does. A read that fails keeps a copy
//! of the unreadable file under `<name>_corrupted_<timestamp>` and tries `<name>_old`, as vanilla
//! `PlayerDataStorage.load` and `backup` do. A caller that falls back to default data after a failed
//! read therefore never destroys the only copy of the data that failed to read.
//! [`write_atomic`] saves the files that an administrator edits, without an `_old` copy.

use std::{
    fmt::Display,
    fs::{self, File},
    io::{self, Cursor, ErrorKind, Read, Seek, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use pumpkin_nbt::{
    Nbt, compound::NbtCompound, deserializer::NbtReadHelperJava,
    nbt_compress::read_gzip_compound_tag,
};
use tracing::{error, warn};

const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];
const MAX_PLAIN_NBT_BYTES: u64 = 64 * 1024 * 1024;

/// Why a file could not be read.
#[derive(Debug, thiserror::Error)]
pub enum ReadError {
    #[error("{0}")]
    Io(#[from] io::Error),
    #[error("{0}")]
    Nbt(#[from] pumpkin_nbt::Error),
}

/// The number of saves in this process, for the name of a temporary file.
static SAVES: AtomicU64 = AtomicU64::new(0);

/// Held for the renames of one save. The renames of two saves of one file must not interleave.
static REPLACING: Mutex<()> = Mutex::new(());

/// Renames a file. As vanilla `Util.runWithRetries` it tries 10 times: on Windows a virus scanner
/// or a backup that has the file open denies the rename for a moment.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let mut attempt = 1;
    loop {
        match fs::rename(from, to) {
            Err(denied) if denied.kind() == ErrorKind::PermissionDenied && attempt < 10 => {
                std::thread::sleep(Duration::from_millis(attempt * 5));
                attempt += 1;
            }
            result => return result,
        }
    }
}

/// The path of the previous copy of a file: `<name>.dat` gives `<name>.dat_old`.
#[must_use]
pub fn old_path(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push("_old");
    PathBuf::from(name)
}

/// The path of the kept copy of an unreadable file: `<name>.dat` gives
/// `<name>_corrupted_<timestamp>.dat`.
fn corrupted_path(path: &Path) -> PathBuf {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let extension = path
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();
    path.with_file_name(format!(
        "{stem}_corrupted_{}{extension}",
        file_name_timestamp()
    ))
}

/// The current time in UTC as `YYYY-MM-DD_HH-MM-SS`, the format of vanilla `FileNameDateFormatter`.
pub(crate) fn file_name_timestamp() -> String {
    let seconds = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |elapsed| elapsed.as_secs());
    format_file_name_timestamp(seconds)
}

fn format_file_name_timestamp(seconds: u64) -> String {
    let (days, time_of_day) = (seconds / 86_400, seconds % 86_400);
    // Civil date from days since 1970-01-01 (Howard Hinnant's `civil_from_days`).
    let shifted = i64::try_from(days).unwrap_or(0) + 719_468;
    let era = shifted.div_euclid(146_097);
    let day_of_era = shifted.rem_euclid(146_097);
    let year_of_era =
        (day_of_era - day_of_era / 1460 + day_of_era / 36_524 - day_of_era / 146_096) / 365;
    let day_of_year = day_of_era - (365 * year_of_era + year_of_era / 4 - year_of_era / 100);
    let month_index = (5 * day_of_year + 2) / 153;
    let day = day_of_year - (153 * month_index + 2) / 5 + 1;
    let month = if month_index < 10 {
        month_index + 3
    } else {
        month_index - 9
    };
    let year = year_of_era + era * 400 + i64::from(month <= 2);
    format!(
        "{year:04}-{month:02}-{day:02}_{:02}-{:02}-{:02}",
        time_of_day / 3600,
        time_of_day % 3600 / 60,
        time_of_day % 60
    )
}

/// Keeps an unreadable file as `<name>_corrupted_<timestamp>.<extension>` (vanilla
/// `PlayerDataStorage.backup`).
///
/// The file is copied. It is moved when it cannot be copied, because the next saves would destroy
/// it. A file whose bytes an earlier copy already holds gets no second copy.
///
/// Returns the path of the kept file. A failure is logged and gives `None`.
pub fn backup_corrupted(path: &Path) -> Option<PathBuf> {
    if !path.is_file() {
        return None;
    }
    if let Some(earlier) = earlier_backup(path) {
        return Some(earlier);
    }
    let backup = corrupted_path(path);
    let Err(copy_error) = fs::copy(path, &backup) else {
        return Some(backup);
    };
    match rename(path, &backup) {
        Ok(()) => Some(backup),
        Err(rename_error) => {
            warn!(
                "Failed to keep the unreadable {} as {}: {copy_error}, {rename_error}",
                path.display(),
                backup.display()
            );
            None
        }
    }
}

/// The `_corrupted_` copy that already holds the bytes of a file.
fn earlier_backup(path: &Path) -> Option<PathBuf> {
    let prefix = format!("{}_corrupted_", path.file_stem()?.to_string_lossy());
    let length = path.metadata().ok()?.len();
    let bytes = fs::read(path).ok()?;
    fs::read_dir(path.parent()?)
        .ok()?
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .filter(|entry| {
            entry
                .metadata()
                .is_ok_and(|metadata| metadata.len() == length)
        })
        .map(|entry| entry.path())
        .find(|earlier| fs::read(earlier).is_ok_and(|earlier| earlier == bytes))
}

/// Logs a file that failed to read and keeps it with [`backup_corrupted`].
pub fn keep_unreadable(path: &Path, cause: &impl Display) {
    let kept = backup_corrupted(path);
    error!(
        "Failed to read {}: {cause}. {}",
        path.display(),
        kept.map_or_else(
            || "No copy of it was kept.".to_string(),
            |kept| format!("It is kept as {}.", kept.display())
        )
    );
}

/// Reads an NBT file, gzip or plain (vanilla `SavedDataStorage.readTagFromDisk`).
fn read_compound(mut file: File) -> Result<NbtCompound, ReadError> {
    let mut header = Vec::new();
    Read::by_ref(&mut file).take(2).read_to_end(&mut header)?;
    file.rewind()?;
    if header == GZIP_MAGIC {
        return Ok(read_gzip_compound_tag(file)?);
    }
    let mut bytes = Vec::new();
    file.take(MAX_PLAIN_NBT_BYTES).read_to_end(&mut bytes)?;
    Ok(Nbt::read(&mut NbtReadHelperJava::new(Cursor::new(bytes)))?.root_tag)
}

/// Reads an NBT file. A missing file gives `Ok(None)`.
fn read_existing(path: &Path) -> Result<Option<NbtCompound>, ReadError> {
    match File::open(path) {
        Ok(file) => Ok(Some(read_compound(file)?)),
        Err(open_error) if open_error.kind() == ErrorKind::NotFound => Ok(None),
        Err(open_error) => Err(open_error.into()),
    }
}

/// Reads an NBT file, falling back to its `_old` copy (vanilla `PlayerDataStorage.load`).
///
/// - `Ok(Some(..))`: the file, or its `_old` copy when the file is missing or unreadable.
/// - `Ok(None)`: neither file exists.
/// - `Err(..)`: a file exists, but no copy can be read. The caller uses its defaults.
///
/// A file that fails to read is logged once with its path and error. A copy of it stays under a
/// `_corrupted_` name, so a later save, which moves the file to `_old`, destroys nothing.
pub fn read_gzip_or_old(path: &Path) -> Result<Option<NbtCompound>, ReadError> {
    let mut failure = None;
    match read_existing(path) {
        Ok(Some(compound)) => return Ok(Some(compound)),
        Ok(None) => {}
        Err(read_error) => {
            keep_unreadable(path, &read_error);
            failure = Some(read_error);
        }
    }

    let old = old_path(path);
    match read_existing(&old) {
        Ok(Some(compound)) => {
            if failure.is_some() {
                warn!("Using {} instead of {}", old.display(), path.display());
            }
            Ok(Some(compound))
        }
        Ok(None) => failure.map_or(Ok(None), Err),
        Err(read_error) => {
            keep_unreadable(&old, &read_error);
            Err(failure.unwrap_or(read_error))
        }
    }
}

/// Whether a file or its `_old` copy exists. An error of the check counts as an existing file.
pub fn try_exists_with_old(path: &Path) -> io::Result<bool> {
    Ok(path.try_exists()? || old_path(path).try_exists()?)
}

/// Writes a file so that a crash leaves a readable file (vanilla `Util.safeReplaceFile`).
///
/// The bytes go to a temporary file in the same directory. The current file becomes `_old`, then
/// the temporary file becomes the file. A crash between the two renames leaves `_old` only, which
/// [`read_gzip_or_old`] reads. A failed second rename puts `_old` back.
pub fn write_replacing(path: &Path, bytes: &[u8]) -> io::Result<()> {
    write_temporary(path, bytes, |temporary| replace_file(path, temporary))
}

/// Writes a file in one step and keeps no `_old` copy, for the files that an administrator edits or
/// deletes: a deleted list must not come back from its `_old` copy.
///
/// A file that cannot be replaced, such as one that a container mounts by itself, is written in
/// place.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    // A rename onto a symbolic link would replace the link.
    let target = fs::canonicalize(path).unwrap_or_else(|_| path.to_path_buf());
    let written = write_temporary(&target, bytes, |temporary| {
        if let Ok(current) = fs::metadata(&target) {
            fs::set_permissions(temporary, current.permissions())?;
        }
        rename(temporary, &target)
    });
    match written {
        Err(denied)
            if matches!(
                denied.kind(),
                ErrorKind::ResourceBusy
                    | ErrorKind::PermissionDenied
                    | ErrorKind::ReadOnlyFilesystem
            ) =>
        {
            fs::write(&target, bytes)
        }
        written => written,
    }
}

/// Writes a temporary file next to `path` and passes it to `put_in_place`.
fn write_temporary(
    path: &Path,
    bytes: &[u8],
    put_in_place: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    let temporary = path.with_file_name(format!(
        "{name}.{}.{}.tmp",
        std::process::id(),
        SAVES.fetch_add(1, Ordering::Relaxed)
    ));
    let written = (|| {
        let mut file = File::create(&temporary)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        put_in_place(&temporary)
    })();
    if written.is_err() {
        let _ = fs::remove_file(&temporary);
    }
    written
}

fn replace_file(target: &Path, new: &Path) -> io::Result<()> {
    let _replacing = REPLACING.lock().unwrap_or_else(PoisonError::into_inner);
    let old = old_path(target);
    let had_target = match rename(target, &old) {
        Ok(()) => true,
        Err(rename_error) if rename_error.kind() == ErrorKind::NotFound => false,
        Err(rename_error) => return Err(rename_error),
    };
    if let Err(rename_error) = rename(new, target) {
        if had_target && let Err(restore_error) = rename(&old, target) {
            error!(
                "Failed to restore {} from {}: {restore_error}",
                target.display(),
                old.display()
            );
        }
        return Err(rename_error);
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_nbt::nbt_compress::write_gzip_compound_tag_to_bytes;

    fn scratch() -> tempfile::TempDir {
        let base = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../target/scratch/263");
        fs::create_dir_all(&base).expect("scratch directory");
        tempfile::tempdir_in(base).expect("temporary directory")
    }

    fn bytes_of(key: &str, value: i32) -> Vec<u8> {
        let mut compound = NbtCompound::new();
        compound.put_int(key, value);
        write_gzip_compound_tag_to_bytes(compound).expect("serialize")
    }

    fn value_of(path: &Path, key: &str) -> Option<i32> {
        read_gzip_or_old(path)
            .expect("readable")
            .and_then(|compound| compound.get_int(key))
    }

    fn corrupted_copies(dir: &Path, prefix: &str) -> Vec<PathBuf> {
        fs::read_dir(dir)
            .expect("read the directory")
            .map(|entry| entry.expect("entry").path())
            .filter(|path| {
                path.file_name()
                    .is_some_and(|name| name.to_string_lossy().starts_with(prefix))
            })
            .collect()
    }

    /// `FileNameDateFormatter.FORMATTER` is `yyyy-MM-dd_HH-mm-ss`.
    #[test]
    fn the_timestamp_has_the_vanilla_format() {
        assert_eq!(format_file_name_timestamp(0), "1970-01-01_00-00-00");
        assert_eq!(
            format_file_name_timestamp(1_700_000_000),
            "2023-11-14_22-13-20"
        );
        // A leap day.
        assert_eq!(
            format_file_name_timestamp(1_709_164_800),
            "2024-02-29_00-00-00"
        );
    }

    #[test]
    fn the_names_follow_vanilla() {
        let path = Path::new("playerdata/abc.dat");
        assert_eq!(old_path(path), Path::new("playerdata/abc.dat_old"));
        let corrupted = corrupted_path(path);
        let name = corrupted.file_name().expect("name").to_string_lossy();
        assert!(name.starts_with("abc_corrupted_") && name.ends_with(".dat"));
    }

    #[test]
    fn a_save_keeps_the_previous_file_as_old() {
        let dir = scratch();
        let path = dir.path().join("a.dat");
        write_replacing(&path, &bytes_of("v", 1)).expect("first save");
        assert!(
            !old_path(&path).exists(),
            "a first save has nothing to keep"
        );
        write_replacing(&path, &bytes_of("v", 2)).expect("second save");
        write_replacing(&path, &bytes_of("v", 3)).expect("third save");

        assert_eq!(value_of(&path, "v"), Some(3));
        assert_eq!(value_of(&old_path(&path), "v"), Some(2));
        let mut names: Vec<_> = fs::read_dir(dir.path())
            .expect("read the directory")
            .map(|entry| entry.expect("entry").file_name())
            .collect();
        names.sort();
        assert_eq!(names, ["a.dat", "a.dat_old"], "no temporary file stays");
    }

    /// A crash after the first rename of a save leaves `_old` only: that is a readable file.
    #[test]
    fn a_crash_between_the_two_renames_leaves_a_readable_file() {
        let dir = scratch();
        let path = dir.path().join("a.dat");
        write_replacing(&path, &bytes_of("v", 1)).expect("save");
        fs::rename(&path, old_path(&path)).expect("the first rename of a save");

        assert_eq!(value_of(&path, "v"), Some(1));
    }

    #[test]
    fn a_missing_file_is_not_an_error() {
        let dir = scratch();
        let path = dir.path().join("a.dat");
        assert!(matches!(read_gzip_or_old(&path), Ok(None)));
        assert!(corrupted_copies(dir.path(), "a_corrupted_").is_empty());
    }

    #[test]
    fn a_plain_nbt_file_is_readable() {
        let dir = scratch();
        let path = dir.path().join("a.dat");
        let mut compound = NbtCompound::new();
        compound.put_int("v", 1);
        fs::write(&path, Nbt::new(String::new(), compound).write()).expect("write");

        assert_eq!(value_of(&path, "v"), Some(1));
    }

    #[test]
    fn an_unreadable_file_is_kept_and_the_old_copy_is_read() {
        let dir = scratch();
        let path = dir.path().join("a.dat");
        write_replacing(&path, &bytes_of("v", 1)).expect("first save");
        write_replacing(&path, &bytes_of("v", 2)).expect("second save");
        let good = fs::read(&path).expect("good file");
        let truncated = &good[..good.len() / 2];
        fs::write(&path, truncated).expect("truncate");

        assert_eq!(value_of(&path, "v"), Some(1));
        let kept = corrupted_copies(dir.path(), "a_corrupted_");
        assert_eq!(kept.len(), 1);
        assert_eq!(fs::read(&kept[0]).expect("kept copy"), truncated);

        // The next save moves the unreadable file to `_old`. The kept copy does not change.
        write_replacing(&path, &bytes_of("v", 3)).expect("save after the failed read");
        assert_eq!(value_of(&path, "v"), Some(3));
        assert_eq!(fs::read(&kept[0]).expect("kept copy"), truncated);
    }

    #[test]
    fn an_unreadable_file_without_an_old_copy_is_an_error_and_stays() {
        let dir = scratch();
        let path = dir.path().join("a.dat");
        fs::write(&path, b"not nbt").expect("write");

        assert!(read_gzip_or_old(&path).is_err());
        assert_eq!(fs::read(&path).expect("file"), b"not nbt");
        let kept = corrupted_copies(dir.path(), "a_corrupted_");
        assert_eq!(kept.len(), 1);
        assert_eq!(fs::read(&kept[0]).expect("kept copy"), b"not nbt");
    }

    /// An advancements file that fails to read is not replaced, so every join reads it again.
    #[test]
    fn a_second_failed_read_of_the_same_bytes_makes_no_second_copy() {
        let dir = scratch();
        let path = dir.path().join("a.json");
        fs::write(&path, b"broken").expect("write");
        let earlier = dir.path().join("a_corrupted_2026-01-01_00-00-00.json");
        fs::copy(&path, &earlier).expect("an earlier copy");

        assert_eq!(backup_corrupted(&path), Some(earlier));
        assert_eq!(corrupted_copies(dir.path(), "a_corrupted_").len(), 1);

        fs::write(&path, b"broke!").expect("write");
        assert!(backup_corrupted(&path).is_some());
        assert_eq!(corrupted_copies(dir.path(), "a_corrupted_").len(), 2);
    }

    #[cfg(unix)]
    #[test]
    fn a_file_that_cannot_be_copied_is_moved() {
        use std::os::unix::fs::PermissionsExt;

        let dir = scratch();
        let path = dir.path().join("a.json");
        fs::write(&path, b"[1]").expect("write");
        fs::set_permissions(&path, fs::Permissions::from_mode(0o000)).expect("permissions");
        if fs::read(&path).is_ok() {
            return; // Root reads every file.
        }

        let kept = backup_corrupted(&path).expect("kept file");
        write_atomic(&path, b"[]").expect("save of the default data");
        fs::set_permissions(&kept, fs::Permissions::from_mode(0o600)).expect("permissions");
        assert_eq!(fs::read(&kept).expect("kept file"), b"[1]");
    }

    #[cfg(unix)]
    #[test]
    fn an_atomic_write_keeps_a_symbolic_link_and_no_old_copy() {
        let dir = scratch();
        let (target, link) = (dir.path().join("target.json"), dir.path().join("ops.json"));
        fs::write(&target, b"[1]").expect("write");
        std::os::unix::fs::symlink(&target, &link).expect("link");

        write_atomic(&link, b"[2]").expect("save");

        assert!(link.is_symlink());
        assert_eq!(fs::read(&target).expect("target"), b"[2]");
        assert_eq!(fs::read_dir(dir.path()).expect("directory").count(), 2);
    }

    #[test]
    fn a_failed_save_keeps_the_file() {
        let dir = scratch();
        let path = dir.path().join("a.dat");
        write_replacing(&path, &bytes_of("v", 1)).expect("save");
        // The directory of the temporary file does not exist.
        let missing = dir.path().join("missing").join("a.dat");
        assert!(write_replacing(&missing, &bytes_of("v", 2)).is_err());
        assert_eq!(value_of(&path, "v"), Some(1));
    }
}
