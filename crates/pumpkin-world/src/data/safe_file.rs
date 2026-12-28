//! Crash-safe saves of single files and reads that never lose the original.
//!
//! A save writes a temporary file, keeps the current file as `<name>_old` and then renames the
//! temporary file into place, as vanilla `Util.safeReplaceFile` does. A read that fails keeps a copy
//! of the unreadable file under `<name>_corrupted_<timestamp>` and tries `<name>_old`, as vanilla
//! `PlayerDataStorage.load` and `backup` do. A caller that falls back to default data after a failed
//! read therefore never destroys the only copy of the data that failed to read.
//! An IO error is not corruption: it makes no copy, and it stops the saves of the file until a read
//! works.
//! [`write_atomic`] saves the files that an administrator edits, without an `_old` copy.

use std::{
    collections::{BTreeMap, BTreeSet},
    fmt::Display,
    fs::{self, File, OpenOptions},
    io::{self, Cursor, ErrorKind, Seek, SeekFrom, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex, MutexGuard, PoisonError,
        atomic::{AtomicU64, Ordering},
    },
    thread,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

use pumpkin_nbt::{
    Nbt, compound::NbtCompound, deserializer::NbtReadHelperJava,
    nbt_compress::read_gzip_compound_tag,
};
use tracing::{error, warn};

const GZIP_MAGIC: [u8; 2] = [0x1f, 0x8b];
const MAX_PLAIN_NBT_BYTES: usize = 64 * 1024 * 1024;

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

/// The unreadable files that have no other copy. A save must not replace them.
static ONLY_COPIES: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// The files that failed to read with an IO error. Their content can be whole, so a save must not
/// replace them before a read works.
static UNREAD: Mutex<BTreeSet<PathBuf>> = Mutex::new(BTreeSet::new());

/// The writes of [`write_atomic`] that wait until another program closes the file.
static DEFERRED: Mutex<BTreeMap<PathBuf, Vec<u8>>> = Mutex::new(BTreeMap::new());

/// The attempts of vanilla `Util.runWithRetries`.
const ATTEMPTS: u64 = 10;

/// The Windows error for a file that another program has open.
const ERROR_SHARING_VIOLATION: i32 = 32;

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Whether a rename can work a moment later: on Windows a virus scanner or a backup that has the
/// file open denies it. On other systems an open file denies nothing.
fn is_transient(error: &io::Error) -> bool {
    cfg!(windows)
        && (error.kind() == ErrorKind::PermissionDenied
            || error.raw_os_error() == Some(ERROR_SHARING_VIOLATION))
}

/// Renames a file, with the retries of vanilla `Util.runWithRetries`.
fn rename(from: &Path, to: &Path) -> io::Result<()> {
    let mut attempt = 1;
    loop {
        match fs::rename(from, to) {
            Err(denied) if is_transient(&denied) && attempt < ATTEMPTS => {
                thread::sleep(Duration::from_millis(attempt * 5));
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

/// The stem and the extension of a file: `<name>.dat` gives `<name>` and `.dat`.
pub(super) fn name_parts(path: &Path) -> (String, String) {
    let stem = path.file_stem().unwrap_or_default().to_string_lossy();
    let extension = path
        .extension()
        .map(|extension| format!(".{}", extension.to_string_lossy()))
        .unwrap_or_default();
    (stem.into_owned(), extension)
}

/// The names for a kept unreadable file: `<stem>_corrupted_<timestamp><extension>`, then the same
/// with a counter for the files that break in the same second.
fn corrupted_paths(path: &Path, stem: &str, extension: &str) -> impl Iterator<Item = PathBuf> {
    let timestamp = file_name_timestamp();
    (0u32..).map(move |count| {
        let counter = if count == 0 {
            String::new()
        } else {
            format!("_{count}")
        };
        path.with_file_name(format!("{stem}_corrupted_{timestamp}{counter}{extension}"))
    })
}

/// The current time in UTC as `YYYY-MM-DD_HH-MM-SS`, the format of vanilla `FileNameDateFormatter`.
fn file_name_timestamp() -> String {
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
    let (stem, extension) = name_parts(path);
    if let Some(earlier) = earlier_backup(path, &stem) {
        return Some(earlier);
    }
    let copy_error = match copy_corrupted(path, &stem, &extension) {
        Ok(kept) => return Some(kept),
        Err(copy_error) => copy_error,
    };
    match move_corrupted(path, &stem, &extension) {
        Ok(kept) => Some(kept),
        Err(rename_error) => {
            warn!(
                "Failed to keep the unreadable {}: {copy_error}, {rename_error}",
                path.display()
            );
            None
        }
    }
}

/// Copies an unreadable file as [`backup_corrupted`] does, but never moves it, for a file that
/// still holds readable data. Returns the copy, and whether it is new.
pub(crate) fn copy_unreadable(path: &Path) -> io::Result<(PathBuf, bool)> {
    let (stem, extension) = name_parts(path);
    if let Some(earlier) = earlier_backup(path, &stem) {
        return Ok((earlier, false));
    }
    copy_corrupted(path, &stem, &extension).map(|kept| (kept, true))
}

/// Moves a file that nothing reads any more to its `_corrupted_` name.
pub(crate) fn move_unreadable(path: &Path) -> io::Result<PathBuf> {
    let (stem, extension) = name_parts(path);
    move_corrupted(path, &stem, &extension)
}

/// The `<stem>_corrupted_` copy that already holds the bytes of a file.
fn earlier_backup(path: &Path, stem: &str) -> Option<PathBuf> {
    let prefix = format!("{stem}_corrupted_");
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

/// Copies an unreadable file to a new name. The copy is on the disk when this returns, and gets
/// its name only then: a kill leaves a `.tmp` file, not a copy that looks whole.
fn copy_corrupted(path: &Path, stem: &str, extension: &str) -> io::Result<PathBuf> {
    let mut source = File::open(path)?;
    let (kept, temporary, mut copy) = corrupted_paths(path, stem, extension)
        .filter(|kept| fs::symlink_metadata(kept).is_err())
        .find_map(|kept| {
            let mut temporary = kept.clone().into_os_string();
            temporary.push(".tmp");
            let temporary = PathBuf::from(temporary);
            match File::create_new(&temporary) {
                Err(taken) if taken.kind() == ErrorKind::AlreadyExists => None,
                created => Some(created.map(|copy| (kept, temporary, copy))),
            }
        })
        .unwrap_or_else(|| Err(ErrorKind::AlreadyExists.into()))?;
    let copied = (|| {
        io::copy(&mut source, &mut copy)?;
        copy.set_permissions(source.metadata()?.permissions())?;
        copy.sync_all()?;
        // Windows does not rename an open file.
        drop(copy);
        rename(&temporary, &kept)
    })();
    if let Err(copy_error) = copied {
        let _ = fs::remove_file(&temporary);
        return Err(copy_error);
    }
    Ok(kept)
}

/// Moves an unreadable file to a new name.
fn move_corrupted(path: &Path, stem: &str, extension: &str) -> io::Result<PathBuf> {
    let kept = corrupted_paths(path, stem, extension)
        .find(|kept| fs::symlink_metadata(kept).is_err())
        .ok_or(ErrorKind::AlreadyExists)?;
    rename(path, &kept)?;
    Ok(kept)
}

/// Logs a file that failed to read and keeps it with [`backup_corrupted`].
///
/// Without a kept copy the file itself is the only copy: [`write_replacing`] and [`write_atomic`]
/// then fail for it until a copy can be made or [`mark_readable`] is called.
pub fn keep_unreadable(path: &Path, cause: &impl Display) {
    let kept = backup_corrupted(path);
    error!(
        "Failed to read {}: {cause}. {}",
        path.display(),
        kept.as_ref().map_or_else(
            || "No copy of it can be made, so the server does not save this file.".to_string(),
            |kept| format!("It is kept as {}.", kept.display())
        )
    );
    if kept.is_none() {
        lock(&ONLY_COPIES).insert(path.to_path_buf());
    }
}

/// Keeps a file that the server can read and will save in a newer format, as `<name>_original`.
/// As [`keep_unreadable`], a file without a copy is not saved.
pub fn keep_original(path: &Path) {
    if let Err(cause) = copy_original(path) {
        error!(
            "Failed to copy {} before it gets a newer format: {cause}. The server does not save \
             this file.",
            path.display()
        );
        lock(&ONLY_COPIES).insert(path.to_path_buf());
    }
}

/// Copies `path` to `<name>_original`, with a number when another content has that name.
fn copy_original(path: &Path) -> io::Result<()> {
    let bytes = fs::read(path)?;
    let mut number = 0u32;
    loop {
        let mut name = path.as_os_str().to_owned();
        name.push("_original");
        if number > 0 {
            name.push(format!("_{number}"));
        }
        let kept = PathBuf::from(name);
        match fs::read(&kept) {
            Ok(earlier) if earlier == bytes => return Ok(()),
            Ok(_) => number += 1,
            Err(missing) if missing.kind() == ErrorKind::NotFound => {
                write_atomic(&kept, &bytes)?;
                warn!(
                    "The old format of {} is kept as {}",
                    path.display(),
                    kept.display()
                );
                return Ok(());
            }
            Err(cause) => return Err(cause),
        }
    }
}

/// Allows the saves of a file again, after a read that worked.
pub fn mark_readable(path: &Path) {
    lock(&ONLY_COPIES).remove(path);
    lock(&UNREAD).remove(path);
}

/// Stops the saves of `path` because `unreadable`, the file or its `_old` copy, gave an IO error.
fn stop_saves(path: &Path, unreadable: &Path, cause: io::Error) -> ReadError {
    if lock(&UNREAD).insert(path.to_path_buf()) {
        error!(
            "Failed to read {}: {cause}. The server does not save {} until it reads again.",
            unreadable.display(),
            path.display()
        );
    }
    ReadError::Io(cause)
}

/// Fails for a folder, for a file that no read could open, and for an unreadable file that is the only
/// copy of its data.
fn check_replaceable(path: &Path) -> io::Result<()> {
    if path.is_dir() {
        return Err(io::Error::new(
            ErrorKind::IsADirectory,
            "a folder is in the place of the file",
        ));
    }
    if lock(&UNREAD).contains(path) {
        return Err(io::Error::other("the file could not be read"));
    }
    if !lock(&ONLY_COPIES).contains(path) {
        return Ok(());
    }
    if path.try_exists()? && backup_corrupted(path).is_none() {
        return Err(io::Error::other(
            "the file is unreadable and no copy of it can be made",
        ));
    }
    mark_readable(path);
    Ok(())
}

/// Reads NBT, gzip or plain (vanilla `SavedDataStorage.readTagFromDisk`).
fn read_compound(bytes: &[u8]) -> Result<NbtCompound, ReadError> {
    if bytes.starts_with(&GZIP_MAGIC) {
        return Ok(read_gzip_compound_tag(Cursor::new(bytes))?);
    }
    let plain = &bytes[..bytes.len().min(MAX_PLAIN_NBT_BYTES)];
    Ok(Nbt::read(&mut NbtReadHelperJava::from_file(Cursor::new(plain)))?.root_tag)
}

/// Reads an NBT file. A missing file gives `Ok(None)`.
///
/// The file is read whole before it is decoded, so [`ReadError::Io`] never means a broken file.
fn read_existing(path: &Path) -> Result<Option<NbtCompound>, ReadError> {
    match fs::read(path) {
        Ok(bytes) => Ok(Some(read_compound(&bytes)?)),
        Err(read_error) if read_error.kind() == ErrorKind::NotFound => Ok(None),
        Err(read_error) => Err(read_error.into()),
    }
}

/// Reads an NBT file, falling back to its `_old` copy (vanilla `PlayerDataStorage.load`).
///
/// - `Ok(Some(..))`: the file, or its `_old` copy when the file is missing or broken.
/// - `Ok(None)`: neither file exists.
/// - `Err(ReadError::Nbt(..))`: a file exists, but no copy can be decoded. The caller uses its
///   defaults.
/// - `Err(ReadError::Io(..))`: a file cannot be read now. Its content is unknown, and the file is
///   not saved until a read works.
///
/// A broken file is logged with its path and error. A copy of it stays under a `_corrupted_` name,
/// so a later save, which moves the file to `_old`, destroys nothing.
pub fn read_gzip_or_old(path: &Path) -> Result<Option<NbtCompound>, ReadError> {
    Ok(read_gzip_or_old_from(path)?.map(|(compound, _)| compound))
}

/// [`read_gzip_or_old`], with the file that was read: `path` or its `_old` copy.
pub fn read_gzip_or_old_from(path: &Path) -> Result<Option<(NbtCompound, PathBuf)>, ReadError> {
    let mut failure = None;
    match read_existing(path) {
        Ok(Some(compound)) => {
            mark_readable(path);
            return Ok(Some((compound, path.to_path_buf())));
        }
        Ok(None) => {}
        Err(ReadError::Io(cause)) => return Err(stop_saves(path, path, cause)),
        Err(read_error) => {
            lock(&UNREAD).remove(path);
            keep_unreadable(path, &read_error);
            failure = Some(read_error);
        }
    }

    let old = old_path(path);
    match read_existing(&old) {
        Ok(found) => {
            if failure.is_none() {
                mark_readable(path);
            } else if found.is_some() {
                warn!("Using {} instead of {}", old.display(), path.display());
            }
            match (found, failure) {
                (None, Some(failure)) => Err(failure),
                (found, _) => Ok(found.map(|compound| (compound, old))),
            }
        }
        Err(ReadError::Io(cause)) => Err(stop_saves(path, &old, cause)),
        Err(read_error) => {
            keep_unreadable(&old, &read_error);
            Err(failure.unwrap_or(read_error))
        }
    }
}

/// As [`read_gzip_or_old`], for a caller that uses no defaults and so saves nothing after an error.
///
/// An error changes no file. [`ReadError::Io`] can pass, so it gives no fallback to the older
/// `_old` copy. An unreadable file is copied and logged only when its `_old` copy is used.
pub fn read_gzip_or_old_strict(path: &Path) -> Result<Option<NbtCompound>, ReadError> {
    let failure = match read_existing(path) {
        Ok(Some(compound)) => {
            mark_readable(path);
            return Ok(Some(compound));
        }
        Ok(None) => None,
        Err(error @ ReadError::Io(_)) => return Err(error),
        Err(error) => Some(error),
    };
    let old = old_path(path);
    match (read_existing(&old), failure) {
        (Ok(Some(compound)), Some(failure)) => {
            keep_unreadable(path, &failure);
            warn!("Using {} instead of {}", old.display(), path.display());
            Ok(Some(compound))
        }
        (Err(error @ ReadError::Io(_)), _) | (_, Some(error)) | (Err(error), None) => Err(error),
        (Ok(compound), None) => Ok(compound),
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
    check_replaceable(path)?;
    // The save moves the file over its `_old` copy.
    check_replaceable(&old_path(path))?;
    write_temporary(path, bytes, |temporary| replace_file(path, temporary))
}

/// Restores an unreadable or missing file from its `_old` copy, which stays.
///
/// The unreadable file is kept as `<name>_corrupted_<timestamp>` (vanilla
/// `LevelStorageAccess.restoreLevelDataFromOld`). A failure leaves both files as they are.
pub(crate) fn restore_from_old(path: &Path, old: &Path) -> io::Result<()> {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    write_temporary(path, &fs::read(old)?, |temporary| {
        if path.try_exists()? && earlier_backup(path, &name).is_none() {
            let kept = move_corrupted(path, &name, "")?;
            warn!(
                "The unreadable {} is kept as {}",
                path.display(),
                kept.display()
            );
        }
        rename(temporary, path)
    })
}

/// Writes a file in one step and keeps no `_old` copy, for the files that an administrator edits or
/// deletes: a deleted list must not come back from its `_old` copy.
///
/// A file that cannot be replaced, such as one that a container mounts by itself, is written in
/// place. A file that another program has open is written a moment later from another thread, so
/// that the caller holds no lock during the retries.
pub fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    check_replaceable(path)?;
    let target = link_target(path);
    if let Some(waiting) = lock(&DEFERRED).get_mut(&target) {
        *waiting = bytes.to_vec();
        return Ok(());
    }
    write_or_defer(&target, bytes, try_write)
}

/// The file that a chain of symbolic links names, also when that file does not exist.
fn link_target(path: &Path) -> PathBuf {
    if let Ok(target) = fs::canonicalize(path) {
        return target;
    }
    // Linux follows at most 40 links.
    let mut target = path.to_path_buf();
    for _ in 0..40 {
        let Ok(next) = fs::read_link(&target) else {
            break;
        };
        target = target.parent().unwrap_or(Path::new("")).join(next);
    }
    target
}

/// Writes a file once, on the last attempt in place. `Ok(false)`: another program has it open.
type TryWrite = fn(&Path, &[u8], last: bool) -> io::Result<bool>;

fn try_write(target: &Path, bytes: &[u8], last: bool) -> io::Result<bool> {
    let replaced = write_temporary(target, bytes, |temporary| {
        keep_rights(target, temporary)?;
        fs::rename(temporary, target)
    });
    match replaced {
        Ok(()) => Ok(true),
        Err(denied) if is_transient(&denied) && !last => Ok(false),
        Err(denied)
            if is_transient(&denied)
                || matches!(
                    denied.kind(),
                    ErrorKind::ResourceBusy
                        | ErrorKind::PermissionDenied
                        | ErrorKind::ReadOnlyFilesystem
                ) =>
        {
            write_in_place(target, bytes).map(|()| true)
        }
        Err(write_error) => Err(write_error),
    }
}

/// Gives a new file the owner and the permissions of the one that it replaces.
fn keep_rights(target: &Path, temporary: &Path) -> io::Result<()> {
    let Ok(current) = fs::metadata(target) else {
        return Ok(());
    };
    #[cfg(unix)]
    copy_owner(&current, temporary);
    fs::set_permissions(temporary, current.permissions())
}

/// Gives a file the owner and the group of another one, as far as the user may do that.
#[cfg(unix)]
fn copy_owner(from: &fs::Metadata, to: &Path) {
    use std::os::unix::fs::{MetadataExt, chown};

    if chown(to, Some(from.uid()), Some(from.gid())).is_err() {
        let _ = chown(to, None, Some(from.gid()));
    }
}

/// Overwrites an existing file. A full disk leaves the old content: the part that needs new space
/// is written first, behind the old bytes.
fn write_in_place(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let old = fs::read(path)?;
    let mut file = OpenOptions::new().write(true).open(path)?;
    let (head, tail) = bytes.split_at(old.len().min(bytes.len()));
    let written = (|| {
        file.seek(SeekFrom::End(0))?;
        file.write_all(tail)?;
        file.sync_all()?;
        overwrite(&mut file, head, bytes.len())
    })();
    if written.is_err()
        && let Err(restore_error) = overwrite(&mut file, &old, old.len())
    {
        error!("Failed to restore {}: {restore_error}", path.display());
    }
    written
}

/// Writes `head` at the start of a file and cuts the file to `length` bytes.
fn overwrite(file: &mut File, head: &[u8], length: usize) -> io::Result<()> {
    file.seek(SeekFrom::Start(0))?;
    file.write_all(head)?;
    file.set_len(length as u64)?;
    file.sync_all()
}

fn write_or_defer(target: &Path, bytes: &[u8], try_write: TryWrite) -> io::Result<()> {
    if try_write(target, bytes, false)? {
        return Ok(());
    }
    lock(&DEFERRED).insert(target.to_path_buf(), bytes.to_vec());
    let deferred = target.to_path_buf();
    let spawned = thread::Builder::new()
        .name("deferred save".to_string())
        .spawn(move || write_deferred(&deferred, try_write));
    if let Err(spawn_error) = spawned {
        lock(&DEFERRED).remove(target);
        return Err(spawn_error);
    }
    Ok(())
}

/// Retries a deferred write until the newest bytes for the file are written.
fn write_deferred(target: &Path, try_write: TryWrite) {
    let mut attempt = 1;
    loop {
        thread::sleep(Duration::from_millis(attempt * 5));
        attempt = ATTEMPTS.min(attempt + 1);
        let Some(bytes) = lock(&DEFERRED).get(target).cloned() else {
            return;
        };
        let written = try_write(target, &bytes, attempt == ATTEMPTS);
        let mut deferred = lock(&DEFERRED);
        match written {
            Ok(true) if deferred.get(target) == Some(&bytes) => {
                deferred.remove(target);
                return;
            }
            Ok(_) => {}
            Err(write_error) => {
                deferred.remove(target);
                error!("Failed to write {}: {write_error}", target.display());
                return;
            }
        }
    }
}

/// Writes a temporary file next to `path` and passes it to `put_in_place`.
fn write_temporary(
    path: &Path,
    bytes: &[u8],
    put_in_place: impl FnOnce(&Path) -> io::Result<()>,
) -> io::Result<()> {
    put_in_place(&TemporaryFile::new(path, bytes)?.0)
}

/// A file with new bytes beside the one that it replaces. It goes away unless it was renamed.
struct TemporaryFile(PathBuf);

impl TemporaryFile {
    fn new(path: &Path, bytes: &[u8]) -> io::Result<Self> {
        let name = path.file_name().unwrap_or_default().to_string_lossy();
        let temporary = Self(path.with_file_name(format!(
            "{name}.{}.{}.tmp",
            std::process::id(),
            SAVES.fetch_add(1, Ordering::Relaxed)
        )));
        let mut file = File::create(&temporary.0)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        Ok(temporary)
    }
}

impl Drop for TemporaryFile {
    fn drop(&mut self) {
        let _ = fs::remove_file(&self.0);
    }
}

/// What happens to the file that a new one replaces.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum Replace {
    /// It stays as `_old`, as in [`write_replacing`].
    KeepOld,
    /// It goes away in one step, as in [`write_atomic`].
    InOneStep,
}

/// The first half of a write. The file keeps its content until [`Self::put_in_place`].
pub(super) struct Prepared {
    target: PathBuf,
    temporary: TemporaryFile,
    replace: Replace,
}

impl Prepared {
    pub(super) fn new(path: &Path, bytes: &[u8], replace: Replace) -> io::Result<Self> {
        check_replaceable(path)?;
        let target = match replace {
            Replace::KeepOld => {
                check_replaceable(&old_path(path))?;
                path.to_path_buf()
            }
            Replace::InOneStep => link_target(path),
        };
        if let Some(folder) = target.parent() {
            fs::create_dir_all(folder)?;
        }
        Ok(Self {
            temporary: TemporaryFile::new(&target, bytes)?,
            target,
            replace,
        })
    }

    /// The name that the file gets.
    pub(super) fn target(&self) -> &Path {
        &self.target
    }

    pub(super) fn put_in_place(self) -> io::Result<()> {
        match self.replace {
            Replace::KeepOld => replace_file(&self.target, &self.temporary.0),
            Replace::InOneStep => {
                keep_rights(&self.target, &self.temporary.0)?;
                rename(&self.temporary.0, &self.target)
            }
        }
    }
}

fn replace_file(target: &Path, new: &Path) -> io::Result<()> {
    let _replacing = lock(&REPLACING);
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

    /// The source is a pipe, so the copy stops where a kill can meet it.
    #[cfg(unix)]
    #[test]
    fn an_unfinished_copy_does_not_have_the_name_of_a_copy() {
        let dir = scratch();
        let source = dir.path().join("r.0.0.mca");
        let made = std::process::Command::new("mkfifo").arg(&source).status();
        assert!(made.expect("mkfifo runs").success());
        let copying = {
            let source = source.clone();
            thread::spawn(move || copy_corrupted(&source, "r.0.0", ".mca"))
        };
        let mut writer = File::options().write(true).open(&source).expect("reader");
        io::Write::write_all(&mut writer, b"half").expect("write");
        let copies = || corrupted_copies(dir.path(), "r.0.0_corrupted_");
        while copies().is_empty() {
            thread::yield_now();
        }
        let unfinished = copies();
        assert_eq!(unfinished.len(), 1);
        assert!(unfinished[0].extension().is_some_and(|end| end == "tmp"));
        drop(writer);
        let kept = copying.join().expect("no panic").expect("copied");
        assert_eq!(copies(), std::slice::from_ref(&kept));
        assert_eq!(fs::read(&kept).expect("copy"), b"half");
        assert!(kept.extension().is_some_and(|end| end == "mca"));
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
        let (stem, extension) = name_parts(path);
        let corrupted = corrupted_paths(path, &stem, &extension)
            .next()
            .expect("path");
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
        fs::write(
            &path,
            Nbt::new(String::new(), compound).try_write().unwrap(),
        )
        .expect("write");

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
    fn an_in_place_write_leaves_only_the_new_bytes() {
        let dir = scratch();
        let path = dir.path().join("a.json");
        fs::write(&path, b"[1,2]").expect("write");
        for bytes in [&b"[1,2,3,4]"[..], b"[]", b"[5]"] {
            write_in_place(&path, bytes).expect("save");
            assert_eq!(fs::read(&path).expect("file"), bytes);
        }
    }

    /// The caller of a save holds the lock of a list, so it must not wait for the other program.
    #[test]
    fn a_file_in_use_is_written_later_with_the_newest_bytes() {
        static ATTEMPT: AtomicU64 = AtomicU64::new(0);
        fn in_use_twice(target: &Path, bytes: &[u8], _: bool) -> io::Result<bool> {
            if ATTEMPT.fetch_add(1, Ordering::SeqCst) < 2 {
                return Ok(false);
            }
            fs::write(target, bytes).map(|()| true)
        }

        let dir = scratch();
        let path = fs::canonicalize(dir.path()).expect("folder").join("a.json");
        fs::write(&path, b"[]").expect("write");
        write_or_defer(&path, b"[1]", in_use_twice).expect("deferred save");
        assert_eq!(fs::read(&path).expect("file"), b"[]");
        write_atomic(&path, b"[2]").expect("save while the first one waits");

        let start = std::time::Instant::now();
        while lock(&DEFERRED).contains_key(&path) {
            assert!(start.elapsed() < Duration::from_secs(10), "never written");
            thread::sleep(Duration::from_millis(1));
        }
        assert_eq!(fs::read(&path).expect("file"), b"[2]");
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
