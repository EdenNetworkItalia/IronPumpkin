//! The terrain of a save. The copies of the changed chunks are taken at one moment, and the region
//! files get them later. The chunks that unload between two saves wait here for the next one.

use std::panic::{AssertUnwindSafe, catch_unwind};

use super::{
    Arc, ChunkSaver, ChunkStatus, Dirtiable, FileIO, FxHashMap, Level, Mutex, SyncChunk, Vector2,
    error, run_cpu,
};
use crate::chunk::{ChunkData, ChunkWritingError};
use rayon::prelude::*;
use rustc_hash::FxHashSet;
use std::collections::hash_map::Entry;

/// The newest copy of each chunk that waits for a save.
pub(super) type WaitingTerrain = Mutex<FxHashMap<Vector2<i32>, SyncChunk>>;

/// The chunks to delete with the next save.
pub(super) type DeletedChunks = Mutex<FxHashSet<Vector2<i32>>>;

/// The chunk copies of one save, for [`Level::write_terrain`]. A save that ends without the write,
/// as after a panic, leaves them to the next save.
#[derive(Default)]
pub struct QueuedTerrain {
    copies: Vec<(Vector2<i32>, SyncChunk)>,
    deleted: Vec<Vector2<i32>>,
    level: Option<(Arc<ChunkSaver>, Arc<WaitingTerrain>, Arc<DeletedChunks>)>,
    /// How many chunks panicked. They stay marked for the next save.
    failed: usize,
}

impl QueuedTerrain {
    /// The copied chunks.
    pub fn positions(&self) -> impl Iterator<Item = Vector2<i32>> {
        self.copies.iter().map(|(pos, _)| *pos)
    }
}

impl Drop for QueuedTerrain {
    fn drop(&mut self) {
        let Some((saver, waiting, deleted)) = &self.level else {
            return;
        };
        lock(deleted).extend(self.deleted.drain(..));
        if self.copies.is_empty() {
            return;
        }
        let mut waiting = lock(waiting);
        for (pos, copy) in self.copies.drain(..) {
            // The chunk can have unloaded again since.
            match waiting.entry(pos) {
                Entry::Occupied(_) => saver.drop_held(pos, &copy),
                Entry::Vacant(place) => {
                    place.insert(copy);
                }
            }
        }
    }
}

fn lock<T>(waiting: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    waiting
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

impl Level {
    fn lock_waiting(&self) -> std::sync::MutexGuard<'_, FxHashMap<Vector2<i32>, SyncChunk>> {
        lock(&self.waiting_terrain)
    }

    /// How many copies of unloaded chunks and how many deletions wait for the next save.
    pub fn waiting_chunks(&self) -> usize {
        self.lock_waiting().len() + lock(&self.deleted_chunks).len()
    }

    /// Whether a chunk that is not loaded, or its entities, exist after the writes that wait.
    pub async fn is_chunk_stored(&self, pos: Vector2<i32>) -> bool {
        let folder = &self.level_folder;
        self.chunk_saver.is_chunk_generated(folder, pos).await
            || self.entity_saver.is_chunk_generated(folder, pos).await
    }

    /// Deletes an unloaded chunk and its entities. A load finds them missing at once, and the files
    /// change with the next save. `false` when the chunk or an entity of it is still live. No save
    /// may run: it owns copies of the chunk.
    pub fn delete_chunk(&self, pos: Vector2<i32>) -> bool {
        if self.is_chunk_loaded(&pos) || !self.evict_entity_chunk(pos, true) {
            return false;
        }
        self.lock_waiting().remove(&pos);
        self.chunk_saver.queue_deletion(&self.level_folder, pos);
        self.entity_saver.queue_deletion(&self.level_folder, pos);
        lock(&self.deleted_chunks).insert(pos);
        true
    }

    /// The copy of a chunk with changes, and its live block entities in it. `Err` after a panic: the
    /// code of a mod writes attachments.
    fn copy_changed(&self, chunk: &ChunkData, unloading: bool) -> Result<Option<SyncChunk>, ()> {
        let hook = self.chunk_save_hook();
        catch_unwind(AssertUnwindSafe(|| {
            let changed = hook.as_ref().map_or_else(
                || chunk.take_dirty(),
                |hook| hook.before_chunk_save(chunk, unloading),
            );
            changed.then(|| Arc::new(chunk.copy_for_save()))
        }))
        .map_err(|_| {
            chunk.mark_dirty(true);
            error!("Chunk ({}, {}) panicked in its save", chunk.x, chunk.z);
        })
    }

    /// Unloads a full chunk: `unpublish` takes it out of the loaded chunks, and its changes wait for
    /// the next save. A save finds the chunk in one of both places, and a load reads the newest copy.
    pub(crate) fn park_unloaded(&self, chunk: &SyncChunk, unpublish: impl FnOnce()) {
        let mut waiting = self.lock_waiting();
        unpublish();
        // The chunk itself waits after a panic: its write is tried again.
        let copy = self
            .copy_changed(chunk, true)
            .unwrap_or_else(|()| Some(chunk.clone()));
        if let Some(copy) = copy {
            self.park(&mut waiting, vec![(Vector2::new(chunk.x, chunk.z), copy)]);
        }
    }

    /// The chunks of an unfinished generation wait for the next save too.
    pub(crate) fn park_generated(&self, chunks: Vec<(Vector2<i32>, SyncChunk)>) {
        self.park(&mut self.lock_waiting(), chunks);
    }

    /// The next save writes the newest copy of a chunk only, so an older one that waits for it goes.
    fn park(
        &self,
        waiting: &mut FxHashMap<Vector2<i32>, SyncChunk>,
        chunks: Vec<(Vector2<i32>, SyncChunk)>,
    ) {
        self.chunk_saver.queue_held(&self.level_folder, &chunks);
        for (pos, chunk) in chunks {
            if let Some(older) = waiting.insert(pos, chunk) {
                self.chunk_saver.drop_held(pos, &older);
            }
        }
    }

    /// Copies those of `chunks` that changed since their last save, and queues the copies with the
    /// ones of the unloaded chunks. From now on a load finds them. The region files get them with
    /// [`Self::write_terrain`]: a save writes other files first. With `parallel` the copies use the
    /// Rayon pool of the caller.
    #[must_use]
    pub fn queue_terrain(&self, chunks: &[SyncChunk], parallel: bool) -> QueuedTerrain {
        // From the copy to the queue, so that the newest copy is the last one there.
        let mut waiting = self.lock_waiting();
        let copy = |chunk: &SyncChunk| self.copy_changed(chunk, false);
        let copied: Vec<_> = if parallel {
            chunks.par_iter().map(copy).collect()
        } else {
            chunks.iter().map(copy).collect()
        };
        let mut failed = 0;
        let mut copies = Vec::new();
        for copied in copied {
            match copied {
                Ok(Some(copy)) => copies.push((Vector2::new(copy.x, copy.z), copy)),
                Ok(None) => {}
                Err(()) => failed += 1,
            }
        }
        self.chunk_saver.queue_held(&self.level_folder, &copies);
        let mut terrain = std::mem::take(&mut *waiting);
        // Its drop takes the lock.
        drop(waiting);
        for (pos, copy) in copies {
            // The chunk loaded again since its unload, and the save writes the newest copy.
            terrain.insert(pos, copy);
        }
        QueuedTerrain {
            copies: terrain.into_iter().collect(),
            deleted: std::mem::take(&mut *lock(&self.deleted_chunks))
                .into_iter()
                .collect(),
            level: Some((
                self.chunk_saver.clone(),
                self.waiting_terrain.clone(),
                self.deleted_chunks.clone(),
            )),
            failed,
        }
    }

    /// Writes the copies of a save to the region files, and what earlier saves could not write. They
    /// are on the disk when it returns.
    pub async fn write_terrain(&self, mut terrain: QueuedTerrain) -> Result<(), ChunkWritingError> {
        let positions: Vec<_> = terrain.positions().collect();
        self.fill_block_biomes(&terrain.copies).await;
        let deleted = std::mem::take(&mut terrain.deleted);
        self.chunk_saver.release_deletions(&deleted);
        self.chunk_saver
            .release(&std::mem::take(&mut terrain.copies));
        self.entity_saver.release_deletions(&deleted);
        let entities = self.entity_saver.sync_regions(&deleted, false).await;
        self.chunk_saver.sync_regions(&positions, true).await?;
        entities?;
        if terrain.failed > 0 {
            let failed = format!("{} chunks panicked in their save", terrain.failed);
            return Err(ChunkWritingError::ChunkSerializingError(failed));
        }
        Ok(())
    }

    /// A full chunk needs its neighbours to compute the block biomes that the Anvil layout stores.
    /// The chunks saved with it may have left `loaded_chunks` already. Generation computes them, so
    /// here they are only missing in a chunk from an older layout, from the pump format, or
    /// generated next to a chunk that failed. If a neighbour is missing, the file asks for them
    /// (`retrogen`) and nothing wrong is stored.
    async fn fill_block_biomes(&self, chunks: &[(Vector2<i32>, SyncChunk)]) {
        if chunks.is_empty() || matches!(*self.chunk_saver, ChunkSaver::Pump(_)) {
            return;
        }
        let saving: FxHashMap<_, _> = chunks.iter().cloned().collect();
        let loaded_chunks = self.loaded_chunks.clone();
        let biome_zoom_seed = self.biome_zoom_seed;
        let filled = run_cpu(move || {
            let loaded = |pos| loaded_chunks.get(&pos).map(|entry| entry.value().clone());
            let neighbour = |pos| saving.get(&pos).cloned().or_else(|| loaded(pos));
            saving
                .par_iter()
                .filter(|(_, chunk)| chunk.status == ChunkStatus::Full)
                .for_each(|(pos, chunk)| {
                    chunk.ensure_exact_block_biomes(neighbour, biome_zoom_seed);
                    // The next copy has them then.
                    if let Some(chunk) = loaded(*pos) {
                        chunk.ensure_exact_block_biomes(neighbour, biome_zoom_seed);
                    }
                });
        })
        .await;
        if let Err(err) = filled {
            error!("Failed to compute the block biomes of saved chunks: {err}");
        }
    }

    pub(super) async fn save_terrain(
        &self,
        chunks: Vec<(Vector2<i32>, SyncChunk)>,
    ) -> Result<(), ChunkWritingError> {
        self.fill_block_biomes(&chunks).await;
        self.chunk_saver
            .save_chunks(&self.level_folder, chunks)
            .await
    }

    /// Writes the chunks at once. Only for tests: a server writes chunks with a whole save.
    pub async fn write_chunks(&self, chunks_to_write: Vec<(Vector2<i32>, SyncChunk)>) {
        if let Err(error) = self.save_terrain(chunks_to_write).await {
            error!("Failed writing Chunk to disk {error}");
        }
    }
}
