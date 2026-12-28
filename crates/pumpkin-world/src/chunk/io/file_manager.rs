use std::{
    panic::{AssertUnwindSafe, catch_unwind},
    path::PathBuf,
    sync::{
        Arc, Mutex, OnceLock, RwLock, TryLockError,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use futures::future::join_all;
use pumpkin_util::math::vector2::Vector2;
use rayon::prelude::*;
use rustc_hash::FxHashMap;
use tokio::sync::{OnceCell, mpsc};
use tracing::{debug, error};
use xxhash_rust::xxh64::xxh64;

use crate::{
    chunk::{
        ChunkParsingError, ChunkReadingError, ChunkWritingError,
        format::{
            anvil::{AnvilRegion, CHUNK_COUNT, SingleChunkDataSerializer},
            linear::LinearV2File,
            pump::PumpFile,
        },
    },
    level::LevelFolder,
};

use super::{
    FileIO, LoadedData, RegionFile, quarantine::keep_record, region_chunk_index, region_of,
    run_cpu, run_io,
};

/// A region nobody touched for this long is closed, once its staged chunks are written.
const REGION_IDLE_TIMEOUT: Duration = Duration::from_secs(60);

/// Held for each copy of damaged data. One copy at a time leaves the threads of the `ChunkIO` pool
/// to the loads, and two readers of the same data cannot make two copies.
pub(crate) static COPYING: tokio::sync::Mutex<()> = tokio::sync::Mutex::const_new(());

pub(crate) trait PathFromLevelFolder {
    fn file_path(folder: &LevelFolder, file_name: &str) -> PathBuf;
}

struct RegionState<R> {
    file: R,
    staged_since: Option<Instant>,
    /// Set on a save or deletion and cleared only by a successful syncing flush.
    needs_sync: bool,
}

/// A chunk that waits for its write.
struct Queued<D> {
    content: Content<D>,
    /// It belongs to a save that writes other files first, see [`ChunkFileManager::queue_held`].
    held: bool,
}

enum Content<D> {
    Chunk(Arc<D>),
    Deleted,
}

impl<D> Clone for Content<D> {
    fn clone(&self) -> Self {
        match self {
            Self::Chunk(chunk) => Self::Chunk(chunk.clone()),
            Self::Deleted => Self::Deleted,
        }
    }
}

impl<D> Content<D> {
    fn is(&self, copy: &Arc<D>) -> bool {
        matches!(self, Self::Chunk(chunk) if Arc::ptr_eq(chunk, copy))
    }
}

struct RegionEntry<R, D> {
    path: PathBuf,
    region: Vector2<i32>,
    /// The copies of each chunk that wait, the newest last. A load reads the newest. Each save writes
    /// its own: a newer one on the disk before the other files of its save is not one moment. Only
    /// the first can be free.
    pending: Mutex<FxHashMap<usize, Vec<Queued<D>>>>,
    save_lock: tokio::sync::Mutex<()>,
    state: OnceCell<RwLock<RegionState<R>>>,
    /// xxh64 of the NBT last read or staged for each chunk, 0 when unknown. Saving a chunk whose
    /// NBT hashes the same is skipped, which catches chunks marked dirty without a real change.
    hashes: Box<[AtomicU64]>,
    /// Milliseconds since the manager was created.
    last_used: AtomicU64,
    /// The open found no file, and none was seen since.
    absent: AtomicBool,
    /// The file is intact, or a copy of it is safe.
    writable: AtomicBool,
    /// Why this server cannot read the healthy file. Without it, each request reads the file
    /// again until the region is idle.
    unsupported: OnceLock<String>,
    /// The last error of the region, and of each chunk by index, so that each is logged once.
    logged: Mutex<LoggedErrors>,
}

#[derive(Default)]
struct LoggedErrors {
    region: Option<String>,
    chunks: FxHashMap<usize, String>,
}

/// A chunk as the region file holds it, with the hash of its last save.
struct Stored<Raw> {
    pos: Vector2<i32>,
    raw: Result<Option<Raw>, ChunkReadingError>,
    hash: u64,
}

/// The stored data of a chunk that does not read.
struct Unread<Raw> {
    pos: Vector2<i32>,
    err: ChunkReadingError,
    /// `None` when the region file lost the chunk.
    raw: Option<Raw>,
    hash: u64,
}

impl<R: RegionFile, D> RegionEntry<R, D> {
    fn new(now: u64, path: PathBuf, region: Vector2<i32>) -> Self {
        Self {
            path,
            region,
            pending: Mutex::new(FxHashMap::default()),
            save_lock: tokio::sync::Mutex::new(()),
            state: OnceCell::new(),
            hashes: (0..CHUNK_COUNT).map(|_| AtomicU64::new(0)).collect(),
            last_used: AtomicU64::new(now),
            absent: AtomicBool::new(false),
            writable: AtomicBool::new(false),
            unsupported: OnceLock::new(),
            logged: Mutex::new(LoggedErrors::default()),
        }
    }

    fn logged(&self) -> std::sync::MutexGuard<'_, LoggedErrors> {
        self.logged
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Logs an error of the whole region, unless the last one was the same.
    fn log_region_error(&self, err: String) {
        let mut logged = self.logged();
        if logged.region.as_ref() != Some(&err) {
            error!("Region file {}: {err}", self.path.display());
            logged.region = Some(err);
        }
    }

    /// Logs why a stored chunk stays as it is, unless the last read gave the same error.
    fn log_refused(&self, pos: Vector2<i32>, err: &ChunkReadingError) {
        let err = err.to_string();
        let mut logged = self.logged();
        let last = logged.chunks.entry(region_chunk_index(pos)).or_default();
        if *last != err {
            error!(
                "Chunk ({}, {}) of {} does not load, and its stored data stays as it is: {err}",
                pos.x,
                pos.y,
                self.path.display()
            );
            *last = err;
        }
    }

    async fn open(self: &Arc<Self>) -> Result<(), ChunkReadingError>
    where
        D: Send + Sync + 'static,
    {
        if let Some(why) = self.unsupported.get() {
            return Err(ChunkReadingError::UnsupportedRegion(why.clone()));
        }
        self.open_file().await.inspect_err(|err| {
            if let ChunkReadingError::UnsupportedRegion(why) = err {
                let _ = self.unsupported.set(why.clone());
            }
        })
    }

    async fn open_file(self: &Arc<Self>) -> Result<(), ChunkReadingError>
    where
        D: Send + Sync + 'static,
    {
        self.state
            .get_or_try_init(|| async {
                let path = self.path.clone();
                let region = self.region;
                let file = run_io(move || R::open(&path, region)).await.map_err(|_| {
                    ChunkReadingError::IoError(std::io::Error::other("region open task failed"))
                })??;
                self.absent.store(file.is_absent(), Ordering::Release);
                Ok::<_, ChunkReadingError>(RwLock::new(RegionState {
                    file,
                    staged_since: None,
                    needs_sync: false,
                }))
            })
            .await?;
        if !self.absent.load(Ordering::Acquire) {
            return Ok(());
        }
        let entry = self.clone();
        run_io(move || entry.open_returned())
            .await
            .unwrap_or_else(|err| Err(ChunkReadingError::IoError(std::io::Error::other(err))))
    }

    /// Whether chunks wait for the next flush. Not while a flush runs: an async worker must not
    /// wait for its syncs.
    fn has_staged(&self) -> bool {
        self.state()
            .and_then(|state| match state.try_read() {
                Ok(state) => Some(state),
                Err(TryLockError::Poisoned(state)) => Some(state.into_inner()),
                Err(TryLockError::WouldBlock) => None,
            })
            .is_some_and(|state| state.file.has_staged())
    }

    /// Opens the file again when it was absent and is there now, because its storage came back
    /// or an administrator restored it. The chunks that generated meanwhile replace the stored
    /// ones, so the file needs a copy like a damaged one.
    fn open_returned(&self) -> Result<(), ChunkReadingError> {
        let Some(state) = self.state() else {
            return Ok(());
        };
        if !self.path.try_exists().map_err(ChunkReadingError::IoError)? {
            return Ok(());
        }
        let mut state = state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if !state.file.is_absent() {
            // A flush has made the file.
            self.absent.store(false, Ordering::Release);
            return Ok(());
        }
        let mut file = R::open(&self.path, self.region)?;
        if file.is_absent() {
            return Ok(());
        }
        file.guard()
            .report(|| "it was not there when the server opened the region".to_string());
        for (index, chunk) in state.file.take_staged() {
            file.stage_chunk(index, chunk);
        }
        state.file = file;
        self.absent.store(false, Ordering::Release);
        self.writable.store(false, Ordering::Release);
        Ok(())
    }

    /// Copies a damaged region file. No lock of the region is held meanwhile, because a copy of
    /// a large file takes seconds.
    async fn keep_region(&self) -> std::io::Result<()> {
        let Some(guard) = self.state().map(|state| {
            state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .file
                .guard()
                .clone()
        }) else {
            return Ok(());
        };
        if !guard.needs_copy() {
            return Ok(());
        }
        let _copying = COPYING.lock().await;
        run_io(move || guard.keep())
            .await
            .map_err(std::io::Error::other)?
    }

    /// Opens the region for a change: afterwards the file is intact, or a copy of it is safe.
    async fn open_for_write(self: &Arc<Self>) -> Result<(), ChunkReadingError>
    where
        D: Send + Sync + 'static,
    {
        self.open().await?;
        if self.writable.load(Ordering::Acquire) {
            return Ok(());
        }
        let entry = self.clone();
        run_io(move || {
            entry.state().map_or(Ok(()), |state| {
                state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .file
                    .check_before_write()
            })
        })
        .await
        .unwrap_or_else(|err| Err(std::io::Error::other(err)))
        .map_err(ChunkReadingError::IoError)?;
        self.keep_region()
            .await
            .map_err(ChunkReadingError::IoError)?;
        self.writable.store(true, Ordering::Release);
        Ok(())
    }

    /// Copies the stored bytes of a chunk that does not read, and answers its read: a new chunk
    /// may take its place only after the copy.
    async fn keep_unread(&self, unread: Unread<R::Raw>) -> LoadedData<Arc<D>, ChunkReadingError>
    where
        D: Send + Sync,
    {
        let Unread {
            pos,
            err,
            raw,
            hash,
        } = unread;
        let answer = match raw {
            Some(raw) => self.keep_record(pos, err, raw).await.map(Some),
            None => self
                .keep_region()
                .await
                .map(|()| None)
                .map_err(ChunkReadingError::IoError),
        };
        let index = region_chunk_index(pos);
        let err = match answer {
            Ok(err) => {
                // Forget the hash of the lost data, so that an equal new chunk is saved too.
                // Another reader of the same chunk may have done it.
                let unchanged = matches!(
                    self.hashes[index].compare_exchange(
                        hash,
                        0,
                        Ordering::Relaxed,
                        Ordering::Relaxed
                    ),
                    Ok(_) | Err(0)
                );
                let pending = self
                    .pending
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains_key(&index);
                if unchanged && !pending {
                    return err.map_or(LoadedData::Missing(pos), |err| {
                        LoadedData::Error((pos, err))
                    });
                }
                ChunkReadingError::IoError(std::io::Error::other(
                    "the chunk was saved during this read",
                ))
            }
            Err(err) => err,
        };
        self.log_refused(pos, &err);
        LoadedData::Error((pos, err))
    }

    async fn answer_unread(
        self: Arc<Self>,
        unread: Vec<Unread<R::Raw>>,
        stream: mpsc::Sender<LoadedData<Arc<D>, ChunkReadingError>>,
    ) where
        D: Send + Sync,
    {
        for chunk in unread {
            let answer = self.keep_unread(chunk).await;
            if stream.send(answer).await.is_err() {
                return;
            }
        }
    }

    /// Gives back `err` once the record of the chunk has a copy.
    async fn keep_record(
        &self,
        pos: Vector2<i32>,
        err: ChunkReadingError,
        raw: R::Raw,
    ) -> Result<ChunkReadingError, ChunkReadingError> {
        let path = self.path.clone();
        let kept = {
            let _copying = COPYING.lock().await;
            run_io(move || keep_record(&path, pos, &R::stored_parts(&raw)))
                .await
                .unwrap_or_else(|err| Err(std::io::Error::other(err)))
        };
        let region = self.path.display();
        match kept {
            Ok(Some(kept)) => error!(
                "Chunk ({}, {}) of {region} does not read: {err}. A new chunk takes its place. The stored data is kept as {}",
                pos.x,
                pos.y,
                kept.display()
            ),
            Ok(None) => debug!(
                "Chunk ({}, {}) of {region} does not read: {err}. An earlier copy holds its data",
                pos.x, pos.y
            ),
            Err(copy_err) => {
                return Err(ChunkReadingError::IoError(std::io::Error::other(format!(
                    "{err}, and no copy of its data can be made: {copy_err}"
                ))));
            }
        }
        Ok(err)
    }

    /// Only valid after `open` succeeded.
    fn state(&self) -> Option<&RwLock<RegionState<R>>> {
        self.state.get()
    }

    fn has_pending_writes(&self, include_unsynced: bool) -> bool {
        let pending = !self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty();
        pending
            || self.state().is_some_and(|state| {
                let state = state
                    .read()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                state.file.has_staged() || (include_unsynced && state.needs_sync)
            })
    }

    fn flush(&self, sync: bool, only_due: bool) -> std::io::Result<()> {
        let Some(state) = self.state() else {
            return Ok(());
        };
        let mut state = state
            .write()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if only_due
            && state
                .staged_since
                .is_none_or(|since| since.elapsed() < R::FLUSH_DELAY)
        {
            return Ok(());
        }
        state.file.flush(sync)?;
        if sync {
            state.needs_sync = false;
        }
        state.staged_since = None;
        Ok(())
    }
}

impl<R: RegionFile, D: SingleChunkDataSerializer> RegionEntry<R, D> {
    async fn read_pending(
        &self,
        chunks: &mut Vec<Vector2<i32>>,
    ) -> Vec<LoadedData<Arc<D>, ChunkReadingError>> {
        let mut deleted = Vec::new();
        let pending_chunks = {
            let pending = self
                .pending
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut pending_chunks = Vec::new();
            chunks.retain(|pos| {
                let waiting = pending.get(&region_chunk_index(*pos));
                let Some(newest) = waiting.and_then(|waiting| waiting.last()) else {
                    return true;
                };
                match &newest.content {
                    Content::Chunk(chunk) => pending_chunks.push((*pos, chunk.clone())),
                    Content::Deleted => deleted.push(LoadedData::Missing(*pos)),
                }
                false
            });
            pending_chunks
        };
        if pending_chunks.is_empty() {
            return deleted;
        }
        let positions: Vec<_> = pending_chunks.iter().map(|(pos, _)| *pos).collect();
        let loaded: Vec<_> = run_cpu(move || {
            pending_chunks
                .into_par_iter()
                .map(|(pos, chunk)| {
                    // Loading consumes entity and block-entity NBT; keep the retry source intact.
                    let loaded = R::serialize_chunk(&*chunk)
                        .map_err(|err| {
                            ChunkReadingError::IoError(std::io::Error::other(err.to_string()))
                        })
                        .and_then(|nbt| D::from_bytes(&nbt, pos));
                    match loaded {
                        Ok(chunk) => LoadedData::Loaded(Arc::new(chunk)),
                        // The chunk still waits for its save, so nothing may take its place.
                        Err(err) if err.may_replace() => LoadedData::Error((
                            pos,
                            ChunkReadingError::IoError(std::io::Error::other(err.to_string())),
                        )),
                        Err(err) => LoadedData::Error((pos, err)),
                    }
                })
                .collect()
        })
        .await
        .unwrap_or_else(|err| {
            positions
                .into_iter()
                .map(|pos| {
                    LoadedData::Error((
                        pos,
                        ChunkReadingError::IoError(std::io::Error::other(err.to_string())),
                    ))
                })
                .collect()
        });
        deleted.extend(loaded);
        deleted
    }

    /// Whether the chunk exists after the writes that wait. `None` when nothing waits for it.
    fn waits_as_generated(&self, index: usize) -> Option<bool> {
        let pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let newest = pending.get(&index)?.last()?;
        Some(matches!(newest.content, Content::Chunk(_)))
    }

    /// Takes the oldest copy of each chunk out of the queue, if no save holds it.
    fn take_free(&self) -> FxHashMap<usize, Content<D>> {
        let mut contents = FxHashMap::default();
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .retain(|index, waiting| {
                if !waiting[0].held {
                    contents.insert(*index, waiting.remove(0).content);
                }
                !waiting.is_empty()
            });
        contents
    }

    /// Queues the chunks again after a write that failed.
    fn finish_save(&self, chunks: FxHashMap<usize, Content<D>>, written: bool) {
        for content in chunks.values() {
            if let Content::Chunk(chunk) = content {
                if !written {
                    chunk.mark_dirty(true);
                }
                chunk.write_finished(written);
            }
        }
        if written {
            return;
        }
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for (index, content) in chunks {
            // A later save may already have queued a newer chunk that is free.
            let waiting = pending.entry(index).or_default();
            if waiting.iter().all(|queued| queued.held) {
                let queued = Queued {
                    content,
                    held: false,
                };
                waiting.insert(0, queued);
            }
        }
    }

    /// Whether a chunk waits that no save holds.
    fn has_pending(&self) -> bool {
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .any(|waiting| waiting.iter().any(|queued| !queued.held))
    }

    /// Queues a chunk. One that no save holds takes the place of the older ones.
    fn queue(&self, pos: Vector2<i32>, chunk: Arc<D>, held: bool) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let waiting = pending.entry(region_chunk_index(pos)).or_default();
        if !held {
            waiting.clear();
        }
        waiting.push(Queued {
            content: Content::Chunk(chunk),
            held,
        });
    }

    /// Queues the deletion of a chunk instead of the copies that wait. Not while a save owns one.
    fn queue_deletion(&self, pos: Vector2<i32>) {
        let deletion = Queued {
            content: Content::Deleted,
            held: true,
        };
        self.pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .insert(region_chunk_index(pos), vec![deletion]);
    }

    /// Lets the next write take this copy, and drops the older ones. A copy that a newer one replaced
    /// is not there.
    fn release(&self, pos: Vector2<i32>, is_released: impl Fn(&Content<D>) -> bool) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(waiting) = pending.get_mut(&region_chunk_index(pos))
            && let Some(index) = waiting
                .iter()
                .position(|queued| is_released(&queued.content))
        {
            waiting.drain(..index);
            waiting[0].held = false;
        }
    }

    /// Drops a held copy that a newer one replaced.
    fn drop_held(&self, pos: Vector2<i32>, copy: &Arc<D>) {
        let mut pending = self
            .pending
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(waiting) = pending.get_mut(&region_chunk_index(pos)) {
            waiting.retain(|queued| !queued.content.is(copy));
        }
    }

    /// [`Self::decode`] for a Rayon task: Rayon ends the process for a panic that reaches it.
    fn catch_decode(
        &self,
        stored: Stored<R::Raw>,
    ) -> Result<LoadedData<Arc<D>, ChunkReadingError>, Unread<R::Raw>> {
        let pos = stored.pos;
        catch_unwind(AssertUnwindSafe(|| self.decode(stored))).unwrap_or_else(|_| {
            let err = ChunkReadingError::DecoderPanicked;
            self.log_refused(pos, &err);
            Ok(LoadedData::Error((pos, err)))
        })
    }

    /// Reads a chunk from its stored bytes. `Err` is a chunk that needs a copy of them first.
    fn decode(
        &self,
        stored: Stored<R::Raw>,
    ) -> Result<LoadedData<Arc<D>, ChunkReadingError>, Unread<R::Raw>> {
        let Stored { pos, raw, hash } = stored;
        let index = region_chunk_index(pos);
        let (raw, err) = match raw {
            Ok(None) => return Ok(LoadedData::Missing(pos)),
            Ok(Some(raw)) => {
                let chunk = R::decode_chunk(raw.clone()).and_then(|nbt| {
                    let chunk = D::from_bytes(&nbt, pos)?;
                    // Keep a hash a concurrent save already recorded.
                    let _ = self.hashes[index].compare_exchange(
                        0,
                        xxh64(&nbt, 0),
                        Ordering::Relaxed,
                        Ordering::Relaxed,
                    );
                    Ok(chunk)
                });
                match chunk {
                    Ok(chunk) => {
                        self.logged().chunks.remove(&index);
                        return Ok(LoadedData::Loaded(Arc::new(chunk)));
                    }
                    Err(err) => (Some(raw), err),
                }
            }
            Err(err) => (None, err),
        };
        if err.may_replace() {
            return Err(Unread {
                pos,
                err,
                raw,
                hash,
            });
        }
        // The scheduler reports a chunk that waits for its biome.
        if !matches!(
            err,
            ChunkReadingError::ParsingError(ChunkParsingError::MissingCustomBiome(_))
        ) {
            self.log_refused(pos, &err);
        }
        Ok(LoadedData::Error((pos, err)))
    }

    async fn save_pending(self: &Arc<Self>, config: R::Config) -> Result<(), ChunkWritingError> {
        if !self.has_pending() && !self.has_staged() {
            return Ok(());
        }
        // Before the save lock, which the reads of the region wait for.
        self.open_for_write().await.map_err(|err| match err {
            ChunkReadingError::IoError(err) => ChunkWritingError::IoError(err),
            err => ChunkWritingError::IoError(std::io::Error::other(err.to_string())),
        })?;
        let _save = self.save_lock.lock().await;
        if !self.has_pending() {
            return Ok(());
        }
        let contents = self.take_free();
        let retry = contents.clone();
        let (mut chunks, mut deleted) = (Vec::new(), Vec::new());
        for (index, content) in contents {
            match content {
                Content::Chunk(chunk) => chunks.push((index, chunk)),
                Content::Deleted => deleted.push(index),
            }
        }
        let entry = self.clone();
        let encoded = run_cpu(move || {
            chunks
                .into_par_iter()
                .map(|(index, chunk)| {
                    chunk.write_started();
                    // A mutation during serialization must mark the chunk dirty again.
                    chunk.mark_dirty(false);
                    let nbt = R::serialize_chunk(&*chunk)
                        .map_err(|err| ChunkWritingError::ChunkSerializingError(err.to_string()))?;
                    let hash = xxh64(&nbt, 0);
                    if entry.hashes[index].load(Ordering::Relaxed) == hash {
                        return Ok(None);
                    }
                    R::encode_chunk(nbt, &config).map(|chunk| Some((index, hash, chunk)))
                })
                .collect::<Vec<_>>()
        })
        .await;
        let entry = self.clone();
        let staged = match encoded {
            Ok(encoded) => {
                run_io(move || {
                    let Some(state) = entry.state() else {
                        return Ok(());
                    };
                    let mut state = state
                        .write()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let mut error = None;
                    for index in deleted {
                        entry.hashes[index].store(0, Ordering::Relaxed);
                        let result = state.file.delete_chunk(index);
                        state.needs_sync |= !matches!(result, Ok(false));
                        if let Err(err) = result {
                            error.get_or_insert(ChunkWritingError::IoError(err));
                        }
                    }
                    for chunk in encoded {
                        match chunk {
                            Ok(Some((index, hash, chunk))) => {
                                state.file.stage_chunk(index, chunk);
                                entry.hashes[index].store(hash, Ordering::Relaxed);
                            }
                            Ok(None) => {}
                            Err(err) => {
                                error.get_or_insert(err);
                            }
                        }
                    }
                    // A failed flush leaves staged chunks even if every retry hash matched.
                    if state.file.has_staged() {
                        state.needs_sync = true;
                        state.staged_since.get_or_insert_with(Instant::now);
                        if R::FLUSH_DELAY.is_zero() {
                            state.file.flush(true).map_err(ChunkWritingError::IoError)?;
                            state.staged_since = None;
                        }
                    }
                    error.map_or(Ok(()), Err)
                })
                .await
            }
            Err(err) => Err(err),
        };
        let result = staged.unwrap_or_else(|_| {
            Err(ChunkWritingError::IoError(std::io::Error::other(
                "chunk save task failed",
            )))
        });
        self.finish_save(retry, result.is_ok());
        result
    }
}

/// Loads and saves chunks of one storage (block chunks or entity chunks) through a cache of open
/// region files.
///
/// Saving only touches the chunks that changed: the region stays open between saves, chunks
/// whose NBT did not change are skipped, and the region format decides how much of the file a
/// flush rewrites. All file access and compression runs on blocking or Rayon threads.
pub struct ChunkFileManager<R: RegionFile, D> {
    regions: Mutex<RegionCache<R, D>>,
    config: R::Config,
    created: Instant,
}

type RegionCache<R, D> = FxHashMap<Vector2<i32>, Arc<RegionEntry<R, D>>>;

impl<R: RegionFile, D: SingleChunkDataSerializer> ChunkFileManager<R, D> {
    pub fn new(config: R::Config) -> Self {
        Self {
            regions: Mutex::new(FxHashMap::default()),
            config,
            created: Instant::now(),
        }
    }

    fn now(&self) -> u64 {
        self.created.elapsed().as_millis() as u64
    }

    fn entry(&self, region: Vector2<i32>, path: PathBuf) -> Arc<RegionEntry<R, D>> {
        let now = self.now();
        let mut regions = self
            .regions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let entry = regions
            .entry(region)
            .or_insert_with(|| Arc::new(RegionEntry::new(now, path, region)));
        entry.last_used.store(now, Ordering::Relaxed);
        entry.clone()
    }

    fn entries(&self) -> Vec<Arc<RegionEntry<R, D>>> {
        self.regions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .values()
            .cloned()
            .collect()
    }

    /// Idle or over-capacity regions with no staged chunks or operation in flight.
    fn eviction_candidates(&self) -> Vec<Arc<RegionEntry<R, D>>> {
        let now = self.now();
        let idle_ms = REGION_IDLE_TIMEOUT.as_millis() as u64;
        let regions = self
            .regions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        // The map holds the only reference while nothing uses the entry, and new references are
        // only handed out under this lock.
        let mut closable: Vec<_> = regions
            .values()
            .filter(|entry| Arc::strong_count(entry) == 1 && !entry.has_pending_writes(false))
            .map(|entry| (entry, entry.last_used.load(Ordering::Relaxed)))
            .collect();
        closable.sort_unstable_by_key(|(_, last_used)| *last_used);

        let over_capacity = regions.len().saturating_sub(R::CACHE_CAPACITY);
        closable
            .into_iter()
            .enumerate()
            .take_while(|(i, (_, last_used))| {
                *i < over_capacity || now.saturating_sub(*last_used) >= idle_ms
            })
            .map(|(_, (entry, _))| entry.clone())
            .collect()
    }

    fn close_flushed(&self, flushed: Vec<Arc<RegionEntry<R, D>>>) {
        let mut regions = self
            .regions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for entry in flushed {
            // A save may have finished after the sync and released its reference.
            if Arc::strong_count(&entry) == 2 && !entry.has_pending_writes(true) {
                regions.remove(&entry.region);
            }
        }
    }

    /// Queues copies of chunks. A load finds them at once, and no write takes them before their
    /// [`Self::release`].
    fn queue_held(&self, folder: &LevelFolder, chunks: &[(Vector2<i32>, Arc<D>)])
    where
        D: PathFromLevelFolder,
    {
        for (pos, chunk) in chunks {
            let region = region_of(*pos);
            let path = D::file_path(folder, &R::file_name(region));
            self.entry(region, path).queue(*pos, chunk.clone(), true);
        }
    }

    /// The region of a chunk with a copy that waits: such a region does not close.
    fn waiting_entry(&self, pos: Vector2<i32>) -> Option<Arc<RegionEntry<R, D>>> {
        let regions = self
            .regions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        regions.get(&region_of(pos)).cloned()
    }

    /// Lets the next write take the copies that [`Self::queue_held`] queued.
    fn release(&self, chunks: &[(Vector2<i32>, Arc<D>)]) {
        for (pos, chunk) in chunks {
            if let Some(entry) = self.waiting_entry(*pos) {
                entry.release(*pos, |content| content.is(chunk));
            }
        }
    }

    /// Queues the deletion of a chunk, as [`Self::queue_held`] queues a copy. No save may own a copy
    /// of the chunk.
    fn queue_deletion(&self, folder: &LevelFolder, pos: Vector2<i32>)
    where
        D: PathFromLevelFolder,
    {
        let region = region_of(pos);
        let path = D::file_path(folder, &R::file_name(region));
        self.entry(region, path).queue_deletion(pos);
    }

    /// Lets the next write take the deletions. One that a newer copy replaced is not there.
    fn release_deletions(&self, positions: &[Vector2<i32>]) {
        for pos in positions {
            if let Some(entry) = self.waiting_entry(*pos) {
                entry.release(*pos, |content| matches!(content, Content::Deleted));
            }
        }
    }

    /// Drops a copy that [`Self::queue_held`] queued, after a newer one of the same chunk.
    fn drop_held(&self, pos: Vector2<i32>, copy: &Arc<D>) {
        if let Some(entry) = self.waiting_entry(pos) {
            entry.drop_held(pos, copy);
        }
    }

    /// Writes what waits for the regions of `positions`, or for each region with `all`. The files
    /// are on the disk when it returns. A region that fails does not stop the others.
    async fn sync_regions(
        &self,
        positions: &[Vector2<i32>],
        all: bool,
    ) -> Result<(), ChunkWritingError> {
        let regions: rustc_hash::FxHashSet<_> = positions.iter().copied().map(region_of).collect();
        let mut entries = self.entries();
        entries.retain(|entry| all || regions.contains(&entry.region));
        // The first error stays the same while the same files do not write.
        entries.sort_unstable_by_key(|entry| (entry.region.x, entry.region.y));
        let saves = entries
            .iter()
            .map(|entry| entry.save_pending(self.config.clone()));
        let saved = join_all(saves).await;
        run_io(move || {
            // Each entry flushes, also after an error.
            let flushes = entries.iter().zip(&saved).map(|(entry, saved)| {
                let flushed = entry.flush(true, false);
                if saved.is_ok() && flushed.is_ok() {
                    entry.logged().region = None;
                }
                flushed
            });
            let flushed = flushes.fold(Ok(()), std::io::Result::and);
            let saved = saved.into_iter().find(Result::is_err);
            saved
                .unwrap_or(Ok(()))
                .and(flushed.map_err(ChunkWritingError::IoError))
        })
        .await
        .unwrap_or_else(|err| Err(ChunkWritingError::IoError(std::io::Error::other(err))))
    }

    async fn flush_entries(
        &self,
        mut entries: Vec<Arc<RegionEntry<R, D>>>,
        sync: bool,
    ) -> Vec<Arc<RegionEntry<R, D>>> {
        if entries.is_empty() {
            return entries;
        }
        run_io(move || {
            entries.retain(|entry| match entry.flush(sync, !sync) {
                Ok(()) => sync,
                Err(err) => {
                    entry.log_region_error(format!("its changes are not on the disk: {err}"));
                    false
                }
            });
            entries
        })
        .await
        .unwrap_or_else(|_| {
            error!("Region flush task failed");
            Vec::new()
        })
    }
}

impl<R, D> FileIO for ChunkFileManager<R, D>
where
    R: RegionFile,
    D: SingleChunkDataSerializer + PathFromLevelFolder,
{
    type Data = Arc<D>;

    async fn fetch_chunks<'a>(
        &'a self,
        folder: &'a LevelFolder,
        chunk_coords: &'a [Vector2<i32>],
        stream: mpsc::Sender<LoadedData<Self::Data, ChunkReadingError>>,
    ) {
        let mut regions_chunks: FxHashMap<Vector2<i32>, Vec<Vector2<i32>>> = FxHashMap::default();
        for at in chunk_coords {
            regions_chunks.entry(region_of(*at)).or_default().push(*at);
        }

        let region_tasks = regions_chunks.into_iter().map(|(region, chunks)| {
            let stream = stream.clone();
            async move {
                let path = D::file_path(folder, &R::file_name(region));
                let entry = self.entry(region, path.clone());
                let save = entry.save_lock.lock().await;
                let mut disk_chunks = chunks;
                for loaded in entry.read_pending(&mut disk_chunks).await {
                    if stream.send(loaded).await.is_err() {
                        return;
                    }
                }
                if disk_chunks.is_empty() {
                    return;
                }
                if let Err(err) = entry.open().await {
                    entry.log_region_error(format!("it does not open: {err}"));
                    for pos in disk_chunks {
                        let err = match &err {
                            ChunkReadingError::UnsupportedRegion(why) => {
                                ChunkReadingError::UnsupportedRegion(why.clone())
                            }
                            _ => ChunkReadingError::IoError(std::io::Error::other(
                                "region file could not be opened",
                            )),
                        };
                        if stream.send(LoadedData::Error((pos, err))).await.is_err() {
                            return;
                        }
                    }
                    return;
                }

                let read_entry = entry.clone();
                let positions = disk_chunks.clone();
                let read = run_io(move || {
                    let state = read_entry.state()?;
                    let state = state
                        .read()
                        .unwrap_or_else(std::sync::PoisonError::into_inner);
                    let read = |pos| {
                        let index = region_chunk_index(pos);
                        Stored {
                            pos,
                            raw: state.file.read_chunk(index),
                            hash: read_entry.hashes[index].load(Ordering::Relaxed),
                        }
                    };
                    Some(disk_chunks.into_iter().map(read).collect::<Vec<_>>())
                })
                .await;
                drop(save);
                let Ok(Some(raw_chunks)) = read else {
                    error!("Region read task failed for {}", path.display());
                    for pos in positions {
                        let err = std::io::Error::other("the read of the region file failed");
                        let answer = LoadedData::Error((pos, ChunkReadingError::IoError(err)));
                        if stream.send(answer).await.is_err() {
                            return;
                        }
                    }
                    return;
                };

                let (tx, mut rx) = mpsc::channel(raw_chunks.len().max(1));
                let decode_entry = entry.clone();
                rayon::spawn(move || {
                    raw_chunks.into_par_iter().for_each(|stored| {
                        let _ = tx.blocking_send(decode_entry.catch_decode(stored));
                    });
                });

                let mut unread = Vec::new();
                while let Some(decoded) = rx.recv().await {
                    let answer = match decoded {
                        Ok(answer) => answer,
                        Err(chunk) => {
                            unread.push(chunk);
                            continue;
                        }
                    };
                    if stream.send(answer).await.is_err() {
                        return;
                    }
                }
                if !unread.is_empty() {
                    // The caller goes on with the next chunks while the copies are made. The
                    // stream stays open until each chunk has its answer.
                    tokio::spawn(entry.answer_unread(unread, stream));
                }
            }
        });

        join_all(region_tasks).await;
    }

    async fn save_chunks<'a>(
        &'a self,
        folder: &'a LevelFolder,
        chunks_data: Vec<(Vector2<i32>, Self::Data)>,
    ) -> Result<(), ChunkWritingError> {
        let mut entries = FxHashMap::default();
        for (pos, chunk) in chunks_data {
            if chunk.is_dirty() {
                let region = region_of(pos);
                let entry = entries.entry(region).or_insert_with(|| {
                    self.entry(region, D::file_path(folder, &R::file_name(region)))
                });
                entry.queue(pos, chunk, false);
            }
        }

        let results = join_all(
            entries
                .values()
                .map(|entry| entry.save_pending(self.config.clone())),
        )
        .await;
        results.into_iter().find(Result::is_err).unwrap_or(Ok(()))
    }

    /// Writes the bytes that a save encoded. A chunk that waits for its save keeps its place: its
    /// state can be newer than the other files of that save.
    async fn flush_due(&self) {
        self.flush_entries(self.entries(), false).await;
        let flushed = self.flush_entries(self.eviction_candidates(), true).await;
        self.close_flushed(flushed);
    }

    async fn flush_all(&self) {
        let entries = self.entries();
        for state in entries.iter().filter_map(|entry| entry.state()) {
            state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .file
                .guard()
                .retry_now();
        }
        join_all(entries.iter().map(|entry| async {
            match entry.save_pending(self.config.clone()).await {
                Ok(()) => entry.logged().region = None,
                Err(err) => entry.log_region_error(format!("its chunks wait for a save: {err}")),
            }
        }))
        .await;
        let flushed = self.flush_entries(entries, true).await;
        self.close_flushed(flushed);
    }

    async fn is_chunk_generated(&self, folder: &LevelFolder, coord: Vector2<i32>) -> bool {
        let region = region_of(coord);
        let index = region_chunk_index(coord);
        let path = D::file_path(folder, &R::file_name(region));

        let cached = self
            .regions
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&region)
            .cloned();

        let entry = if let Some(entry) = cached {
            if let Some(is_generated) = entry.waits_as_generated(index) {
                return is_generated;
            }
            if entry.state().is_none() && !path.exists() {
                return false;
            }
            entry
        } else {
            if !path.exists() {
                return false;
            }
            self.entry(region, path)
        };

        let _save = entry.save_lock.lock().await;
        if let Some(is_generated) = entry.waits_as_generated(index) {
            return is_generated;
        }
        if entry.open().await.is_err() {
            return false;
        }
        entry.state().is_some_and(|state| {
            state
                .read()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .file
                .has_chunk(index)
        })
    }
}

pub enum LevelFileIO<D> {
    Linear(ChunkFileManager<LinearV2File, D>),
    Anvil(ChunkFileManager<AnvilRegion, D>),
    Pump(ChunkFileManager<PumpFile, D>),
}

impl<D: SingleChunkDataSerializer> LevelFileIO<D> {
    pub(crate) fn queue_held(&self, folder: &LevelFolder, chunks: &[(Vector2<i32>, Arc<D>)])
    where
        D: PathFromLevelFolder,
    {
        match self {
            Self::Linear(io) => io.queue_held(folder, chunks),
            Self::Anvil(io) => io.queue_held(folder, chunks),
            Self::Pump(io) => io.queue_held(folder, chunks),
        }
    }

    pub(crate) fn release(&self, chunks: &[(Vector2<i32>, Arc<D>)]) {
        match self {
            Self::Linear(io) => io.release(chunks),
            Self::Anvil(io) => io.release(chunks),
            Self::Pump(io) => io.release(chunks),
        }
    }

    pub(crate) fn queue_deletion(&self, folder: &LevelFolder, pos: Vector2<i32>)
    where
        D: PathFromLevelFolder,
    {
        match self {
            Self::Linear(io) => io.queue_deletion(folder, pos),
            Self::Anvil(io) => io.queue_deletion(folder, pos),
            Self::Pump(io) => io.queue_deletion(folder, pos),
        }
    }

    pub(crate) fn release_deletions(&self, positions: &[Vector2<i32>]) {
        match self {
            Self::Linear(io) => io.release_deletions(positions),
            Self::Anvil(io) => io.release_deletions(positions),
            Self::Pump(io) => io.release_deletions(positions),
        }
    }

    pub(crate) fn drop_held(&self, pos: Vector2<i32>, copy: &Arc<D>) {
        match self {
            Self::Linear(io) => io.drop_held(pos, copy),
            Self::Anvil(io) => io.drop_held(pos, copy),
            Self::Pump(io) => io.drop_held(pos, copy),
        }
    }

    pub(crate) async fn sync_regions(
        &self,
        positions: &[Vector2<i32>],
        all: bool,
    ) -> Result<(), ChunkWritingError> {
        match self {
            Self::Linear(io) => io.sync_regions(positions, all).await,
            Self::Anvil(io) => io.sync_regions(positions, all).await,
            Self::Pump(io) => io.sync_regions(positions, all).await,
        }
    }
}

impl<D> FileIO for LevelFileIO<D>
where
    D: SingleChunkDataSerializer + PathFromLevelFolder,
{
    type Data = Arc<D>;

    async fn fetch_chunks<'a>(
        &'a self,
        folder: &'a LevelFolder,
        chunk_coords: &'a [Vector2<i32>],
        stream: mpsc::Sender<LoadedData<Self::Data, ChunkReadingError>>,
    ) {
        match self {
            Self::Linear(io) => io.fetch_chunks(folder, chunk_coords, stream).await,
            Self::Anvil(io) => io.fetch_chunks(folder, chunk_coords, stream).await,
            Self::Pump(io) => io.fetch_chunks(folder, chunk_coords, stream).await,
        }
    }

    async fn save_chunks<'a>(
        &'a self,
        folder: &'a LevelFolder,
        chunks_data: Vec<(Vector2<i32>, Self::Data)>,
    ) -> Result<(), ChunkWritingError> {
        match self {
            Self::Linear(io) => io.save_chunks(folder, chunks_data).await,
            Self::Anvil(io) => io.save_chunks(folder, chunks_data).await,
            Self::Pump(io) => io.save_chunks(folder, chunks_data).await,
        }
    }

    async fn flush_due(&self) {
        match self {
            Self::Linear(io) => io.flush_due().await,
            Self::Anvil(io) => io.flush_due().await,
            Self::Pump(io) => io.flush_due().await,
        }
    }

    async fn flush_all(&self) {
        match self {
            Self::Linear(io) => io.flush_all().await,
            Self::Anvil(io) => io.flush_all().await,
            Self::Pump(io) => io.flush_all().await,
        }
    }

    async fn is_chunk_generated(&self, folder: &LevelFolder, coord: Vector2<i32>) -> bool {
        match self {
            Self::Linear(io) => io.is_chunk_generated(folder, coord).await,
            Self::Anvil(io) => io.is_chunk_generated(folder, coord).await,
            Self::Pump(io) => io.is_chunk_generated(folder, coord).await,
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::{ChunkEntityData, ChunkSerializingError, io::Dirtiable};
    use bytes::Bytes;
    use pumpkin_config::chunk::AnvilChunkConfig;
    use std::{path::Path, sync::atomic::AtomicBool};

    fn folder(root: &Path) -> LevelFolder {
        LevelFolder {
            root_folder: root.into(),
            dim_folder: root.into(),
            region_folder: root.join("region"),
            entities_folder: root.join("entities"),
            poi_folder: root.join("poi"),
        }
    }

    fn entity_chunk(x: i32) -> ChunkEntityData {
        let chunk = ChunkEntityData::new(Vector2::new(x, 0), Vec::new());
        chunk.mark_dirty(true);
        chunk
    }

    struct FallibleChunk {
        chunk: ChunkEntityData,
        /// Saved instead of the chunk.
        bytes: Option<Bytes>,
        fail: AtomicBool,
    }

    impl FallibleChunk {
        fn new(x: i32, fail: bool) -> Self {
            let chunk = entity_chunk(x);
            Self {
                // Reuse identical bytes across retries regardless of NBT compound key order.
                bytes: Some(chunk.to_bytes().unwrap()),
                chunk,
                fail: AtomicBool::new(fail),
            }
        }
    }

    impl Dirtiable for FallibleChunk {
        fn is_dirty(&self) -> bool {
            self.chunk.is_dirty()
        }

        fn mark_dirty(&self, flag: bool) {
            self.chunk.mark_dirty(flag);
        }
    }

    impl PathFromLevelFolder for FallibleChunk {
        fn file_path(folder: &LevelFolder, file_name: &str) -> PathBuf {
            ChunkEntityData::file_path(folder, file_name)
        }
    }

    impl SingleChunkDataSerializer for FallibleChunk {
        fn to_bytes(&self) -> Result<Bytes, ChunkSerializingError> {
            if self.fail.load(Ordering::Relaxed) {
                return Err(ChunkSerializingError::ErrorSerializingChunk(
                    pumpkin_nbt::Error::SerdeError("serialization failed".into()),
                ));
            }
            self.bytes.clone().map_or_else(|| self.chunk.to_bytes(), Ok)
        }

        fn from_bytes(bytes: &Bytes, pos: Vector2<i32>) -> Result<Self, ChunkReadingError> {
            Ok(Self {
                chunk: ChunkEntityData::from_bytes(bytes, pos)?,
                bytes: Some(bytes.clone()),
                fail: AtomicBool::new(false),
            })
        }

        fn position(&self) -> (i32, i32) {
            self.chunk.position()
        }

        fn write_started(&self) {
            self.chunk.write_started();
        }

        fn write_finished(&self, written: bool) {
            self.chunk.write_finished(written);
        }
    }

    #[tokio::test]
    async fn writes_after_sync_keep_region_open_until_next_sync() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let manager =
            ChunkFileManager::<AnvilRegion, ChunkEntityData>::new(AnvilChunkConfig::default());
        let save = |x| {
            manager.save_chunks(
                &folder,
                vec![(Vector2::new(x, 0), Arc::new(entity_chunk(x)))],
            )
        };

        save(0).await.unwrap();
        let flushed = manager.flush_entries(manager.entries(), true).await;
        save(1).await.unwrap();
        manager.close_flushed(flushed);
        assert_eq!(manager.entries().len(), 1);

        let flushed = manager.flush_entries(manager.entries(), true).await;
        let deleted = Vector2::new(1, 0);
        manager.queue_deletion(&folder, deleted);
        manager.release_deletions(&[deleted]);
        manager.close_flushed(flushed);
        assert_eq!(manager.entries().len(), 1);

        manager.flush_all().await;
        assert!(manager.entries().is_empty());
    }

    #[tokio::test]
    async fn failed_idle_flush_keeps_region_open_for_retry() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let mut manager = ChunkFileManager::<LinearV2File, ChunkEntityData>::new(());
        let pos = Vector2::new(0, 0);
        manager
            .save_chunks(&folder, vec![(pos, Arc::new(entity_chunk(0)))])
            .await
            .unwrap();
        manager.created -= REGION_IDLE_TIMEOUT;
        manager.entries()[0]
            .state()
            .unwrap()
            .write()
            .unwrap()
            .staged_since = Instant::now().checked_sub(LinearV2File::FLUSH_DELAY);

        let path = folder.entities_folder.join(LinearV2File::file_name(pos));
        let blocked = path.with_extension("tmp");
        std::fs::create_dir_all(&blocked).unwrap();
        manager.flush_due().await;
        assert_eq!(manager.entries().len(), 1);
        assert!(!path.exists());

        std::fs::remove_dir(blocked).unwrap();
        manager.flush_due().await;
        assert!(manager.entries().is_empty());
        assert!(LinearV2File::open(&path, pos).unwrap().has_chunk(0));
    }

    /// The flush of each second finds a region that does not write again and again. The region
    /// remembers its error until a save has written it, so the log has it once.
    #[tokio::test]
    async fn a_region_that_does_not_write_keeps_its_error() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let manager = ChunkFileManager::<LinearV2File, ChunkEntityData>::new(());
        let pos = Vector2::new(0, 0);
        let chunks = vec![(pos, Arc::new(entity_chunk(0)))];
        manager.save_chunks(&folder, chunks).await.unwrap();
        let entry = manager.entries().remove(0);
        let since = Instant::now().checked_sub(LinearV2File::FLUSH_DELAY);
        entry.state().unwrap().write().unwrap().staged_since = since;
        let path = folder.entities_folder.join(LinearV2File::file_name(pos));
        let blocked = path.with_extension("tmp");
        std::fs::create_dir_all(&blocked).unwrap();

        let logged = || entry.logged().region.clone();
        manager.flush_due().await;
        let first = logged();
        assert!(first.is_some());
        for _ in 0..2 {
            assert!(manager.sync_regions(&[], true).await.is_err());
            assert_eq!(logged(), first);
            manager.flush_due().await;
            assert_eq!(logged(), first);
        }

        std::fs::remove_dir(blocked).unwrap();
        manager.sync_regions(&[], true).await.unwrap();
        assert_eq!(logged(), None);
        assert!(LinearV2File::open(&path, pos).unwrap().has_chunk(0));
    }

    #[tokio::test]
    async fn retry_flushes_unchanged_staged_chunks() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let manager =
            ChunkFileManager::<AnvilRegion, FallibleChunk>::new(AnvilChunkConfig::default());
        let pos = Vector2::new(0, 0);
        let path = folder.entities_folder.join(AnvilRegion::file_name(pos));
        // Block file creation after open so only the flush fails.
        manager.entry(pos, path.clone()).open().await.unwrap();
        std::fs::create_dir_all(&path).unwrap();
        let chunk = Arc::new(FallibleChunk::new(0, false));
        let save = || manager.save_chunks(&folder, vec![(pos, chunk.clone())]);
        assert!(save().await.is_err());
        assert!(chunk.is_dirty());
        assert!(save().await.is_err());

        std::fs::remove_dir(&path).unwrap();
        save().await.unwrap();
        assert!(!chunk.is_dirty());
        let reopened = AnvilRegion::open(&path, pos).unwrap();
        let nbt = AnvilRegion::decode_chunk(reopened.read_chunk(0).unwrap().unwrap()).unwrap();
        assert_eq!(Some(nbt), chunk.bytes);
    }

    #[tokio::test]
    async fn failed_region_open_retries_unloaded_chunks() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let entities = &folder.entities_folder;
        std::fs::write(entities, b"not a directory").unwrap();
        let manager =
            ChunkFileManager::<AnvilRegion, ChunkEntityData>::new(AnvilChunkConfig::default());
        let chunk = Arc::new(entity_chunk(0));
        let mut entity = pumpkin_nbt::compound::NbtCompound::new();
        entity.put_string("id", "minecraft:item".into());
        entity.put_int("Age", 123);
        chunk.data.lock().unwrap().push(entity.clone());
        assert!(
            manager
                .save_chunks(&folder, vec![(Vector2::new(0, 0), chunk.clone())])
                .await
                .is_err()
        );
        assert!(chunk.is_dirty());
        drop(chunk);
        std::fs::remove_file(entities).unwrap();
        std::fs::create_dir(entities).unwrap();
        let (tx, mut rx) = mpsc::channel(1);
        manager
            .fetch_chunks(&folder, &[Vector2::new(0, 0)], tx)
            .await;
        let Some(LoadedData::Loaded(chunk)) = rx.recv().await else {
            panic!("pending chunk was not returned");
        };
        assert_eq!(
            std::mem::take(&mut *chunk.data.lock().unwrap()),
            vec![entity.clone()]
        );
        drop(chunk);
        manager.flush_all().await;

        let reopened = AnvilRegion::open(&entities.join("r.0.0.mca"), Vector2::new(0, 0)).unwrap();
        let nbt = AnvilRegion::decode_chunk(reopened.read_chunk(0).unwrap().unwrap()).unwrap();
        let chunk = ChunkEntityData::from_bytes(&nbt, Vector2::new(0, 0)).unwrap();
        assert_eq!(*chunk.data.lock().unwrap(), vec![entity]);
    }

    #[tokio::test]
    async fn serialization_failure_preserves_the_rest_of_the_batch() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let manager =
            ChunkFileManager::<AnvilRegion, FallibleChunk>::new(AnvilChunkConfig::default());
        let chunks = [false, true].map(|fail| Arc::new(FallibleChunk::new(i32::from(fail), fail)));
        assert!(
            manager
                .save_chunks(
                    &folder,
                    chunks
                        .iter()
                        .enumerate()
                        .map(|(index, chunk)| (Vector2::new(index as i32, 0), chunk.clone()))
                        .collect(),
                )
                .await
                .is_err()
        );
        let path = folder.entities_folder.join("r.0.0.mca");
        let region = AnvilRegion::open(&path, Vector2::new(0, 0)).unwrap();
        assert!(region.read_chunk(0).unwrap().is_some());
        assert!(chunks[1].is_dirty());
        chunks[1].fail.store(false, Ordering::Relaxed);
        drop(chunks);
        manager.flush_all().await;
        let region = AnvilRegion::open(&path, Vector2::new(0, 0)).unwrap();
        assert!(region.read_chunk(1).unwrap().is_some());
    }

    /// An empty write counts only when it reached the file: a write that fails leaves what the
    /// chunk knows about its file as it was.
    #[tokio::test]
    async fn a_chunk_knows_what_its_file_holds() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let manager =
            ChunkFileManager::<AnvilRegion, FallibleChunk>::new(AnvilChunkConfig::default());
        let pos = Vector2::new(0, 0);
        let uuid = uuid::Uuid::new_v4();
        let mut record = pumpkin_nbt::compound::NbtCompound::new();
        record.put_string("id", "minecraft:cow".into());
        record.put_uuid("UUID", uuid);
        let mut vehicle = pumpkin_nbt::compound::NbtCompound::new();
        vehicle.put_list(
            "Passengers",
            vec![pumpkin_nbt::tag::NbtTag::Compound(record)],
        );
        let chunk = Arc::new(FallibleChunk {
            chunk: entity_chunk(0),
            bytes: None,
            fail: AtomicBool::new(false),
        });
        let mut seen = Vec::new();
        for (records, fail) in [
            (vec![vehicle.clone()], true),
            (vec![vehicle], false),
            (Vec::new(), true),
            (Vec::new(), false),
        ] {
            *chunk.chunk.data.lock().unwrap() = records;
            chunk.mark_dirty(true);
            chunk.fail.store(fail, Ordering::Relaxed);
            let saved = manager
                .save_chunks(&folder, vec![(pos, chunk.clone())])
                .await
                .is_ok();
            let stored = &chunk.chunk.stored;
            assert!(!stored.is_writing());
            assert_eq!(stored.is_empty(), !stored.uuids().contains(&uuid));
            seen.push((saved, stored.is_empty(), chunk.is_dirty()));
        }
        assert_eq!(
            seen,
            [
                (false, true, true),
                (true, false, false),
                (false, false, true),
                (true, true, false)
            ],
            "(saved, the file is empty, dirty)"
        );
    }

    /// Saves one record, loads the chunk again, then saves it empty, and returns what each chunk
    /// knows about its file: `(empty, holds the entity)`.
    async fn stored_steps<R: RegionFile>(config: R::Config) -> Vec<(bool, bool)> {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let manager = ChunkFileManager::<R, ChunkEntityData>::new(config);
        let pos = Vector2::new(0, 0);
        let uuid = uuid::Uuid::new_v4();
        let mut record = pumpkin_nbt::compound::NbtCompound::new();
        record.put_string("id", "minecraft:cow".into());
        record.put_uuid("UUID", uuid);
        let chunk = Arc::new(entity_chunk(0));
        let seen = |chunk: &ChunkEntityData| {
            (
                chunk.stored.is_empty(),
                chunk.stored.uuids().contains(&uuid),
            )
        };
        let mut steps = vec![seen(&chunk)];
        chunk.data.lock().unwrap().push(record);
        manager
            .save_chunks(&folder, vec![(pos, chunk.clone())])
            .await
            .unwrap();
        steps.push(seen(&chunk));
        let (tx, mut rx) = mpsc::channel(1);
        manager.fetch_chunks(&folder, &[pos], tx).await;
        let Some(LoadedData::Loaded(loaded)) = rx.recv().await else {
            panic!("the chunk did not load");
        };
        steps.push(seen(&loaded));
        loaded.data.lock().unwrap().clear();
        loaded.mark_dirty(true);
        manager
            .save_chunks(&folder, vec![(pos, loaded.clone())])
            .await
            .unwrap();
        steps.push(seen(&loaded));
        steps
    }

    #[tokio::test]
    async fn each_format_tells_the_chunk_what_its_file_holds() {
        let expected = [(true, false), (false, true), (false, true), (true, false)];
        let anvil = stored_steps::<AnvilRegion>(AnvilChunkConfig::default()).await;
        assert_eq!(anvil, expected);
        assert_eq!(stored_steps::<PumpFile>(()).await, expected);
        assert_eq!(stored_steps::<LinearV2File>(()).await, expected);
    }

    #[tokio::test]
    async fn chunk_generated_and_deleted_across_lifecycle() {
        let dir = tempfile::TempDir::new().unwrap();
        let folder = folder(dir.path());
        let manager =
            ChunkFileManager::<AnvilRegion, ChunkEntityData>::new(AnvilChunkConfig::default());
        let pos = Vector2::new(3, 5);
        let other_pos = Vector2::new(4, 5);

        assert!(!manager.is_chunk_generated(&folder, pos).await);
        assert!(!folder.entities_folder.join("r.0.0.mca").exists());

        let chunk = Arc::new(ChunkEntityData::new(pos, Vec::new()));
        chunk.mark_dirty(true);
        manager
            .save_chunks(&folder, vec![(pos, chunk)])
            .await
            .unwrap();

        assert!(manager.is_chunk_generated(&folder, pos).await);
        assert!(!manager.is_chunk_generated(&folder, other_pos).await);

        let is_in_file = || {
            let path = folder.entities_folder.join("r.0.0.mca");
            let reopened = AnvilRegion::open(&path, Vector2::new(0, 0)).unwrap();
            reopened.has_chunk(region_chunk_index(pos))
        };
        // The deletion waits for the save that it belongs to.
        manager.queue_deletion(&folder, pos);
        manager.sync_regions(&[pos], true).await.unwrap();
        assert!(!manager.is_chunk_generated(&folder, pos).await);
        assert!(is_in_file());
        let (answers, mut loaded) = mpsc::channel(1);
        manager.fetch_chunks(&folder, &[pos], answers).await;
        assert!(matches!(loaded.recv().await, Some(LoadedData::Missing(_))));

        manager.release_deletions(&[pos]);
        manager.sync_regions(&[pos], true).await.unwrap();
        assert!(!manager.is_chunk_generated(&folder, pos).await);
        assert!(!is_in_file());
    }
}
