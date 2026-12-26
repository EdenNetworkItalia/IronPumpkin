use super::chunk_state::{Chunk, StagedChunkEnum};
use super::generation_cache::Cache;
use super::{ChunkPos, IOLock};
use crate::ProtoChunk;
use crate::chunk::format::LightContainer;
use crate::chunk::io::{Dirtiable, FileIO, LoadedData, TaskFailed, run_cpu};
use crate::chunk::{ChunkParsingError, ChunkReadingError};
use crate::generation::structure::placement::continues_structures;
use crate::generation::structure::start::StructureStart;
use crate::level::{Level, SyncChunk};
use pumpkin_config::lighting::LightingEngineConfig;
use pumpkin_data::{chunk::ChunkStatus, structures::StructureKeys};
use std::collections::hash_map::Entry;
use std::sync::Arc;
use std::sync::atomic::Ordering::Relaxed;
use std::time::{Duration, Instant};
use tracing::{debug, error, warn};

pub enum RecvChunk {
    IO(Chunk),
    MissingCustomBiome(Box<str>),
    Generation(Cache),
    NoiseFailed(
        Cache,
        std::sync::Weak<crate::generation::generator::WorldGenerator>,
    ),
    GenerationFailure {
        pos: ChunkPos,
        stage: StagedChunkEnum,
        error: String,
    },
    /// The answer comes later, after a copy of damaged data.
    WaitsForCopy,
    /// The stored chunk does not load and must stay as it is.
    Refused {
        /// The cause can pass, so a later read can work.
        retry: bool,
    },
}

/// Checks if a chunk needs relighting based on the current lighting configuration
/// Returns true if the chunk has uniform lighting (from full/dark mode) but the server
/// is now running in default mode (which needs proper lighting calculation)
fn needs_relighting(chunk: &crate::chunk::ChunkData, config: LightingEngineConfig) -> bool {
    if config != LightingEngineConfig::Default {
        return false;
    }

    // If the chunk says it's already lit, believe it.
    if chunk.light_populated.load(Relaxed) {
        return false;
    }

    let engine = chunk
        .light_engine
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);

    // Scan for any complex lighting data
    let has_complex_light = engine.sky_light.iter().any(|lc| match lc {
        LightContainer::Full(data) => data.iter().any(|&b| b != 0x00 && b != 0xFF),
        LightContainer::Empty(val) => *val != 0 && *val != 15,
    }) || engine.block_light.iter().any(|lc| match lc {
        LightContainer::Full(data) => data.iter().any(|&b| b != 0x00 && b != 0xFF),
        LightContainer::Empty(val) => *val != 0 && *val != 15,
    });

    // If it has complex light, we don't need to relight.
    !has_complex_light
}

fn load_proto_chunk(chunk: &crate::chunk::ChunkData, level: &Level) -> ProtoChunk {
    ProtoChunk::from_chunk_data(chunk, &level.world_gen.load())
}

/// Rebuilds the stored heightmaps from the blocks. Older builds saved them transposed,
/// and sky light takes `WorldSurface` as the top of each column, so a stale one lets
/// open sky in under roofs.
fn refresh_heightmaps(chunk: &crate::chunk::ChunkData) {
    let rebuilt = chunk.calculate_heightmap();
    let mut stored = chunk
        .heightmap
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if stored.same_columns(&rebuilt, chunk.section.min_y) {
        return;
    }
    *stored = rebuilt;
    drop(stored);
    chunk.mark_dirty(true);
    // The persisted cut height was derived from the stale surface.
    crate::lighting::SkyLightHeightMigration::discard_persisted(chunk);
}

fn process_loaded_chunk(chunk: Arc<crate::chunk::ChunkData>, level: &Level) -> Chunk {
    let fitted = chunk.fitted(level.world_gen.load().dimension());
    let chunk = fitted.map_or(chunk, Arc::new);
    let pos = ChunkPos::new(chunk.x, chunk.z);
    if let Some(cache) = level.world_gen.load().global_structure_cache() {
        for start in chunk.structure_starts() {
            cache.add_saved_start(start);
        }
    }
    if chunk.status == ChunkStatus::Full {
        let needs_relight = needs_relighting(&chunk, level.lighting_config);
        if needs_relight {
            debug!(
                "Chunk {pos:?} has uniform lighting, downgrading to Features stage for relighting"
            );

            // Heightmaps come back rebuilt from the blocks, so the relight starts from the
            // real column tops.
            let mut proto = load_proto_chunk(&chunk, level);

            // Dark, like a freshly generated chunk: the light pass fills the sky above each
            // column top, and anything it does not reach must stay unlit.
            let section_count = proto.light.sky_light.len();
            proto.light.sky_light = (0..section_count)
                .map(|_| LightContainer::new_empty(0))
                .collect();
            proto.light.block_light = (0..section_count)
                .map(|_| LightContainer::new_empty(0))
                .collect();
            proto.stage = StagedChunkEnum::Features;
            Chunk::Proto(Box::new(proto))
        } else {
            refresh_heightmaps(&chunk);
            Chunk::Level(chunk)
        }
    } else {
        let proto = load_proto_chunk(&chunk, level);
        Chunk::Proto(Box::new(proto))
    }
}

/// The answer to the scheduler for a chunk that did not load. As vanilla
/// `ChunkMap.handleChunkLoadFailure`, a broken chunk generates again. The chunk storage has logged
/// it and holds a copy of its data. Each other failure leaves the stored chunk alone.
fn receive_failure(pos: ChunkPos, err: Option<ChunkReadingError>, level: &Level) -> RecvChunk {
    match err {
        Some(ChunkReadingError::ParsingError(ChunkParsingError::MissingCustomBiome(name))) => {
            RecvChunk::MissingCustomBiome(name)
        }
        Some(err) if !err.may_replace() => RecvChunk::Refused {
            retry: err.can_pass(),
        },
        _ => {
            let chunk = ProtoChunk::new(pos.x, pos.y, &level.world_gen.load());
            RecvChunk::IO(Chunk::Proto(Box::new(chunk)))
        }
    }
}

/// The saved starts of the structures that a half generated chunk continues. Their height decides
/// where the pieces go, so the chunk does not go on without an answer for each of them.
struct StartReads {
    chunk: SyncChunk,
    results: tokio::sync::mpsc::Receiver<LoadedData<SyncChunk, ChunkReadingError>>,
    wanted: Vec<(StructureKeys, ChunkPos)>,
    /// The start chunks without an answer.
    waiting: Vec<ChunkPos>,
    /// The start chunks with stored data, which can be broken.
    stored: Vec<ChunkPos>,
    starts: Vec<StructureStart>,
    /// A start chunk is refused, with `true` when a later read can work.
    refused: Option<bool>,
}

impl StartReads {
    /// Reads the start chunks that this run has not loaded. The answers that come after a copy of
    /// damaged data are still open. A generator can panic, so only `run_cpu` asks it.
    async fn begin(chunk: SyncChunk, level: &Arc<Level>) -> Result<Self, TaskFailed> {
        let wanted = if continues_structures(&chunk) {
            let (chunk, level) = (chunk.clone(), level.clone());
            run_cpu(move || {
                let world_gen = level.world_gen.load();
                let cache = world_gen.global_structure_cache();
                cache.map(|cache| cache.unread_starts(&chunk))
            })
            .await?
            .unwrap_or_default()
        } else {
            Vec::new()
        };
        let mut waiting = Vec::new();
        for (_, pos) in &wanted {
            if !waiting.contains(pos) {
                waiting.push(*pos);
            }
        }
        let (send, results) = tokio::sync::mpsc::channel(waiting.len().max(1));
        if !waiting.is_empty() {
            level
                .chunk_saver
                .fetch_chunks(&level.level_folder, &waiting, send)
                .await;
        }
        let mut reads = Self {
            chunk,
            results,
            wanted,
            waiting,
            stored: Vec::new(),
            starts: Vec::new(),
            refused: None,
        };
        while let Ok(data) = reads.results.try_recv() {
            reads.receive(data);
        }
        Ok(reads)
    }

    fn receive(&mut self, data: LoadedData<SyncChunk, ChunkReadingError>) {
        let pos = match data {
            LoadedData::Loaded(chunk) => {
                let pos = ChunkPos::new(chunk.x, chunk.z);
                self.starts.extend(chunk.structure_starts());
                self.stored.push(pos);
                pos
            }
            // No stored data contradicts the start that the generator computes.
            LoadedData::Missing(pos) => pos,
            LoadedData::Error((pos, err)) => {
                if err.may_replace() {
                    self.stored.push(pos);
                } else {
                    self.refuse(err.can_pass());
                }
                pos
            }
        };
        self.waiting.retain(|waiting| *waiting != pos);
    }

    fn refuse(&mut self, retry: bool) {
        self.refused = Some(self.refused.unwrap_or(true) && retry);
    }

    /// The answer to the scheduler for the chunk, once each start chunk has its answer.
    async fn finish(mut self, level: &Arc<Level>) -> Result<RecvChunk, TaskFailed> {
        while !self.waiting.is_empty() {
            if let Some(data) = self.results.recv().await {
                self.receive(data);
            } else {
                self.waiting.clear();
                self.refuse(true);
            }
        }
        if let Some(retry) = self.refused {
            let (x, z) = (self.chunk.x, self.chunk.z);
            debug!("Chunk ({x}, {z}) waits: the start of one of its structures does not read");
            return Ok(RecvChunk::Refused { retry });
        }
        let level = level.clone();
        run_cpu(move || {
            let lost_structures = self.apply(&level);
            let mut chunk = process_loaded_chunk(self.chunk, &level);
            if let Chunk::Proto(proto) = &mut chunk {
                proto.lost_structures = lost_structures;
            }
            RecvChunk::IO(chunk)
        })
        .await
    }

    /// Records the starts, and gives the structures whose stored start is lost.
    fn apply(&mut self, level: &Level) -> Vec<StructureKeys> {
        if self.wanted.is_empty() {
            return Vec::new();
        }
        let world_gen = level.world_gen.load();
        let Some(cache) = world_gen.global_structure_cache() else {
            return Vec::new();
        };
        for start in self.starts.drain(..) {
            cache.add_saved_start(start);
        }
        let mut lost = Vec::new();
        for &(structure, start) in &self.wanted {
            if self.stored.contains(&start) && !cache.has_saved_start(structure, start) {
                error!(
                    "Chunk ({}, {}) generates without its part of minecraft:{}: the saved start in chunk {start:?} is lost",
                    self.chunk.x,
                    self.chunk.z,
                    structure.to_name()
                );
                lost.push(structure);
            }
        }
        lost
    }
}

/// Sends a read chunk to the scheduler. `Err`: the scheduler has stopped.
async fn deliver(
    data: LoadedData<SyncChunk, ChunkReadingError>,
    send: &crossbeam::channel::Sender<(ChunkPos, RecvChunk)>,
    level: &Arc<Level>,
) -> Result<ChunkPos, ()> {
    let (pos, received) = match data {
        LoadedData::Loaded(chunk) => {
            let pos = ChunkPos::new(chunk.x, chunk.z);
            let failed = move |err: TaskFailed| RecvChunk::GenerationFailure {
                pos,
                stage: StagedChunkEnum::Empty,
                error: err.to_string(),
            };
            let received = match StartReads::begin(chunk, level).await {
                Ok(starts) if !starts.waiting.is_empty() => {
                    // As for the chunk itself: no reader waits for a copy.
                    send.send((pos, RecvChunk::WaitsForCopy)).map_err(|_| ())?;
                    let (send, level) = (send.clone(), level.clone());
                    let tasks = level.chunk_system_tasks.clone();
                    tasks.spawn(async move {
                        let received = starts.finish(&level).await.unwrap_or_else(failed);
                        let _ = send.send((pos, received));
                    });
                    return Ok(pos);
                }
                Ok(starts) => starts.finish(level).await.unwrap_or_else(failed),
                Err(err) => failed(err),
            };
            (pos, received)
        }
        LoadedData::Missing(pos) => (pos, receive_failure(pos, None, level)),
        LoadedData::Error((pos, err)) => (pos, receive_failure(pos, Some(err), level)),
    };
    send.send((pos, received)).map(|()| pos).map_err(|_| ())
}

/// Sends the rest of a batch to the scheduler. A chunk without an answer is refused, because the
/// scheduler waits for each chunk of a batch.
async fn deliver_rest(
    mut results: tokio::sync::mpsc::Receiver<LoadedData<SyncChunk, ChunkReadingError>>,
    mut waiting: Vec<ChunkPos>,
    send: crossbeam::channel::Sender<(ChunkPos, RecvChunk)>,
    level: Arc<Level>,
) {
    while let Some(data) = results.recv().await {
        let Ok(pos) = deliver(data, &send, &level).await else {
            return;
        };
        waiting.retain(|waiting| *waiting != pos);
    }
    for pos in waiting {
        error!("The read of chunk {pos:?} gave no result");
        let _ = send.send((pos, RecvChunk::Refused { retry: true }));
    }
}

pub async fn io_read_work(
    recv: Arc<tokio::sync::Mutex<tokio::sync::mpsc::Receiver<Vec<ChunkPos>>>>,
    send: crossbeam::channel::Sender<(ChunkPos, RecvChunk)>,
    level: Arc<Level>,
    lock: IOLock,
) {
    debug!("io read thread start");

    // Cleaner loop and async recv
    loop {
        let batch = {
            let mut lock_rx = recv.lock().await;
            lock_rx.recv().await
        };
        let Some(batch) = batch else {
            break;
        };
        for pos in &batch {
            // Lock handling
            loop {
                let notified = lock.1.notified();
                if !lock
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .contains_key(pos)
                {
                    break;
                }
                notified.await;
            }
        }

        // Room for every chunk: `StartReads::begin` can wait for a region that the fetch task holds
        // while it sends.
        let (t_send, mut t_recv) = tokio::sync::mpsc::channel(batch.len().max(1));

        let mut waiting = batch.clone();
        let level_clone = level.clone();

        let mut fetch_task = tokio::spawn(async move {
            level_clone
                .chunk_saver
                .fetch_chunks(&level_clone.level_folder, &batch, t_send)
                .await;
        });

        // The fetch ends before the copies of damaged data. Another task waits for these: the
        // scheduler blocks when all readers are busy.
        let mut fetched = false;
        while !waiting.is_empty() {
            let data = if fetched {
                t_recv.try_recv().ok()
            } else {
                tokio::select! {
                    biased;
                    data = t_recv.recv() => data,
                    _ = &mut fetch_task => {
                        fetched = true;
                        continue;
                    }
                }
            };
            let Some(data) = data else {
                break;
            };
            let Ok(pos) = deliver(data, &send, &level).await else {
                break;
            };
            waiting.retain(|waiting| *waiting != pos);
        }
        if !waiting.is_empty() {
            for pos in &waiting {
                let _ = send.send((*pos, RecvChunk::WaitsForCopy));
            }
            level.chunk_system_tasks.spawn(deliver_rest(
                t_recv,
                waiting,
                send.clone(),
                level.clone(),
            ));
        }
    }
    debug!("io read thread stop");
}

pub(super) fn release_chunk_writes(lock: &IOLock, positions: impl IntoIterator<Item = ChunkPos>) {
    {
        let mut data = lock
            .0
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for i in positions {
            match data.entry(i) {
                Entry::Occupied(mut entry) => {
                    let rc = entry.get_mut();
                    if *rc <= 1 {
                        entry.remove();
                    } else {
                        *rc -= 1;
                    }
                }
                Entry::Vacant(_) => {
                    warn!(
                        "io_write: attempted to release missing lock entry for {:?}",
                        i
                    );
                }
            }
        }
    }
    lock.1.notify_waiters();
}

/// How often the writer checks for region files with chunks waiting to be written.
const REGION_FLUSH_INTERVAL: Duration = Duration::from_secs(1);

pub async fn io_write_work(
    mut recv: tokio::sync::mpsc::Receiver<Vec<(ChunkPos, Chunk)>>,
    level: Arc<Level>,
    lock: IOLock,
) {
    let mut last_flush = Instant::now();
    loop {
        // Don't check cancel_token here (keep saving chunks)
        let received = tokio::time::timeout(REGION_FLUSH_INTERVAL, recv.recv()).await;
        if last_flush.elapsed() >= REGION_FLUSH_INTERVAL {
            level.flush_due_regions().await;
            last_flush = Instant::now();
        }
        let data = match received {
            Ok(Some(data)) => data,
            Ok(None) => break,
            Err(_) => continue,
        };
        // debug!("io write thread receive chunks size {}", data.len());
        let positions = data.iter().map(|(pos, _)| *pos).collect::<Vec<_>>();
        let level_for_upgrade = level.clone();
        let upgrade_result = run_cpu(move || {
            let mut vec = Vec::with_capacity(data.len());
            for (pos, chunk) in data {
                match chunk {
                    Chunk::Level(chunk) => vec.push((pos, chunk)),
                    Chunk::Proto(chunk) => {
                        let mut temp = Chunk::Proto(chunk);
                        temp.upgrade_to_level_chunk(
                            level_for_upgrade.world_gen.load().dimension(),
                            &level_for_upgrade.lighting_config,
                        );
                        let Chunk::Level(chunk) = temp else { panic!() };
                        vec.push((pos, chunk));
                    }
                }
            }
            vec
        })
        .await;
        let upgrade_failed = match upgrade_result {
            Ok(vec) => {
                if let Err(e) = level.save_terrain(vec).await {
                    error!("Failed to save chunks: {:?}", e);
                }
                false
            }
            Err(_) => true,
        };

        release_chunk_writes(&lock, positions);

        if upgrade_failed {
            error!("Failed to upgrade chunks for saving");
            break;
        }
    }
}

pub fn run_generation(
    pos: ChunkPos,
    mut cache: Cache,
    stage: StagedChunkEnum,
    level: &Level,
) -> RecvChunk {
    let portal = level.world_portal.load_full();
    let Some(portal_ref) = portal.as_deref() else {
        error!("Chunk generation FAILED at {pos:?} ({stage:?}): World portal is not initialized");
        return RecvChunk::GenerationFailure {
            pos,
            stage,
            error: "World portal is not initialized".to_string(),
        };
    };
    // Run generation with panic catching
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        let generator = level.world_gen.load();
        if cache.advance(stage, &generator, portal_ref, &level.lighting_config) {
            RecvChunk::Generation(cache)
        } else {
            RecvChunk::NoiseFailed(cache, Arc::downgrade(&generator))
        }
    }));

    match result {
        Ok(result) => result,
        Err(payload) => {
            let msg = payload
                .downcast_ref::<&str>()
                .copied()
                .or_else(|| {
                    payload
                        .downcast_ref::<String>()
                        .map(std::string::String::as_str)
                })
                .unwrap_or("Unknown panic payload");

            error!("Chunk generation FAILED at {pos:?} ({stage:?}): {msg}");

            RecvChunk::GenerationFailure {
                pos,
                stage,
                error: msg.to_string(),
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::chunk::ChunkData;

    /// The shape the light pass leaves : open sky as one value per section,
    /// a real array only where the surface crosses.
    fn lit_chunk(light_populated: bool) -> ChunkData {
        let chunk = ChunkData::empty(0, 0);
        let count = chunk.section.count;
        chunk.light_populated.store(light_populated, Relaxed);
        let mut light = chunk
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        light.sky_light = (0..count)
            .map(|i| match i {
                5 => LightContainer::new_filled(7),
                i if i < 5 => LightContainer::Empty(0),
                _ => LightContainer::Empty(15),
            })
            .collect();
        light.block_light = (0..count).map(|_| LightContainer::Empty(0)).collect();
        drop(light);
        chunk
    }

    #[test]
    fn a_chunk_that_reports_lit_is_never_relit() {
        assert!(!needs_relighting(
            &lit_chunk(true),
            LightingEngineConfig::Default
        ));
    }

    const MANSION_CHUNK: ChunkPos = ChunkPos::new(3, 4);

    /// A finished chunk with the start of a mansion whose lowest block is at y 71.
    fn mansion_start_chunk() -> ChunkData {
        use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

        let mut piece = NbtCompound::new();
        piece.put_string("id", "minecraft:wmp".to_string());
        piece.put("BB", NbtTag::IntArray(vec![40, 71, 60, 100, 90, 120]));
        let mut start = NbtCompound::new();
        start.put_int("ChunkX", MANSION_CHUNK.x);
        start.put_int("ChunkZ", MANSION_CHUNK.y);
        start.put_list("Children", vec![NbtTag::Compound(piece)]);
        let mut starts = NbtCompound::new();
        starts.put_compound("minecraft:mansion", start);
        let mut chunk = ChunkData::empty(MANSION_CHUNK.x, MANSION_CHUNK.y);
        chunk.status = ChunkStatus::Full;
        chunk.structures.put_compound("starts", starts);
        chunk
    }

    /// A chunk that refers to the mansion.
    fn mansion_part_chunk(status: ChunkStatus) -> ChunkData {
        use crate::generation::structure::start::pack_chunk_pos;
        use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

        let mut references = NbtCompound::new();
        references.put(
            "minecraft:mansion",
            NbtTag::LongArray(vec![pack_chunk_pos(MANSION_CHUNK.x, MANSION_CHUNK.y)]),
        );
        let mut chunk = ChunkData::empty(5, 4);
        chunk.status = status;
        chunk.structures.put_compound("References", references);
        chunk
    }

    /// Every answer to the scheduler for a read of `chunk`.
    async fn answers(level: &Arc<Level>, chunk: ChunkData) -> Vec<RecvChunk> {
        let (send, recv) = crossbeam::channel::unbounded();
        deliver(LoadedData::Loaded(Arc::new(chunk)), &send, level)
            .await
            .expect("the scheduler listens");
        drop(send);
        // Ends when the task that waits for a copy has dropped its sender.
        tokio::task::spawn_blocking(move || recv.iter().map(|(_, answer)| answer).collect())
            .await
            .expect("the answers come")
    }

    async fn save_mansion_start(level: &Level) -> std::path::PathBuf {
        let chunk = Arc::new(mansion_start_chunk());
        chunk.mark_dirty(true);
        level
            .chunk_saver
            .save_chunks(&level.level_folder, vec![(MANSION_CHUNK, chunk)])
            .await
            .expect("the start chunk saves");
        level.chunk_saver.flush_all().await;
        level.level_folder.region_folder.join("r.0.0.mca")
    }

    /// Changes one byte of the stored start chunk: 0 to 3 is its length, 4 its compression type.
    fn break_start_chunk(region: &std::path::Path, offset: usize, byte: u8) {
        let mut bytes = std::fs::read(region).unwrap();
        let index = (MANSION_CHUNK.x + MANSION_CHUNK.y * 32) as usize * 4;
        let sector = u32::from_be_bytes(bytes[index..index + 4].try_into().unwrap()) >> 8;
        bytes[sector as usize * 4096 + offset] = byte;
        std::fs::write(region, bytes).unwrap();
    }

    fn mansion_height(level: &Level) -> Option<i32> {
        let world_gen = level.world_gen.load_full();
        let cache = world_gen.global_structure_cache().expect("a noise world");
        cache.saved_height(StructureKeys::Mansion, MANSION_CHUNK)
    }

    /// A chunk saved between the carvers and the features does not wait for the start chunk of its
    /// mansion, so the load reads the height of the start from disk.
    #[tokio::test]
    async fn a_half_generated_chunk_reads_the_height_of_its_mansion() {
        let (level, _dir) = overworld_level();
        save_mansion_start(&level).await;

        // A finished chunk needs no start.
        answers(&level, mansion_part_chunk(ChunkStatus::Full)).await;
        assert_eq!(mansion_height(&level), None);

        let answers = answers(&level, mansion_part_chunk(ChunkStatus::Terrain)).await;
        let [RecvChunk::IO(Chunk::Proto(chunk))] = &answers[..] else {
            panic!("one answer with the chunk");
        };
        assert!(chunk.lost_structures.is_empty());
        assert_eq!(mansion_height(&level), Some(71));
    }

    /// A start chunk that is not on disk says nothing against the start that the generator computes.
    #[tokio::test]
    async fn a_half_generated_chunk_goes_on_without_a_stored_start_chunk() {
        let (level, _dir) = overworld_level();
        let answers = answers(&level, mansion_part_chunk(ChunkStatus::Terrain)).await;
        let [RecvChunk::IO(Chunk::Proto(chunk))] = &answers[..] else {
            panic!("one answer with the chunk");
        };
        assert!(chunk.lost_structures.is_empty());
    }

    /// The chunk reader serves the whole level, so a panic of the generator must not reach it.
    #[tokio::test]
    async fn a_panic_of_the_generator_does_not_stop_the_reader() {
        use crate::generation::generator::{CustomChunkGenerator, WorldGenerator};
        use crate::generation::structure::placement::GlobalStructureCache;
        use pumpkin_data::dimension::Dimension;

        struct Panics;

        impl CustomChunkGenerator for Panics {
            fn dimension(&self) -> &Dimension {
                &Dimension::OVERWORLD
            }

            fn seed(&self) -> u64 {
                0
            }

            fn global_structure_cache(&self) -> Option<&GlobalStructureCache> {
                std::panic::resume_unwind(Box::new("the generator fails"));
            }
        }

        let (level, _dir) = overworld_level();
        level.set_world_gen(Arc::new(WorldGenerator::Custom(Arc::new(Panics))));
        let answers = answers(&level, mansion_part_chunk(ChunkStatus::Terrain)).await;
        assert!(matches!(
            &answers[..],
            [RecvChunk::GenerationFailure { .. }]
        ));
    }

    /// The reader is free during the copy of the damaged start chunk, and the chunk then generates
    /// without a guess about its part of the mansion.
    #[tokio::test]
    async fn a_half_generated_chunk_does_not_guess_a_damaged_start() {
        let (level, _dir) = overworld_level();
        let region = save_mansion_start(&level).await;
        break_start_chunk(&region, 5, 0);

        let answers = answers(&level, mansion_part_chunk(ChunkStatus::Terrain)).await;
        let [RecvChunk::WaitsForCopy, RecvChunk::IO(Chunk::Proto(chunk))] = &answers[..] else {
            panic!("the chunk comes after the copy");
        };
        assert_eq!(chunk.lost_structures, [StructureKeys::Mansion]);
        assert_eq!(mansion_height(&level), None);
    }

    /// Another server or a later read can give the height, so the chunk stays as it is.
    #[tokio::test]
    async fn a_half_generated_chunk_waits_for_a_start_that_can_still_read() {
        let (level, _dir) = overworld_level();
        let region = save_mansion_start(&level).await;
        break_start_chunk(&region, 4, 100);
        let unknown_format = answers(&level, mansion_part_chunk(ChunkStatus::Terrain)).await;
        assert!(matches!(
            unknown_format.last(),
            Some(RecvChunk::Refused { retry: false })
        ));

        let (level, _dir) = overworld_level();
        std::fs::create_dir_all(level.level_folder.region_folder.join("r.0.0.mca")).unwrap();
        let io_error = answers(&level, mansion_part_chunk(ChunkStatus::Terrain)).await;
        assert!(matches!(
            io_error.last(),
            Some(RecvChunk::Refused { retry: true })
        ));
    }

    const ROOF_Y: i32 = 100;

    fn overworld_level() -> (Arc<Level>, tempfile::TempDir) {
        let dir = tempfile::TempDir::new().expect("temp dir");
        let level = Level::from_root_folder(
            &pumpkin_config::world::LevelConfig::default(),
            dir.path().to_path_buf(),
            42,
            pumpkin_data::dimension::Dimension::OVERWORLD,
        )
        .expect("open test level");
        (level, dir)
    }

    /// A stone roof over empty air, saved with heightmaps that put every column top below
    /// the world, as an older build could leave them.
    fn roofed_chunk_with_stale_heightmaps() -> ChunkData {
        let chunk = ChunkData::empty(0, 0);
        let mut roof = Vec::new();
        for x in 0..16usize {
            for z in 0..16usize {
                roof.push((x, ROOF_Y, z, pumpkin_data::Block::STONE.default_state.id));
            }
        }
        chunk.set_blocks_batch(roof);
        *chunk
            .heightmap
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) =
            crate::chunk::ChunkHeightmaps::default();
        chunk
    }

    /// Both have to hold for the sky under a roof to stay dark: the relight starts unlit,
    /// and it reads the column tops from the blocks, not from the stale heightmaps.
    #[tokio::test]
    async fn a_relit_chunk_stays_dark_under_its_roof() {
        use crate::chunk_system::generation_cache::Cache;
        use crate::lighting::LightEngine;

        let (level, _dir) = overworld_level();
        let chunk = roofed_chunk_with_stale_heightmaps();
        let count = chunk.section.count;
        // Saved fullbright, so the load path decides to relight it.
        let mut light = chunk
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        light.sky_light = (0..count).map(|_| LightContainer::Empty(15)).collect();
        light.block_light = (0..count).map(|_| LightContainer::Empty(0)).collect();
        drop(light);
        let center = process_loaded_chunk(Arc::new(chunk), &level);
        assert!(matches!(center, Chunk::Proto(_)), "the chunk was not relit");

        let world_gen = level.world_gen.load();
        let mut cache = Cache::new(-1, -1, 3);
        let mut center = Some(center);
        for x in -1..=1 {
            for z in -1..=1 {
                if (x, z) == (0, 0) {
                    cache.chunks.push(center.take().expect("one centre"));
                    continue;
                }
                // Roofed too, so no light reaches the centre from the side.
                let mut proto = ProtoChunk::new(x, z, &world_gen);
                for local_x in 0..16 {
                    for local_z in 0..16 {
                        proto.set_block_state(
                            local_x,
                            ROOF_Y,
                            local_z,
                            pumpkin_data::Block::STONE.default_state,
                        );
                    }
                }
                cache.chunks.push(Chunk::Proto(Box::new(proto)));
            }
        }
        LightEngine::new().initialize_light(&mut cache, &LightingEngineConfig::Default, true);

        let Chunk::Proto(lit) = &cache.chunks[4] else {
            panic!("the centre is not a proto chunk");
        };
        let sky = |y: i32| {
            let relative = (y - lit.bottom_y() as i32) as usize;
            lit.light.sky_light[relative / 16].get(8, relative % 16, 8)
        };
        assert_eq!(
            sky(ROOF_Y + 1),
            15,
            "the open sky above the roof stayed dark"
        );
        assert_eq!(sky(ROOF_Y - 1), 0, "sky light got in under the roof");
        assert_eq!(sky(0), 0, "sky light got in under the roof");
    }

    /// A lit chunk is not relit, but its stale heightmaps are still rebuilt, saved, and the
    /// cut height derived from them is dropped.
    #[tokio::test]
    async fn a_lit_chunk_gets_its_stale_heightmaps_rebuilt() {
        use crate::chunk::ChunkHeightmapType;
        use crate::lighting::SkyLightHeightMigration;

        let (level, _dir) = overworld_level();
        let chunk = roofed_chunk_with_stale_heightmaps();
        chunk.light_populated.store(true, Relaxed);
        chunk.mark_dirty(false);
        // A cut height persisted while the heightmaps were stale.
        SkyLightHeightMigration::get(&chunk);
        SkyLightHeightMigration::ensure_persisted(&chunk);
        chunk.sky_light_height_cache.store(0, Relaxed);
        assert!(SkyLightHeightMigration::fast_load_flag(&chunk));

        let Chunk::Level(loaded) = process_loaded_chunk(Arc::new(chunk), &level) else {
            panic!("a lit chunk must stay a level chunk");
        };
        let min_y = loaded.section.min_y;
        assert_eq!(
            loaded
                .heightmap
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(ChunkHeightmapType::WorldSurface, 8, 8, min_y),
            ROOF_Y
        );
        assert!(
            loaded.is_dirty(),
            "the rebuilt heightmaps would never be saved"
        );
        assert!(
            !SkyLightHeightMigration::fast_load_flag(&loaded),
            "the cut height from the stale heightmaps survived"
        );
    }

    /// Vanilla `ChunkStatusTasks.full` builds the level chunk from the proto chunk, and the
    /// proto chunk of a loaded full chunk (`ProtoChunk.unpackTicks`, `ImposterProtoChunk`) keeps
    /// its saved ticks. The relight downgrade has to keep the block and fluid ticks, their
    /// order and the post-processing marks of the chunk.
    #[tokio::test]
    async fn a_relit_chunk_keeps_its_saved_ticks() {
        use crate::chunk::format::anvil::SingleChunkDataSerializer;
        use crate::tick::{ScheduledTick, TickPriority};
        use pumpkin_data::{Block, dimension::Dimension, fluid::Fluid};
        use pumpkin_util::math::position::BlockPos;
        use pumpkin_util::math::vector2::Vector2;

        let (level, _dir) = overworld_level();
        let chunk = ChunkData::empty(0, 0);
        let count = chunk.section.count;
        let mut light = chunk
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        light.sky_light = (0..count).map(|_| LightContainer::Empty(15)).collect();
        light.block_light = (0..count).map(|_| LightContainer::Empty(0)).collect();
        drop(light);
        let lamp = |x, delay| ScheduledTick {
            delay,
            priority: TickPriority::Normal,
            position: BlockPos::new(x, 70, 4),
            value: &Block::REDSTONE_LAMP,
        };
        // Same delay, so the saved order decides which runs first.
        chunk.block_ticks.schedule_tick(&lamp(7, 2), 0, 0);
        chunk.block_ticks.schedule_tick(&lamp(3, 2), 0, 1);
        chunk.block_ticks.schedule_tick(&lamp(5, 6), 0, 2);
        chunk.fluid_ticks.schedule_tick(
            &ScheduledTick {
                delay: 3,
                priority: TickPriority::Normal,
                position: BlockPos::new(1, 71, 4),
                value: &Fluid::WATER,
            },
            0,
            3,
        );
        chunk
            .post_processing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .mark(
                2,
                count,
                crate::chunk::post_processing::PostProcessing::pack(5, 40, 6),
            );

        // Through the chunk file, as a chunk loaded from disk.
        let saved = ChunkData::from_bytes(&chunk.to_bytes().unwrap(), Vector2::new(0, 0)).unwrap();
        let marks_before: Vec<_> = saved
            .post_processing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .positions(0, 0, saved.section.min_y >> 4)
            .collect();
        assert!(!saved.light_populated.load(Relaxed));
        let mut relit = process_loaded_chunk(Arc::new(saved), &level);
        let Chunk::Proto(proto) = &relit else {
            panic!("the chunk was not downgraded for the relight");
        };
        assert_eq!(proto.block_ticks.len(), 3, "the block ticks are gone");
        assert_eq!(proto.fluid_ticks.len(), 1, "the fluid tick is gone");

        relit.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
        let Chunk::Level(full) = relit else {
            panic!("the chunk did not become a level chunk");
        };
        // Both schedulers step once per game tick: the block ticks run on steps 2 and 6, the
        // fluid tick on step 3.
        let mut block_runs = Vec::new();
        let mut fluid_runs = Vec::new();
        for step in 1..=6 {
            let mut due = Vec::new();
            full.block_ticks.due_head(step);
            full.block_ticks.drain_due(step, None, &mut due);
            if !due.is_empty() {
                block_runs.push((
                    step,
                    due.iter().map(|tick| tick.position.0.x).collect::<Vec<_>>(),
                ));
            }
            let mut due = Vec::new();
            full.fluid_ticks.due_head(step);
            full.fluid_ticks.drain_due(step, None, &mut due);
            if !due.is_empty() {
                fluid_runs.push((
                    step,
                    due.iter().map(|tick| tick.position.0.x).collect::<Vec<_>>(),
                ));
            }
        }
        assert_eq!(block_runs, [(2, vec![7, 3]), (6, vec![5])]);
        assert_eq!(fluid_runs, [(3, vec![1])]);
        let marks_after: Vec<_> = full
            .post_processing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .positions(0, 0, full.section.min_y >> 4)
            .collect();
        assert_eq!(marks_after, marks_before);
        assert!(!marks_after.is_empty());
    }

    /// A relight starts dark and computes the light of the dimension only.
    #[tokio::test]
    async fn a_relight_leaves_the_sections_below_the_dimension() {
        use crate::chunk::{ChunkSections, format::anvil::SingleChunkDataSerializer};
        use pumpkin_data::{Block, dimension::Dimension};
        use pumpkin_util::math::vector2::Vector2;

        let (level, _dir) = overworld_level();
        let stone = Block::STONE.default_state.id;
        for light_populated in [true, false] {
            let mut chunk = ChunkData::empty(0, 0);
            chunk.section = ChunkSections::new(28, -128);
            for y in [-100, 70] {
                chunk.set_block_absolute_y(1, y, 1, stone);
            }
            chunk.light_populated.store(light_populated, Relaxed);
            let light = (0..28).map(|_| LightContainer::new_filled(15)).collect();
            chunk.light_engine.lock().unwrap().sky_light = light;

            let mut loaded = process_loaded_chunk(Arc::new(chunk), &level);
            assert_eq!(matches!(loaded, Chunk::Level(_)), light_populated);
            if !light_populated {
                loaded
                    .upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
            }
            let Chunk::Level(full) = loaded else {
                panic!("the chunk did not become a level chunk");
            };
            assert_eq!((full.section.min_y, full.section.count), (-64, 24));
            let saved = full.to_bytes().unwrap();
            let saved = ChunkData::from_bytes(&saved, Vector2::new(0, 0)).unwrap();
            let blocks = [-100, 70].map(|y| saved.section.get_block_absolute_y(1, y, 1));
            assert_eq!(blocks, [Some(stone); 2]);
            let light = saved.light_engine.lock().unwrap();
            assert_eq!(light.sky_light[1].get(3, 3, 3), 15);
        }
    }

    #[test]
    fn uniform_sections_alone_do_not_decide_relighting() {
        // Without the flag the scan takes over, and the varied section is what saves the chunk.
        assert!(!needs_relighting(
            &lit_chunk(false),
            LightingEngineConfig::Default
        ));

        let chunk = ChunkData::empty(0, 0);
        let count = chunk.section.count;
        {
            let mut light = chunk
                .light_engine
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            light.sky_light = (0..count).map(|_| LightContainer::Empty(15)).collect();
            light.block_light = (0..count).map(|_| LightContainer::Empty(0)).collect();
        };
        assert!(needs_relighting(&chunk, LightingEngineConfig::Default));
    }
}
