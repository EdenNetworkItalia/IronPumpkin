//! Keeps the stored bytes of chunks and region files that do not read, before anything takes
//! their place.
//!
//! A record gets a copy in the `corrupted` folder beside its region. A region file whose header
//! or table is damaged gets a copy of the whole file, because the place of its chunks is in doubt.

use std::{
    fs::{self, File},
    io::{self, Write},
    path::{Path, PathBuf},
    sync::{
        Mutex, PoisonError,
        atomic::{AtomicU8, Ordering},
    },
    time::{Duration, Instant},
};

use bytes::Bytes;
use pumpkin_util::math::vector2::Vector2;
use tracing::{debug, error};
use xxhash_rust::xxh64::xxh64;

use crate::{
    chunk::{ChunkParsingError, ChunkReadingError, CompressionError},
    data::safe_file::copy_unreadable,
};

use super::sync_folder;

/// The folder beside the region files that holds the copies of single records.
const RECORD_FOLDER: &str = "corrupted";

/// A failed copy of a region is not tried again before this time, because a full disk would get
/// the same bytes again on each save.
const COPY_RETRY_DELAY: Duration = Duration::from_secs(10);

impl ChunkReadingError {
    /// Whether a new chunk may take the place of the stored one, once a copy of the stored bytes
    /// is safe. An IO error can pass, and a newer server or a mod can read the other cases: then
    /// the stored chunk stays, and nothing generates in its place.
    #[must_use]
    pub const fn may_replace(&self) -> bool {
        match self {
            Self::IoError(_) | Self::UnsupportedRegion(_) | Self::DecoderPanicked => false,
            Self::InvalidHeader | Self::RegionIsInvalid | Self::ChunkNotExist => true,
            Self::Compression(err) => !matches!(err, CompressionError::UnknownCompression(_)),
            Self::ParsingError(err) => matches!(
                err,
                ChunkParsingError::FailedReadStatus(_)
                    | ChunkParsingError::ChunkNotGenerated
                    | ChunkParsingError::ErrorDeserializingChunk(_)
            ),
        }
    }
}

const INTACT: u8 = 0;
const DAMAGED: u8 = 1;
const KEPT: u8 = 2;

#[derive(Default)]
struct Damage {
    cause: String,
    failed: Option<(Instant, String)>,
}

/// Stops the changes of a damaged region file until a copy of it is safe.
pub struct RegionGuard {
    path: PathBuf,
    /// Apart from `damage`, so that a read never waits for a copy.
    state: AtomicU8,
    damage: Mutex<Damage>,
}

impl RegionGuard {
    pub(crate) fn new(path: &Path) -> Self {
        Self {
            path: path.to_path_buf(),
            state: AtomicU8::new(INTACT),
            damage: Mutex::new(Damage::default()),
        }
    }

    /// Records the first damage of the file.
    pub(crate) fn report(&self, cause: impl FnOnce() -> String) {
        if self.is_damaged() {
            return;
        }
        let mut damage = self.damage.lock().unwrap_or_else(PoisonError::into_inner);
        damage.cause = cause();
        // A copy that another thread finished stays valid: no write came after it.
        let _ = self
            .state
            .compare_exchange(INTACT, DAMAGED, Ordering::AcqRel, Ordering::Acquire);
    }

    /// Whether the file was damaged when it was opened.
    pub(crate) fn is_damaged(&self) -> bool {
        self.state.load(Ordering::Acquire) != INTACT
    }

    /// Whether the file is damaged and has no copy yet.
    pub(crate) fn needs_copy(&self) -> bool {
        self.state.load(Ordering::Acquire) == DAMAGED
    }

    /// Lets the next copy start at once after a failed one, for a save that has no later one.
    pub(crate) fn retry_now(&self) {
        if self.needs_copy() {
            self.damage
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .failed = None;
        }
    }

    /// Copies a damaged file once. An error means that the file must not change.
    pub(crate) fn keep(&self) -> io::Result<()> {
        if !self.needs_copy() {
            return Ok(());
        }
        let mut damage = self.damage.lock().unwrap_or_else(PoisonError::into_inner);
        if !self.needs_copy() {
            return Ok(());
        }
        if let Some((at, err)) = &damage.failed
            && at.elapsed() < COPY_RETRY_DELAY
        {
            return Err(io::Error::other(err.clone()));
        }
        let path = self.path.display();
        // The name of the copy has to be on the disk before the first change of the region.
        let copied = copy_unreadable(&self.path).and_then(|copy| {
            self.path.parent().map_or(Ok(()), sync_folder)?;
            Ok(copy)
        });
        match copied {
            Ok((kept, true)) => error!(
                "Region file {path} is damaged: {}. The chunks that it lost generate again. A copy of the file is kept as {}",
                damage.cause,
                kept.display()
            ),
            Ok((kept, false)) => debug!(
                "Region file {path} is damaged: {}. {} already holds its bytes",
                damage.cause,
                kept.display()
            ),
            Err(err) => {
                let err = format!("no copy of the damaged region file can be made: {err}");
                if damage.failed.is_none() {
                    error!(
                        "Region file {path} is damaged: {}. The server does not change it: {err}",
                        damage.cause
                    );
                }
                damage.failed = Some((Instant::now(), err.clone()));
                return Err(io::Error::other(err));
            }
        }
        self.state.store(KEPT, Ordering::Release);
        Ok(())
    }
}

/// Copies the stored `parts` of a chunk, each with its file extension, beside its region file.
///
/// The hash in the name keeps equal bytes from getting a second copy. The copies are on the disk
/// when this returns. Returns the first new copy, or `None` when all parts had one.
pub fn keep_record(
    region_file: &Path,
    chunk: Vector2<i32>,
    parts: &[(&str, Bytes)],
) -> io::Result<Option<PathBuf>> {
    let folder = region_file.with_file_name(RECORD_FOLDER);
    let mut first = None;
    for (extension, bytes) in parts {
        if bytes.is_empty() {
            continue;
        }
        let hash = xxh64(bytes, 0);
        let name = format!("c.{}.{}.{hash:016x}.{extension}", chunk.x, chunk.y);
        let path = folder.join(&name);
        if fs::read(&path).is_ok_and(|kept| kept == *bytes) {
            continue;
        }
        fs::create_dir_all(&folder)?;
        let temporary = folder.join(format!("{name}.tmp"));
        let written = (|| {
            let mut file = File::create(&temporary)?;
            file.write_all(bytes)?;
            file.sync_all()?;
            drop(file);
            fs::rename(&temporary, &path)
        })();
        if let Err(err) = written {
            let _ = fs::remove_file(&temporary);
            return Err(err);
        }
        first.get_or_insert(path);
    }
    if first.is_some() {
        sync_folder(&folder)?;
        if let Some(parent) = folder.parent() {
            sync_folder(parent)?;
        }
    }
    Ok(first)
}
