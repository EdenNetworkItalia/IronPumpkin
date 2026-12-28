//! The second place of a file that the server cannot replace: `unwritten/<name>_replaces_<state>`
//! beside it, with the bytes that the file should have.
//!
//! When the file of one player keeps an old state while the chunks get a new one, a stack that moved
//! since is in both or in none. The name has the hash of the content that the second file replaces,
//! so it is never read instead of a file that is newer.

use std::{
    collections::BTreeMap,
    fs,
    io::{self, ErrorKind},
    path::{Path, PathBuf},
    sync::{Mutex, MutexGuard, PoisonError},
    time::SystemTime,
};

use tracing::warn;
use xxhash_rust::xxh64::xxh64;

use super::safe_file::{Prepared, Replace, name_parts, old_path};

const FOLDER: &str = "unwritten";

/// The hash of a content. `None`: no file.
type Content = Option<u64>;

/// The content that this process read or wrote last, for a file that does not read now.
static KNOWN: Mutex<BTreeMap<PathBuf, Content>> = Mutex::new(BTreeMap::new());

fn known() -> MutexGuard<'static, BTreeMap<PathBuf, Content>> {
    KNOWN.lock().unwrap_or_else(PoisonError::into_inner)
}

/// A file that can be written in neither place.
#[derive(Debug, thiserror::Error)]
#[error("{}: {own}. Its second place in {FOLDER}: {second}", path.display())]
pub struct NoPlace {
    path: PathBuf,
    own: io::Error,
    second: io::Error,
}

/// A file whose bytes are on the disk under a temporary name. It changes nothing before
/// [`Self::put_in_place`], and goes away without it.
pub struct ReadyFile {
    path: PathBuf,
    bytes: Vec<u8>,
    replace: Replace,
    place: Place,
}

enum Place {
    Own(Prepared),
    /// With the reason why the file cannot be replaced.
    Second(Prepared, io::Error),
}

/// Writes the bytes under a temporary name beside the file, or in the second place when that fails
/// or `own` is an error.
pub fn prepare(
    path: &Path,
    bytes: Vec<u8>,
    replace: Replace,
    own: io::Result<()>,
) -> Result<ReadyFile, NoPlace> {
    let place = match own.and_then(|()| Prepared::new(path, &bytes, replace)) {
        Ok(file) => Place::Own(file),
        Err(own) => match prepare_second(path, &bytes, replace) {
            Ok(file) => Place::Second(file, own),
            Err(second) => return Err(no_place(path, own, second)),
        },
    };
    Ok(ReadyFile {
        path: path.to_path_buf(),
        bytes,
        replace,
        place,
    })
}

impl ReadyFile {
    /// `Some`: the content is in the second place, with the reason.
    pub fn put_in_place(self) -> Result<Option<String>, NoPlace> {
        let Self {
            path,
            bytes,
            replace,
            place,
        } = self;
        let (second, own) = match place {
            Place::Own(file) => match replace_own(&path, &bytes, replace, file) {
                Ok(()) => return Ok(None),
                Err(own) => (prepare_second(&path, &bytes, replace), own),
            },
            Place::Second(file, own) => (Ok(file), own),
        };
        match second.and_then(Prepared::put_in_place) {
            Ok(()) => Ok(Some(format!(
                "Failed to write {}: {own}. Its content is in the folder {FOLDER} beside it, and is read \
                 from there",
                path.display()
            ))),
            Err(second) => Err(no_place(&path, own, second)),
        }
    }
}

fn no_place(path: &Path, own: io::Error, second: io::Error) -> NoPlace {
    NoPlace {
        path: path.to_path_buf(),
        own,
        second,
    }
}

fn replace_own(path: &Path, bytes: &[u8], replace: Replace, file: Prepared) -> io::Result<()> {
    let new = Some(xxh64(bytes, 0));
    let second_files = second_files(path)?;
    let replaced = if second_files.is_empty() {
        None
    } else {
        known_content(path, replace).ok().map(state_name)
    };
    // A second file that names the new content would win over the file after this write.
    for (second, state) in &second_files {
        if *state == state_name(new) {
            fs::remove_file(second)?;
        }
    }
    file.put_in_place()?;
    known().insert(path.to_path_buf(), new);
    for (second, state) in second_files {
        if Some(state) == replaced {
            // It names an older content now, so a file that stays is not read.
            let _ = fs::remove_file(second);
        }
    }
    Ok(())
}

/// The hash of the file that a read takes: the file, or its `_old` copy when it is missing.
fn content(path: &Path, replace: Replace) -> io::Result<Content> {
    let read = |path: &Path| match fs::read(path) {
        Ok(bytes) => Ok(Some(xxh64(&bytes, 0))),
        Err(missing) if missing.kind() == ErrorKind::NotFound => Ok(None),
        Err(unread) => Err(unread),
    };
    match (read(path)?, replace) {
        (None, Replace::KeepOld) => read(&old_path(path)),
        (content, _) => Ok(content),
    }
}

/// As [`content`]. For a file that does not read now, the content that this process knows.
fn known_content(path: &Path, replace: Replace) -> io::Result<Content> {
    match content(path, replace) {
        Ok(content) => {
            known().insert(path.to_path_buf(), content);
            Ok(content)
        }
        Err(unread) => known().get(path).copied().ok_or(unread),
    }
}

fn state_name(content: Content) -> String {
    content.map_or_else(|| "nothing".to_owned(), |hash| format!("{hash:016x}"))
}

fn prepare_second(path: &Path, bytes: &[u8], replace: Replace) -> io::Result<Prepared> {
    let state = state_name(known_content(path, replace)?);
    let folder = path.with_file_name(FOLDER);
    fs::create_dir_all(&folder)?;
    let (stem, extension) = name_parts(path);
    let second = folder.join(format!("{stem}_replaces_{state}{extension}"));
    Prepared::new(&second, bytes, Replace::InOneStep)
}

/// The second files of a file, with the name of the state that each one replaces.
fn second_files(path: &Path) -> io::Result<Vec<(PathBuf, String)>> {
    let entries = match fs::read_dir(path.with_file_name(FOLDER)) {
        Ok(entries) => entries,
        Err(missing) if missing.kind() == ErrorKind::NotFound => return Ok(Vec::new()),
        Err(unread) => return Err(unread),
    };
    let (stem, extension) = name_parts(path);
    let prefix = format!("{stem}_replaces_");
    let mut files = Vec::new();
    for entry in entries {
        let entry = entry?;
        let name = entry.file_name();
        let state = name.to_str().and_then(|name| {
            let state = name.strip_prefix(&prefix)?.strip_suffix(&extension)?;
            Some(state.to_owned())
        });
        files.extend(state.map(|state| (entry.path(), state)));
    }
    Ok(files)
}

/// The file to read for `path`: the file, or its second file when that is newer.
///
/// # Errors
/// The second place does not read, so nobody knows whether the file is the newest.
pub fn newest(path: &Path, replace: Replace) -> io::Result<PathBuf> {
    let content = known_content(path, replace);
    let mut files = second_files(path)?;
    if matches!(content, Ok(None)) {
        // The server never deletes the file, so nothing is newer than the last second file.
        let time = |file: &Path| fs::metadata(file).and_then(|file| file.modified());
        files.sort_by_key(|(file, _)| time(file).unwrap_or(SystemTime::UNIX_EPOCH));
        let newest = files.pop().map(|(file, _)| file);
        return Ok(newest.unwrap_or_else(|| path.to_path_buf()));
    }
    let current = content.ok().map(state_name);
    for (file, state) in files {
        if Some(state) == current {
            return Ok(file);
        }
        warn!(
            "{} is not read: {} changed after it. Delete it, or move it over that file if it is the \
             right one",
            file.display(),
            path.display()
        );
    }
    Ok(path.to_path_buf())
}

#[cfg(test)]
mod tests {
    use super::*;

    struct Scratch {
        _folder: tempfile::TempDir,
        path: PathBuf,
    }

    impl Scratch {
        fn new() -> Self {
            let folder = tempfile::tempdir_in(env!("CARGO_MANIFEST_DIR")).unwrap();
            let path = folder.path().join("player.dat");
            Self {
                _folder: folder,
                path,
            }
        }

        fn write(&self, bytes: &[u8]) -> Result<(), NoPlace> {
            let file = prepare(&self.path, bytes.to_vec(), Replace::KeepOld, Ok(()))?;
            assert_eq!(file.put_in_place()?, None);
            Ok(())
        }

        fn write_second(&self, bytes: &[u8]) -> Result<(), NoPlace> {
            let own = Err(io::Error::other("the file is locked"));
            let file = prepare(&self.path, bytes.to_vec(), Replace::KeepOld, own)?;
            assert!(file.put_in_place()?.is_some());
            Ok(())
        }

        /// What a load reads.
        fn read(&self) -> Vec<u8> {
            let newest = newest(&self.path, Replace::KeepOld).unwrap();
            fs::read(&newest).unwrap_or_else(|_| fs::read(old_path(&newest)).unwrap())
        }

        fn second_files(&self) -> Vec<PathBuf> {
            let files = second_files(&self.path).unwrap();
            files.into_iter().map(|(file, _)| file).collect()
        }
    }

    #[test]
    fn a_file_that_does_not_write_is_read_from_its_second_place() {
        let file = Scratch::new();
        file.write_second(b"first").unwrap();
        assert_eq!(file.read(), b"first");
        file.write(b"a").unwrap();
        assert!(file.second_files().is_empty());
        file.write_second(b"b").unwrap();
        file.write_second(b"c").unwrap();
        assert_eq!((file.read(), file.second_files().len()), (b"c".to_vec(), 1));
        assert_eq!(fs::read(&file.path).unwrap(), b"a");
        file.write(b"d").unwrap();
        assert_eq!(file.read(), b"d");
        assert!(file.second_files().is_empty());
    }

    /// A crash at each step of the write that follows, and a file that is gone.
    #[test]
    fn a_second_file_never_replaces_a_newer_file() {
        let file = Scratch::new();
        file.write(b"a").unwrap();
        file.write_second(b"b").unwrap();
        let second = file.second_files().remove(0);
        // Between the two renames of the write.
        fs::rename(&file.path, old_path(&file.path)).unwrap();
        assert_eq!(file.read(), b"b");
        // Before the second file goes away.
        file.write(b"c").unwrap();
        fs::write(&second, b"b").unwrap();
        assert_eq!(file.read(), b"c");
        // In the write after that one, which has moved the newer file.
        fs::rename(&file.path, old_path(&file.path)).unwrap();
        assert_eq!(file.read(), b"c");
        // An administrator removed the files.
        fs::remove_file(old_path(&file.path)).unwrap();
        assert_eq!(file.read(), b"b");
    }

    /// The player is back in its earlier state, so the file does not change.
    #[test]
    fn a_second_file_goes_away_before_the_file_has_its_state() {
        let file = Scratch::new();
        file.write(b"a").unwrap();
        file.write_second(b"b").unwrap();
        file.write(b"a").unwrap();
        assert_eq!(file.read(), b"a");
        assert!(file.second_files().is_empty());
    }

    /// Something is in the place of the file for a time, as a folder of a wrong mount.
    #[test]
    fn a_file_that_does_not_read_has_the_state_that_the_server_knows() {
        let file = Scratch::new();
        file.write(b"a").unwrap();
        let aside = file.path.with_extension("aside");
        fs::rename(&file.path, &aside).unwrap();
        fs::create_dir(&file.path).unwrap();
        file.write_second(b"b").unwrap();
        assert_eq!(file.read(), b"b");
        known().remove(&file.path);
        // After a restart nobody knows which of the two is newer.
        assert_eq!(newest(&file.path, Replace::KeepOld).unwrap(), file.path);
        fs::remove_dir(&file.path).unwrap();
        fs::rename(&aside, &file.path).unwrap();
        assert_eq!(file.read(), b"b");
    }

    #[test]
    fn a_file_without_a_place_changes_nothing() {
        let file = Scratch::new();
        file.write(b"a").unwrap();
        fs::write(file.path.with_file_name(FOLDER), b"").unwrap();
        assert!(file.write_second(b"b").is_err());
        fs::remove_file(file.path.with_file_name(FOLDER)).unwrap();
        let ready = prepare(&file.path, b"b".to_vec(), Replace::KeepOld, Ok(())).unwrap();
        drop(ready);
        assert_eq!(file.read(), b"a");
        let names = fs::read_dir(file.path.parent().unwrap()).unwrap();
        assert_eq!(names.count(), 1, "no temporary file stays");
    }
}
