use super::*;
use crate::chunk::format::anvil::SingleChunkDataSerializer;
use crate::chunk_system::chunk_state::StagedChunkEnum;
use crate::generation::generator::{CustomChunkGenerator, WorldGenerator};
use crate::generation::proto_chunk::ProtoChunk;
use pumpkin_config::world::LevelConfig;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use std::task::Poll;
use tempfile::TempDir;

/// A saved Full chunk at `pos`, lit so that it loads without a relight, with `structures`
/// as its `structures` tag.
fn saved_chunk(pos: Vector2<i32>, structures: Option<NbtCompound>) -> (Vector2<i32>, SyncChunk) {
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", 4903);
    root.put_int("xPos", pos.x);
    root.put_int("zPos", pos.y);
    root.put_int("yPos", -4);
    root.put_string("Status", "minecraft:full".to_string());
    root.put_bool("isLightOn", true);
    root.put_list("sections", Vec::new());
    if let Some(structures) = structures {
        root.put("structures", NbtTag::Compound(structures));
    }
    let bytes = pumpkin_nbt::Nbt::new(String::new(), root)
        .try_write()
        .unwrap();
    let chunk = ChunkData::from_bytes(&bytes, pos).expect("saved chunk parses");
    chunk.mark_dirty(true);
    (pos, Arc::new(chunk))
}

/// A position whose chunk is saved but not loaded, inside a mineshaft that starts 8 chunks
/// away: the lookup loads the position chunk, misses the start in the cache and loads the
/// start chunk. Every chunk that the two fetches touch is saved as Full, so nothing is
/// generated, and the start chunk lies outside the radius of the position fetch.
#[tokio::test(flavor = "multi_thread")]
async fn structure_starts_at_fetches_unloaded_chunks() {
    use crate::generation::structure::start::pack_chunk_pos;
    use pumpkin_data::structures::StructureKeys;

    let pos = BlockPos::new(5, 20, 5);
    let pos_chunk = pos.chunk_position();
    let start_chunk = Vector2::new(8, 0);

    let mut piece = NbtCompound::new();
    piece.put_string("id", "minecraft:mineshaft_corridor".into());
    piece.put("BB", NbtTag::IntArray(vec![2, 10, 2, 140, 30, 14]));
    let mut start = NbtCompound::new();
    start.put_string("id", "minecraft:mineshaft".into());
    start.put_int("ChunkX", start_chunk.x);
    start.put_int("ChunkZ", start_chunk.y);
    start.put_list("Children", vec![NbtTag::Compound(piece)]);
    let mut starts = NbtCompound::new();
    starts.put("minecraft:mineshaft", NbtTag::Compound(start));
    let mut references = NbtCompound::new();
    references.put(
        "minecraft:mineshaft",
        NbtTag::LongArray(vec![pack_chunk_pos(start_chunk.x, start_chunk.y)]),
    );
    let mut start_structures = NbtCompound::new();
    start_structures.put("starts", NbtTag::Compound(starts));
    start_structures.put("References", NbtTag::Compound(references.clone()));
    let mut pos_structures = NbtCompound::new();
    pos_structures.put("References", NbtTag::Compound(references));

    let radius = StagedChunkEnum::FULL_RADIUS;
    let mut saved = Vec::new();
    for x in pos_chunk.x - radius..=start_chunk.x + radius {
        for z in pos_chunk.y - radius..=pos_chunk.y + radius {
            let chunk = Vector2::new(x, z);
            let structures = if chunk == pos_chunk {
                Some(pos_structures.clone())
            } else if chunk == start_chunk {
                Some(start_structures.clone())
            } else {
                None
            };
            saved.push(saved_chunk(chunk, structures));
        }
    }

    let temp_dir = TempDir::new().unwrap();
    let level = Level::from_root_folder(
        &LevelConfig::default(),
        temp_dir.path().to_path_buf(),
        0,
        Dimension::OVERWORLD,
    )
    .unwrap();
    level.write_chunks(saved).await;
    assert_eq!(level.loaded_chunk_count(), 0);
    let world_gen = level.world_gen.load_full();
    let cache = world_gen
        .global_structure_cache()
        .expect("the noise generator has a structure cache");

    level.get_or_fetch_chunk(pos_chunk, |_| ()).await;
    assert!(
        cache
            .get_start_for_structure(StructureKeys::Mineshaft, start_chunk)
            .is_none(),
        "the position fetch alone recorded the start"
    );
    assert!(level.read_chunk_sync(&start_chunk, |_| ()).is_none());

    let starts = level.structure_starts_at(&pos).await;
    assert!(
        starts
            .iter()
            .any(|start| start.structure == StructureKeys::Mineshaft
                && start.chunk_pos == start_chunk),
        "no mineshaft at {pos:?}: {starts:?}"
    );
    assert!(
        cache
            .get_start_for_structure(StructureKeys::Mineshaft, start_chunk)
            .is_some()
    );
    level.shutdown().await;
}

/// A level where every chunk within `FULL_RADIUS` of `center` is saved as Full, so a fetch
/// of `center` loads from disk and generates nothing.
async fn level_with_saved_area(center: Vector2<i32>) -> (TempDir, Arc<Level>) {
    let radius = StagedChunkEnum::FULL_RADIUS;
    let saved = (center.x - radius..=center.x + radius)
        .flat_map(|x| (center.y - radius..=center.y + radius).map(move |z| (x, z)))
        .map(|(x, z)| saved_chunk(Vector2::new(x, z), None))
        .collect();
    save_chunks(saved).await
}

/// A level that holds `saved` on disk.
async fn save_chunks(saved: Vec<(Vector2<i32>, SyncChunk)>) -> (TempDir, Arc<Level>) {
    let temp_dir = TempDir::new().unwrap();
    let level = Level::from_root_folder(
        &LevelConfig::default(),
        temp_dir.path().to_path_buf(),
        0,
        Dimension::OVERWORLD,
    )
    .unwrap();
    level.write_chunks(saved).await;
    (temp_dir, level)
}

fn has_ticket(level: &Level, pos: Vector2<i32>) -> bool {
    level
        .chunk_loading
        .lock()
        .unwrap()
        .ticket
        .contains_key(&pos)
}

async fn wait_until(what: &str, mut condition: impl FnMut() -> bool) {
    let wait = async {
        while !condition() {
            tokio::time::sleep(Duration::from_millis(10)).await;
        }
    };
    assert!(
        timeout(Duration::from_secs(10), wait).await.is_ok(),
        "timed out waiting until {what}"
    );
}

/// The fetch completes, its ticket goes and an unload pass drops the chunk before the waiter
/// resumes. The waiter must not put the chunk back into `loaded_chunks` with no holder.
#[tokio::test(flavor = "multi_thread")]
async fn fetch_resumed_after_unload_pass_keeps_chunk_unloaded() {
    let pos = Vector2::new(0, 0);
    let (_temp_dir, level) = level_with_saved_area(pos).await;

    let mut fetch = Box::pin(level.get_or_fetch_chunk(pos, |_| ()));
    let first_poll = std::future::poll_fn(|cx| Poll::Ready(fetch.as_mut().poll(cx))).await;
    assert!(first_poll.is_pending());
    wait_until("the scheduler publishes the chunk", || {
        level.is_chunk_loaded(&pos)
    })
    .await;

    // The waiter does not yield between its ticket removal and its next step, so releasing
    // the ticket from outside is the only way to run an unload pass in that gap.
    {
        let mut loading = level.chunk_loading.lock().unwrap();
        loading.remove_ticket(pos, ChunkLoading::FULL_CHUNK_LEVEL);
        loading.send_change();
    };
    wait_until("an unload pass drops the chunk", || {
        level.should_unload.store(true, Ordering::Relaxed);
        level.level_channel.notify();
        !level.is_chunk_loaded(&pos)
    })
    .await;

    fetch.await;
    assert!(
        !level.is_chunk_loaded(&pos) || has_ticket(&level, pos),
        "chunk {pos:?} is loaded with no ticket"
    );
    level.shutdown().await;
}

#[tokio::test(flavor = "multi_thread")]
async fn dropped_fetch_releases_its_ticket() {
    let pos = Vector2::new(0, 0);
    let (_temp_dir, level) = level_with_saved_area(pos).await;

    let mut fetch = Box::pin(level.fetch_chunk(pos));
    let first_poll = std::future::poll_fn(|cx| Poll::Ready(fetch.as_mut().poll(cx))).await;
    assert!(first_poll.is_pending());
    assert!(has_ticket(&level, pos));

    drop(fetch);
    assert!(
        !has_ticket(&level, pos),
        "the dropped fetch kept its ticket"
    );
    level.shutdown().await;
}

/// The chunk is published for another holder after the caller's cache miss and before the
/// fetch registers its listener, so the scheduler never notifies the fetch.
#[tokio::test(flavor = "multi_thread")]
async fn fetch_finds_chunk_published_before_its_listener() {
    let pos = Vector2::new(0, 0);
    let (_temp_dir, level) = level_with_saved_area(pos).await;
    {
        let mut loading = level.chunk_loading.lock().unwrap();
        loading.add_ticket(pos, ChunkLoading::FULL_CHUNK_LEVEL);
        loading.send_change();
    };
    wait_until("the scheduler publishes the chunk", || {
        level.is_chunk_loaded(&pos)
    })
    .await;

    let fetched = timeout(Duration::from_secs(5), level.fetch_chunk(pos))
        .await
        .expect("the fetch never woke up")
        .expect("the chunk loads");
    assert!(
        level
            .read_chunk_sync(&pos, |chunk| Arc::ptr_eq(chunk, &fetched))
            .unwrap_or(false)
    );
    level.shutdown().await;
}

/// The step of the tick pass for the chunk `pos` that does block tick.
fn step(level: &Level, pos: Vector2<i32>) -> TickData {
    level.lock_entity_ready_chunks().insert(pos);
    collect(level, &FxHashSet::from_iter([pos]))
}

fn collect(level: &Level, ticking: &FxHashSet<Vector2<i32>>) -> TickData {
    let mut ticks = TickData::default();
    level.get_tick_data(&mut ticks, &FxHashSet::default(), ticking, 0);
    level.collect_fluid_ticks(&mut ticks, ticking);
    ticks
}

/// A chunk that loads from disk with scheduled block and fluid ticks joins the set that the tick
/// step walks, as vanilla `LevelChunk.registerTickContainerInLevel` adds its tick containers.
/// The ticks run after their saved delay, with no other tick scheduled in the chunk.
#[tokio::test(flavor = "multi_thread")]
async fn a_chunk_loaded_from_disk_steps_its_saved_ticks() {
    let pos = Vector2::new(0, 0);
    let radius = StagedChunkEnum::FULL_RADIUS;
    let at = BlockPos::new(3, 70, 4);
    let mut saved = Vec::new();
    for x in -radius..=radius {
        for z in -radius..=radius {
            let (chunk_pos, chunk) = saved_chunk(Vector2::new(x, z), None);
            if chunk_pos == pos {
                chunk.block_ticks.schedule_tick(
                    &ScheduledTick {
                        delay: 5,
                        priority: TickPriority::Normal,
                        position: at,
                        value: &Block::REDSTONE_LAMP,
                    },
                    0,
                    0,
                );
                chunk.fluid_ticks.schedule_tick(
                    &ScheduledTick {
                        delay: 3,
                        priority: TickPriority::Normal,
                        position: at.up(),
                        value: &Fluid::WATER,
                    },
                    0,
                    1,
                );
            }
            saved.push((chunk_pos, chunk));
        }
    }
    let (_temp_dir, level) = save_chunks(saved).await;
    assert!(level.lock_scheduled_chunks().is_empty());

    level.get_or_fetch_chunk(pos, |_| ()).await;
    assert!(
        level.lock_scheduled_chunks().contains(&pos),
        "the loaded chunk with ticks is not in the stepped set"
    );
    assert!(
        level.lock_scheduled_chunks().len() == 1,
        "a loaded chunk without ticks joined the stepped set"
    );

    // As in vanilla, a tick with delay `d` runs on the `d`-th step, counting from 1.
    for tick in 1..=5 {
        let due = step(&level, pos);
        assert_eq!(
            due.fluid_ticks.len(),
            usize::from(tick == 3),
            "fluid ticks at step {tick}"
        );
        assert_eq!(
            due.block_ticks.len(),
            usize::from(tick == 5),
            "block ticks at step {tick}"
        );
    }
    assert!(!level.lock_scheduled_chunks().contains(&pos));
    level.shutdown().await;
}

/// A generator that schedules a fluid tick in each chunk at the carvers stage, as the aquifer
/// and the carvers of the noise generator do. It makes empty chunks and runs fast in a debug build.
struct TickingGenerator;

const GENERATED_TICK: (i32, i32, i32) = (1, 40, 2);

impl CustomChunkGenerator for TickingGenerator {
    fn dimension(&self) -> &Dimension {
        &Dimension::OVERWORLD
    }

    fn seed(&self) -> u64 {
        0
    }

    fn step_to_carvers(&self, chunk: &mut ProtoChunk) {
        chunk.snapshot_wg_heightmaps();
        chunk.schedule_fluid_tick(
            GENERATED_TICK.0,
            GENERATED_TICK.1,
            GENERATED_TICK.2,
            &Fluid::WATER,
        );
        chunk.stage = StagedChunkEnum::Carvers;
    }
}

/// The portal that generation needs: no entity spawns and every block places.
struct NoPortal;

impl WorldPortalExt for NoPortal {
    fn can_place_at(
        &self,
        _block: &Block,
        _state: &pumpkin_data::BlockState,
        _block_accessor: &dyn crate::world::BlockAccessor,
        _block_pos: &BlockPos,
    ) -> bool {
        true
    }

    fn mirror(
        &self,
        block: &Block,
        state_id: BlockStateId,
        mirror: pumpkin_data::Mirror,
    ) -> &'static pumpkin_data::BlockState {
        block.mirror(state_id, mirror)
    }

    fn rotate(
        &self,
        block: &Block,
        state_id: BlockStateId,
        rotation: pumpkin_data::Rotation,
    ) -> &'static pumpkin_data::BlockState {
        block.rotate(state_id, rotation)
    }

    fn spawn_mobs_for_chunk_generation(
        &self,
        _cache: &mut dyn crate::generation::proto_chunk::GenerationCache,
        _biome: &'static Biome,
        _chunk_x: i32,
        _chunk_z: i32,
    ) {
    }
}

/// A chunk that generation makes with fluid ticks joins the stepped set, and its ticks step with
/// no other tick scheduled.
#[tokio::test(flavor = "multi_thread")]
async fn a_generated_chunk_steps_its_fluid_ticks() {
    let temp_dir = TempDir::new().unwrap();
    let level = Level::from_root_folder(
        &LevelConfig::default(),
        temp_dir.path().to_path_buf(),
        0,
        Dimension::OVERWORLD,
    )
    .unwrap();
    level.set_world_gen(Arc::new(WorldGenerator::Custom(Arc::new(TickingGenerator))));
    level.world_portal.store(Arc::new(Some(Arc::new(NoPortal))));

    let pos = Vector2::new(0, 0);
    assert!(
        level
            .get_or_fetch_chunk(pos, |chunk| chunk.fluid_ticks.has_ticks())
            .await,
        "the generated chunk lost its fluid tick"
    );
    assert!(
        level.lock_scheduled_chunks().contains(&pos),
        "the generated chunk with fluid ticks is not in the stepped set"
    );

    let due = step(&level, pos);
    assert_eq!(
        due.fluid_ticks.len(),
        1,
        "the generated fluid tick did not step"
    );
    let at = due.fluid_ticks[0].position.0;
    assert_eq!((at.x, at.y, at.z), GENERATED_TICK);
    level.shutdown().await;
}

/// A chunk that unloads and publishes again while the tick step runs.
/// The publisher follows the order of `unpublish_chunk` and `publish_chunk` (map, then set).
/// After each publish it waits two whole steps and checks that a chunk with ticks is still in
/// the stepped set. The race is rare (about 2 lost publishes in a million without the recheck
/// in the tick step): set `TICK_RACE_ITER` to 4000000 to reproduce it.
#[test]
fn a_chunk_published_again_during_the_tick_step_keeps_its_ticks() {
    use std::sync::atomic::{AtomicBool, AtomicU64};
    let temp_dir = TempDir::new().unwrap();
    let rt = tokio::runtime::Runtime::new().unwrap();
    let _guard = rt.enter();
    let level = Level::from_root_folder(
        &LevelConfig::default(),
        temp_dir.path().to_path_buf(),
        0,
        Dimension::OVERWORLD,
    )
    .unwrap();
    let pos = Vector2::new(0, 0);
    let (_, chunk) = saved_chunk(pos, None);
    let schedule = |chunk: &SyncChunk| {
        chunk.block_ticks.schedule_tick(
            &ScheduledTick {
                delay: 200,
                priority: TickPriority::Normal,
                position: BlockPos::new(3, 70, 4),
                value: &Block::REDSTONE_LAMP,
            },
            level.tick_clock.load(Ordering::Relaxed),
            0,
        );
    };
    schedule(&chunk);
    level.loaded_chunks.insert(pos, chunk.clone());
    level.track_scheduled_chunk(pos);
    let stop = AtomicBool::new(false);
    let steps = AtomicU64::new(0);
    let iterations: u64 = std::env::var("TICK_RACE_ITER")
        .ok()
        .and_then(|v| v.parse().ok())
        .unwrap_or(200_000);
    let lost = std::thread::scope(|s| {
        s.spawn(|| {
            let no_block_tick = std::env::var("TICK_RACE_NOTICK").is_ok();
            while !stop.load(Ordering::Relaxed) {
                if no_block_tick {
                    collect(&level, &FxHashSet::default());
                } else {
                    step(&level, pos);
                }
                steps.fetch_add(1, Ordering::SeqCst);
            }
        });
        let mut lost = 0u64;
        for _ in 0..iterations {
            level.loaded_chunks.remove(&pos);
            schedule(&chunk);
            let has_ticks = chunk.block_ticks.has_ticks() || chunk.fluid_ticks.has_ticks();
            level.loaded_chunks.insert(pos, chunk.clone());
            if has_ticks {
                level.track_scheduled_chunk(pos);
            }
            let wait_two_steps = || {
                let start = steps.load(Ordering::SeqCst);
                while steps.load(Ordering::SeqCst) < start + 2 {
                    std::hint::spin_loop();
                }
            };
            let missing =
                || chunk.block_ticks.has_ticks() && !level.lock_scheduled_chunks().contains(&pos);
            wait_two_steps();
            // The tick can run between the two reads of `missing`. A lost registration stays lost.
            if missing() && {
                wait_two_steps();
                missing()
            } {
                lost += 1;
                level.track_scheduled_chunk(pos);
            }
        }
        stop.store(true, Ordering::Relaxed);
        lost
    });
    rt.block_on(level.shutdown());
    assert_eq!(
        lost, 0,
        "{lost} of {iterations} publishes lost the registration"
    );
}

/// Vanilla fills the block biomes of a chunk from the noise biomes of its neighbours
/// (`ChunkStatusTasks`, status `biomes`). A save does it from the chunks that are saved with it,
/// which may have left the level, and from the loaded ones.
#[tokio::test(flavor = "multi_thread")]
async fn a_save_computes_block_biomes_from_the_neighbours() {
    let (_folder, level) = level_with_seed_270();
    let column = |x: i32, biome: &Biome| -> Vec<_> {
        (-1..=1).map(|z| chunk_of_one_biome(x, z, biome)).collect()
    };
    let west = column(-1, &Biome::DESERT);
    let middle = column(0, &Biome::PLAINS);
    for (pos, chunk) in column(1, &Biome::OCEAN) {
        level.loaded_chunks.insert(pos, chunk);
    }
    level
        .write_chunks([west.clone(), middle.clone()].concat())
        .await;
    let middle = &middle[1];

    // The desert reaches over the west border and the ocean over the east one.
    let count = |x: usize, biome: &Biome| {
        (-64..320)
            .flat_map(|y| (0..16).map(move |z| (y, z)))
            .filter(|(y, z)| middle.1.section.get_block_biome(x, *y, *z) == Some(biome.id))
            .count()
    };
    assert!(count(0, &Biome::DESERT) > 0);
    assert!(count(15, &Biome::OCEAN) > 0);
    assert_eq!(count(8, &Biome::PLAINS), 384 * 16);

    level.chunk_saver.flush_all().await;
    level.loaded_chunks.clear();
    let loaded = level.get_or_fetch_chunk(middle.0, Arc::clone).await;
    for y in -64..320 {
        for x in 0..16 {
            for z in 0..16 {
                assert_eq!(
                    loaded.section.get_block_biome(x, y, z),
                    middle.1.section.get_block_biome(x, y, z)
                );
            }
        }
    }
    level.shutdown().await;
}

/// While `loads_fail` is set, each chunk that loads from disk fails and starts again. The noise
/// stage fails while `noise_fails` is set.
struct FailingGenerator {
    loads_fail: AtomicBool,
    noise_fails: bool,
}

impl CustomChunkGenerator for FailingGenerator {
    fn dimension(&self) -> &Dimension {
        &Dimension::OVERWORLD
    }

    fn seed(&self) -> u64 {
        0
    }

    /// Only the load of a saved chunk calls this in these tests.
    fn global_structure_cache(
        &self,
    ) -> Option<&crate::generation::structure::placement::GlobalStructureCache> {
        if self.loads_fail.load(Ordering::Relaxed) {
            // Skips the panic hook, which would print thousands of backtraces.
            std::panic::resume_unwind(Box::new("the load fails"));
        }
        None
    }

    fn step_to_noise_with_vanilla(
        &self,
        chunk: &mut ProtoChunk,
        _vanilla: Option<&crate::generation::generator::VanillaGenerator>,
        _run_vanilla: Option<&dyn Fn(&mut ProtoChunk)>,
    ) -> bool {
        if !self.noise_fails {
            self.step_to_noise(chunk);
        }
        !self.noise_fails
    }
}

/// The centre of the saved chunks whose loads fail, far from the chunk that parks.
const BUSY: Vector2<i32> = Vector2::new(100, 0);

/// Requests the chunk at `pos`, which parks, while the scheduler always has a task to dispatch.
/// The scheduler must still release the request, `repair` removes the cause, and the chunk loads.
/// `level` holds the chunks around [`BUSY`] on disk.
///
/// Failed loads fill the queue and stay below the limit of tasks in flight, so neither an empty
/// queue nor that limit ends the dispatch loop.
async fn a_parked_chunk_recovers_in_a_busy_level(
    level: &Arc<Level>,
    pos: Vector2<i32>,
    noise_fails: bool,
    repair: impl FnOnce(&Level),
) {
    let generator = Arc::new(FailingGenerator {
        loads_fail: AtomicBool::new(true),
        noise_fails,
    });
    level.set_world_gen(Arc::new(WorldGenerator::Custom(generator.clone())));
    level.world_portal.store(Arc::new(Some(Arc::new(NoPortal))));

    // Surface is the lowest target that runs the noise stage of `pos`, and it generates only the
    // biomes of the neighbours. A priority position goes ahead of the failed loads.
    let surface_level = ChunkLoading::MAX_LEVEL - 1;
    let parked = level.chunk_listener.add_single_chunk_listener(pos);
    {
        let mut loading = level.chunk_loading.lock().unwrap();
        loading.high_priority.push(pos);
        loading.is_priority_dirty = true;
        loading.add_ticket(pos, surface_level);
        loading.add_ticket(BUSY, ChunkLoading::FULL_CHUNK_LEVEL);
        loading.send_change();
    };
    let released = timeout(Duration::from_secs(15), parked).await;

    generator.loads_fail.store(false, Ordering::Relaxed);
    repair(level);
    let loaded = timeout(
        Duration::from_secs(30),
        level.try_get_or_fetch_chunk(pos, |_| ()),
    )
    .await;
    level.shutdown().await;
    assert!(
        matches!(released, Ok(Err(_))),
        "the request of the parked chunk was not released"
    );
    assert_eq!(
        loaded,
        Ok(Some(())),
        "the chunk did not load after the repair"
    );
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_scheduler_retries_a_chunk_that_waits_for_its_biome() {
    use crate::biome::custom;
    use crate::chunk::palette::BiomePalette;

    let (id, name) = (245, "pumpkin_test:busy_biome");
    let pos = Vector2::new(0, 0);
    let (_, saved) = saved_chunk(pos, None);
    saved.section.biome_sections.write().unwrap()[0] = BiomePalette::Homogeneous(id);
    custom::register(id, name);
    let (_temp_dir, level) = level_with_saved_area(BUSY).await;
    level.write_chunks(vec![(pos, saved)]).await;
    level.chunk_saver.flush_all().await;
    // The chunk on disk keeps the name, which no biome has now.
    custom::register(id, "pumpkin_test:busy_reused_id");
    a_parked_chunk_recovers_in_a_busy_level(&level, pos, false, |_| {
        custom::register(id, name);
    })
    .await;
}

#[tokio::test(flavor = "multi_thread")]
async fn a_busy_scheduler_retries_a_chunk_whose_noise_failed() {
    let (_temp_dir, level) = level_with_saved_area(BUSY).await;
    a_parked_chunk_recovers_in_a_busy_level(&level, Vector2::new(0, 0), true, |level| {
        level.set_world_gen(Arc::new(WorldGenerator::Custom(Arc::new(
            FailingGenerator {
                loads_fail: AtomicBool::new(false),
                noise_fails: false,
            },
        ))));
    })
    .await;
}

/// Each chunk has one biome, so all 9 biomes around a chunk show which neighbours were read.
struct BiomePerChunk;

const CHUNK_BIOMES: [&Biome; 9] = [
    &Biome::PLAINS,
    &Biome::DESERT,
    &Biome::OCEAN,
    &Biome::JUNGLE,
    &Biome::SWAMP,
    &Biome::TAIGA,
    &Biome::SAVANNA,
    &Biome::BADLANDS,
    &Biome::BEACH,
];

fn chunk_biome(x: i32, z: i32) -> u8 {
    CHUNK_BIOMES[(x.rem_euclid(3) * 3 + z.rem_euclid(3)) as usize].id
}

impl CustomChunkGenerator for BiomePerChunk {
    fn dimension(&self) -> &Dimension {
        &Dimension::OVERWORLD
    }

    fn seed(&self) -> u64 {
        270
    }

    fn step_to_biomes(&self, chunk: &mut ProtoChunk) {
        let biome = chunk_biome(chunk.x, chunk.z);
        chunk.flat_biome_map.fill(biome);
        chunk.stage = StagedChunkEnum::Biomes;
    }
}

/// Vanilla computes the block biomes of a chunk at the `biomes` status, from the noise biomes of
/// its 8 neighbours. No neighbour of the chunk here gets further than the stage that a full chunk
/// needs around it, so a later save would not find them.
#[tokio::test(flavor = "multi_thread")]
async fn a_generated_chunk_has_the_biomes_of_neighbours_that_never_load() {
    let temp_dir = TempDir::new().unwrap();
    let level = Level::from_root_folder(
        &LevelConfig::default(),
        temp_dir.path().to_path_buf(),
        270,
        Dimension::OVERWORLD,
    )
    .unwrap();
    level.set_world_gen(Arc::new(WorldGenerator::Custom(Arc::new(BiomePerChunk))));
    level.world_portal.store(Arc::new(Some(Arc::new(NoPortal))));

    let pos = Vector2::new(0, 0);
    let generated = level.get_or_fetch_chunk(pos, Arc::clone).await;
    let neighbour = |pos: Vector2<i32>| {
        let chunk = ChunkData::empty_sync(pos.x, pos.y);
        let biome = chunk_biome(pos.x, pos.y);
        for section in chunk.section.biome_sections.write().unwrap().iter_mut() {
            *section = crate::chunk::palette::BiomePalette::Homogeneous(biome);
        }
        Some(chunk)
    };
    let expected = neighbour(pos).unwrap();
    expected.ensure_block_biomes(neighbour, level.biome_zoom_seed());

    let mut seen = FxHashSet::default();
    for y in -64..320 {
        for x in 0..16 {
            for z in 0..16 {
                let biome = generated.section.get_block_biome(x, y, z);
                assert_eq!(
                    biome,
                    expected.section.get_block_biome(x, y, z),
                    "block {x} {y} {z}"
                );
                seen.insert(biome.expect("the generated chunk stores its block biomes"));
            }
        }
    }
    assert_eq!(seen.len(), 9, "a neighbour was not read");
    level.shutdown().await;
}

/// A chunk that only the `Full` step is missing for completes although a neighbour is refused and
/// never arrives. Its block biomes then come from the save.
#[tokio::test(flavor = "multi_thread")]
async fn a_full_step_does_not_wait_for_a_refused_neighbour() {
    use pumpkin_config::chunk::{AnvilChunkConfig, ChunkCompression, ChunkConfig, Compression};
    use std::io::Read;

    let pos = Vector2::new(0, 0);
    let refused = Vector2::new(1, 0);
    let config = LevelConfig {
        chunk: ChunkConfig::Anvil(AnvilChunkConfig {
            compression: ChunkCompression {
                algorithm: Compression::ZLib,
                level: 1,
            },
        }),
        ..LevelConfig::default()
    };
    let temp_dir = TempDir::new().unwrap();
    let open = || {
        let root = temp_dir.path().to_path_buf();
        Level::from_root_folder(&config, root, 0, Dimension::OVERWORLD).unwrap()
    };

    let radius = StagedChunkEnum::FULL_RADIUS;
    let saved = (-radius..=radius)
        .flat_map(|x| (-radius..=radius).map(move |z| Vector2::new(x, z)))
        .map(|chunk_pos| {
            let (chunk_pos, chunk) = saved_chunk(chunk_pos, None);
            if chunk_pos != pos {
                return (chunk_pos, chunk);
            }
            let mut chunk = Arc::into_inner(chunk).unwrap();
            chunk.status = ChunkStatus::Spawn;
            (chunk_pos, Arc::new(chunk))
        })
        .collect();
    let level = open();
    let region = level.level_folder.region_folder.join("r.0.0.mca");
    level.write_chunks(saved).await;
    level.shutdown().await;

    // Give the neighbour a data version that this server refuses to load. The changed copy goes
    // to the end of the region file without compression (type 3).
    let mut region_bytes = std::fs::read(&region).unwrap();
    let header = refused.x as usize * 4;
    let sector = u32::from_be_bytes([
        0,
        region_bytes[header],
        region_bytes[header + 1],
        region_bytes[header + 2],
    ]);
    let mut payload = Vec::new();
    flate2::read::ZlibDecoder::new(&region_bytes[sector as usize * 4096 + 5..])
        .read_to_end(&mut payload)
        .unwrap();
    let key = b"DataVersion";
    let version = payload.windows(key.len()).position(|name| name == key);
    let version = version.unwrap() + key.len();
    payload[version..version + 4].copy_from_slice(&i32::MAX.to_be_bytes());

    region_bytes.resize(region_bytes.len().next_multiple_of(4096), 0);
    let new_sector = (region_bytes.len() / 4096) as u32;
    region_bytes.extend((payload.len() as u32 + 1).to_be_bytes());
    region_bytes.push(3);
    region_bytes.extend(payload);
    region_bytes.resize(region_bytes.len().next_multiple_of(4096), 0);
    let sectors = region_bytes.len() / 4096 - new_sector as usize;
    let location = (new_sector << 8) | sectors as u32;
    region_bytes[header..header + 4].copy_from_slice(&location.to_be_bytes());
    std::fs::write(&region, region_bytes).unwrap();

    let level = open();
    level.world_portal.store(Arc::new(Some(Arc::new(NoPortal))));
    let chunk = timeout(
        Duration::from_secs(20),
        level.get_or_fetch_chunk(pos, Arc::clone),
    )
    .await
    .expect("the full step waits for a chunk that never arrives");
    assert_eq!(chunk.status, ChunkStatus::Full);
    assert!(!level.is_chunk_loaded(&refused));
    level.shutdown().await;
}

/// A level in a new folder, and a full chunk of the layout before 26.4 with one biome.
fn level_with_seed_270() -> (TempDir, Arc<Level>) {
    let folder = TempDir::new().unwrap();
    let level = Level::from_root_folder(
        &LevelConfig::default(),
        folder.path().to_path_buf(),
        270,
        Dimension::OVERWORLD,
    )
    .unwrap();
    (folder, level)
}

fn chunk_of_one_biome(x: i32, z: i32, biome: &Biome) -> (Vector2<i32>, SyncChunk) {
    use crate::chunk::palette::BiomePalette;

    let chunk = ChunkData::empty_sync(x, z);
    for section in chunk.section.biome_sections.write().unwrap().iter_mut() {
        *section = BiomePalette::Homogeneous(biome.id);
    }
    chunk.light_populated.store(true, Ordering::Relaxed);
    chunk.mark_dirty(true);
    (Vector2::new(x, z), chunk)
}

/// The west neighbour is generated and saved, but not loaded, when the chunk is
/// saved. Vanilla loads it (`ChunkPyramid`, status `biomes`, radius 1) before it fills the block
/// biomes.
#[tokio::test(flavor = "multi_thread")]
async fn a_save_without_a_loaded_neighbour_stores_no_block_biomes() {
    use crate::biome::cached_chunk_resolver::CachedChunkBiomeResolver;

    let (_folder, level) = level_with_seed_270();
    let west = chunk_of_one_biome(-1, 0, &Biome::DESERT);
    let middle = chunk_of_one_biome(0, 0, &Biome::PLAINS);
    level.write_chunks(vec![west.clone()]).await;
    level.chunk_saver.flush_all().await;
    level.write_chunks(vec![middle.clone()]).await;

    let exact = CachedChunkBiomeResolver::new(
        &middle.1,
        |pos| (pos == west.0).then(|| west.1.clone()),
        level.biome_zoom_seed(),
    )
    .fill_sections();
    let mut different = 0;
    if let Some(stored) = middle.1.section.block_biomes.read().unwrap().as_ref() {
        for (stored, exact) in stored.iter().zip(&exact) {
            for block in 0..4096usize {
                let (x, y, z) = (block % 16, block / 256, block / 16 % 16);
                different += usize::from(stored.get(x, y, z) != exact.get(x, y, z));
            }
        }
    }
    assert_eq!(
        different, 0,
        "stored block biomes that vanilla computes differently"
    );

    // Without them the file asks vanilla for the step, and the chunk is as complete as before.
    level.chunk_saver.flush_all().await;
    let loaded = timeout(
        Duration::from_secs(5),
        level.get_or_fetch_chunk(middle.0, Arc::clone),
    )
    .await
    .expect("the saved chunk loads without its neighbours");
    assert_eq!(loaded.status, ChunkStatus::Full);
    assert!(loaded.section.block_biomes.read().unwrap().is_none());
    assert_eq!(
        loaded.section.get_noise_biome(0, 0, 0, 0),
        Some(Biome::PLAINS.id)
    );

    // With every neighbour a later save stores them.
    for x in -1..=1 {
        for z in -1..=1 {
            if (x, z) != (0, 0) {
                let (pos, chunk) = chunk_of_one_biome(x, z, &Biome::DESERT);
                level.loaded_chunks.insert(pos, chunk);
            }
        }
    }
    level.write_chunks(vec![(middle.0, loaded.clone())]).await;
    assert!(loaded.section.block_biomes.read().unwrap().is_some());
    level.shutdown().await;
}

/// Saves of the same chunks from several tasks, next to biome changes, chunk packets, loads and
/// unloads, all end.
#[tokio::test(flavor = "multi_thread", worker_threads = 6)]
async fn concurrent_saves_of_neighbours_end() {
    use rayon::prelude::*;

    let (_folder, level) = level_with_seed_270();
    let biomes = [&Biome::DESERT, &Biome::PLAINS, &Biome::OCEAN];
    let mut chunks = Vec::new();
    for x in 0..12 {
        for z in 0..12 {
            let chunk = chunk_of_one_biome(x, z, biomes[((x * 7 + z * 3) % 3) as usize]);
            level.loaded_chunks.insert(chunk.0, chunk.1.clone());
            chunks.push(chunk);
        }
    }
    let run = async {
        for _ in 0..20 {
            for (_, chunk) in &chunks {
                *chunk.section.block_biomes.write().unwrap() = None;
            }
            let mut tasks = tokio::task::JoinSet::new();
            for part in 0..3 {
                let (level, chunks) = (level.clone(), chunks.clone());
                tasks.spawn(async move {
                    level
                        .save_terrain(chunks.into_iter().skip(part * 24).take(96).collect())
                        .await
                        .unwrap();
                });
            }
            let (map, seed, all) = (level.clone(), level.biome_zoom_seed(), chunks.clone());
            tasks.spawn_blocking(move || {
                all.par_iter().for_each(|(_, chunk)| {
                    let _ = chunk.block_biomes(&map.loaded_chunks, seed);
                });
            });
            let (map, all) = (level.clone(), chunks.clone());
            tasks.spawn_blocking(move || {
                for (pos, _) in &all {
                    // As the plugin `set_biome`: under the guard of the map.
                    if let Some(chunk) = map.loaded_chunks.get(pos) {
                        chunk.section.set_relative_biome(1, 1, 1, Biome::OCEAN.id);
                    }
                }
            });
            let (map, all) = (level.clone(), chunks.clone());
            tasks.spawn_blocking(move || {
                for (pos, chunk) in &all {
                    map.loaded_chunks.remove(pos);
                    map.loaded_chunks.insert(*pos, chunk.clone());
                }
            });
            while let Some(result) = tasks.join_next().await {
                result.unwrap();
            }
        }
    };
    tokio::time::timeout(Duration::from_secs(120), run)
        .await
        .expect("the saves deadlocked");
    level.shutdown().await;
}

/// The plugin setter changes the 64 blocks of a cell and nothing else, whether or not the chunk
/// holds its block biomes already. A neighbour keeps its blocks too.
#[tokio::test(flavor = "multi_thread")]
async fn a_cell_change_does_not_depend_on_an_earlier_save() {
    let (_folder, level) = level_with_seed_270();
    let changed = |saved: bool| {
        level.loaded_chunks.clear();
        for x in -1..=1 {
            for z in -1..=1 {
                let (pos, chunk) = chunk_of_one_biome(x, z, &Biome::PLAINS);
                level.loaded_chunks.insert(pos, chunk);
            }
        }
        if saved {
            level.pin_block_biomes(Vector2::new(0, 0), Vector2::new(0, 0));
        }
        // The cell at the west border of the chunk, from its last block.
        level.set_cell_biome(&BlockPos::new(3, 67, 11), Biome::OCEAN.id);
        let mut blocks = Vec::new();
        for x in -8..12 {
            for y in 56..76 {
                for z in 0..16 {
                    if level.get_biome_id(&BlockPos::new(x, y, z)) == Some(Biome::OCEAN.id) {
                        blocks.push((x, y, z));
                    }
                }
            }
        }
        blocks
    };
    let cell: Vec<_> = (0..4)
        .flat_map(|x| (64..68).flat_map(move |y| (8..12).map(move |z| (x, y, z))))
        .collect();
    assert_eq!(changed(false), cell);
    assert_eq!(changed(true), cell);
    level.shutdown().await;
}

#[path = "level_failsafe_tests.rs"]
mod failsafe;

/// Changes the chunk after the save took its mark and read a part of it, as the tick can beside a
/// hook that reads attachments and block entities.
struct ChangesMeanwhile(AtomicBool);

impl ChunkSaveHook for ChangesMeanwhile {
    fn before_chunk_save(&self, chunk: &ChunkData, _unloading: bool) -> bool {
        let changed = chunk.take_dirty();
        if self.0.swap(false, Ordering::Relaxed) {
            chunk.mark_dirty(true);
        }
        changed
    }
}

/// The write of a chunk leaves the mark of a change that came after its data was read.
#[tokio::test(flavor = "multi_thread")]
async fn a_change_during_the_save_of_a_chunk_stays_marked() {
    let pos = Vector2::new(0, 0);
    let (_folder, level) = level_with_saved_area(pos).await;
    let hook: Arc<dyn ChunkSaveHook> = Arc::new(ChangesMeanwhile(AtomicBool::new(true)));
    level
        .chunk_save_hook
        .store(Arc::new(Some(Arc::downgrade(&hook))));
    let (_, chunk) = saved_chunk(pos, None);
    let value = |chunk: &ChunkData| chunk.custom_data.lock().unwrap().get_int("value");
    let set = |value| chunk.custom_data.lock().unwrap().put_int("value", value);

    set(1);
    let terrain = level.queue_terrain(std::slice::from_ref(&chunk), false);
    // After the copy, and before its write.
    set(2);
    level.write_terrain(terrain).await.unwrap();
    assert!(chunk.is_dirty(), "the write took the mark of the change");
    let saved = level.chunk_saver_read(pos).await;
    assert_eq!(value(&saved), Some(1));

    let terrain = level.queue_terrain(std::slice::from_ref(&chunk), false);
    level.write_terrain(terrain).await.unwrap();
    assert!(!chunk.is_dirty());
    assert_eq!(value(&*level.chunk_saver_read(pos).await), Some(2));
    assert_eq!(
        level
            .queue_terrain(std::slice::from_ref(&chunk), false)
            .positions()
            .count(),
        0
    );
}

/// A queued copy waits for its save: a load finds it, and a write of another chunk leaves it out of
/// the region file.
#[tokio::test(flavor = "multi_thread")]
async fn a_queued_chunk_waits_for_its_own_write() {
    let (pos, other) = (Vector2::new(0, 0), Vector2::new(1, 0));
    let (folder, level) = level_with_saved_area(pos).await;
    let value = |chunk: &ChunkData| chunk.custom_data.lock().unwrap().get_int("value");
    let chunk = |pos, value| {
        let (_, chunk) = saved_chunk(pos, None);
        chunk.custom_data.lock().unwrap().put_int("value", value);
        chunk
    };
    let queued = level.queue_terrain(&[chunk(pos, 1)], false);
    let written = level.queue_terrain(&[chunk(other, 2)], false);
    level.write_terrain(written).await.unwrap();
    assert_eq!(value(&*level.chunk_saver_read(pos).await), Some(1));

    let config = LevelConfig::default();
    let root = folder.path().to_path_buf();
    let reopen =
        || Level::from_root_folder(&config, root.clone(), 0, Dimension::OVERWORLD).unwrap();
    let on_disk = reopen();
    let before = [pos, other].map(|pos| on_disk.chunk_saver_read(pos));
    let [before, beside] = before;
    assert_eq!(
        (value(&*before.await), value(&*beside.await)),
        (None, Some(2))
    );
    level.write_terrain(queued).await.unwrap();
    assert_eq!(value(&*reopen().chunk_saver_read(pos).await), Some(1));
}

/// Two saves copy one chunk. The first writes its own copy: the newer one on the disk before the
/// player files of the second save would not be one moment. A load reads the newest copy.
#[tokio::test(flavor = "multi_thread")]
async fn each_save_writes_its_own_copy_of_a_chunk() {
    let pos = Vector2::new(0, 0);
    let (folder, level) = level_with_saved_area(pos).await;
    let value = |chunk: &ChunkData| chunk.custom_data.lock().unwrap().get_int("value");
    let (_, chunk) = saved_chunk(pos, None);
    let copy = |value| {
        chunk.custom_data.lock().unwrap().put_int("value", value);
        chunk.mark_dirty(true);
        level.queue_terrain(std::slice::from_ref(&chunk), false)
    };
    let config = LevelConfig::default();
    let root = folder.path().to_path_buf();
    let on_disk = async || {
        let level = Level::from_root_folder(&config, root.clone(), 0, Dimension::OVERWORLD);
        value(&*level.unwrap().chunk_saver_read(pos).await)
    };
    let first = copy(1);
    let second = copy(2);
    assert_eq!(value(&*level.chunk_saver_read(pos).await), Some(2));
    level.write_terrain(first).await.unwrap();
    assert_eq!(on_disk().await, Some(1));
    assert_eq!(value(&*level.chunk_saver_read(pos).await), Some(2));
    level.write_terrain(second).await.unwrap();
    assert_eq!(on_disk().await, Some(2));
}

/// A chunk that unloads many times before a save waits once: the older copies leave the memory. The
/// copy of a save that runs already stays.
#[tokio::test(flavor = "multi_thread")]
async fn a_chunk_that_unloads_again_replaces_its_waiting_copy() {
    let pos = Vector2::new(0, 0);
    let (folder, level) = level_with_saved_area(pos).await;
    let value = |chunk: &ChunkData| chunk.custom_data.lock().unwrap().get_int("value");
    let unload = |value| {
        let (_, chunk) = saved_chunk(pos, None);
        chunk.custom_data.lock().unwrap().put_int("value", value);
        let copy = Arc::downgrade(&chunk);
        level.park_generated(vec![(pos, chunk)]);
        copy
    };
    let root = folder.path().to_path_buf();
    let on_disk = async || {
        let config = LevelConfig::default();
        let level = Level::from_root_folder(&config, root.clone(), 0, Dimension::OVERWORLD);
        value(&*level.unwrap().chunk_saver_read(pos).await)
    };
    let in_save = unload(1);
    let save = level.queue_terrain(&[], false);
    let copies = [2, 3, 4].map(unload);
    assert_eq!(level.waiting_chunks(), 1);
    assert_eq!(
        copies.each_ref().map(|copy| copy.strong_count() > 0),
        [false, false, true]
    );
    assert!(in_save.strong_count() > 0);
    assert_eq!(value(&*level.chunk_saver_read(pos).await), Some(4));
    level.write_terrain(save).await.unwrap();
    assert_eq!(on_disk().await, Some(1));
    let next = level.queue_terrain(&[], false);
    level.write_terrain(next).await.unwrap();
    assert_eq!(on_disk().await, Some(4));
}

/// A save that ends without its write, as after a panic, leaves its copies to the next write.
#[tokio::test(flavor = "multi_thread")]
async fn the_copies_of_a_dropped_save_are_written_later() {
    let pos = Vector2::new(0, 0);
    let (folder, level) = level_with_saved_area(pos).await;
    let (_, chunk) = saved_chunk(pos, None);
    chunk.custom_data.lock().unwrap().put_int("value", 1);
    drop(level.queue_terrain(&[chunk], false));
    level
        .write_terrain(level.queue_terrain(&[], false))
        .await
        .unwrap();
    let root = folder.path().to_path_buf();
    let on_disk =
        Level::from_root_folder(&LevelConfig::default(), root, 0, Dimension::OVERWORLD).unwrap();
    let saved = on_disk.chunk_saver_read(pos).await;
    assert_eq!(saved.custom_data.lock().unwrap().get_int("value"), Some(1));
}

/// The write of the older of two copies fails. The retry never puts it over the newer one.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_failed_older_copy_never_replaces_the_newer_one() {
    use std::os::unix::fs::PermissionsExt;
    let pos = Vector2::new(0, 0);
    let (folder, level) = level_with_saved_area(pos).await;
    level.flush_all_regions().await;
    let value = |chunk: &ChunkData| chunk.custom_data.lock().unwrap().get_int("value");
    let (_, chunk) = saved_chunk(pos, None);
    let copy = |value| {
        chunk.custom_data.lock().unwrap().put_int("value", value);
        chunk.mark_dirty(true);
        level.queue_terrain(std::slice::from_ref(&chunk), false)
    };
    let (first, second) = (copy(1), copy(2));
    let region = level.level_folder.region_folder.clone();
    let files: Vec<_> = std::fs::read_dir(&region)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .collect();
    let set = |folder, file| {
        for path in &files {
            std::fs::set_permissions(path, std::fs::Permissions::from_mode(file)).unwrap();
        }
        std::fs::set_permissions(&region, std::fs::Permissions::from_mode(folder)).unwrap();
    };
    set(0o555, 0o444);
    let failed = level.write_terrain(first).await;
    let read_after_failure = value(&*level.chunk_saver_read(pos).await);
    set(0o755, 0o644);
    level.write_terrain(second).await.unwrap();
    level.flush_due_regions().await;
    level.flush_all_regions().await;
    let root = folder.path().to_path_buf();
    let on_disk =
        Level::from_root_folder(&LevelConfig::default(), root, 0, Dimension::OVERWORLD).unwrap();
    let saved = value(&*on_disk.chunk_saver_read(pos).await);
    assert!(
        failed.is_err(),
        "the write did not fail, so this proves nothing"
    );
    assert_eq!((read_after_failure, saved), (Some(2), Some(2)));
}

impl Level {
    async fn chunk_saver_read(&self, pos: Vector2<i32>) -> SyncChunk {
        let (sender, mut chunks) = tokio::sync::mpsc::channel(1);
        self.chunk_saver
            .fetch_chunks(&self.level_folder, &[pos], sender)
            .await;
        match chunks.recv().await {
            Some(LoadedData::Loaded(chunk)) => chunk,
            _ => panic!("chunk {pos:?} does not read"),
        }
    }
}

/// Prints how many chunks wait for a save after one player crossed new terrain, how much memory a
/// chunk of each status takes, and how long their write takes. The unfinished chunks are the
/// neighbours that the generation needed. Run it alone in an optimized build.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, not a check"]
#[expect(clippy::print_stdout, reason = "the measurement is the output")]
async fn memory_of_the_waiting_chunks_of_new_terrain() {
    const VIEW: i32 = 10;
    const COLUMNS: i32 = 40;
    const COPIES: usize = 1024;
    let resident = || {
        let statm = std::fs::read_to_string("/proc/self/statm").unwrap();
        let pages: usize = statm.split_whitespace().nth(1).unwrap().parse().unwrap();
        pages * 4096
    };
    let folder = TempDir::new().unwrap();
    let config = LevelConfig::default();
    let root = folder.path().to_path_buf();
    let level = Level::from_root_folder(&config, root, 0, Dimension::OVERWORLD).unwrap();
    level.world_portal.store(Arc::new(Some(Arc::new(NoPortal))));
    let view = ChunkLoading::get_level_from_view_distance(VIEW as u8);
    let fly_to = |column| {
        let mut loading = level.chunk_loading.lock().unwrap();
        loading.add_ticket(Vector2::new(column, 0), view);
        if column > 0 {
            loading.remove_ticket(Vector2::new(column - 1, 0), view);
        }
        loading.send_change();
    };
    for column in 0..=COLUMNS {
        fly_to(column);
        level.should_unload.store(true, Ordering::Relaxed);
        level.level_channel.notify();
        let is_loaded = |z| {
            let front = Vector2::new(column + VIEW, z);
            level.loaded_chunks.contains_key(&front)
        };
        let start = std::time::Instant::now();
        while !(-VIEW..=VIEW).all(is_loaded) {
            assert!(start.elapsed() < Duration::from_secs(60), "column {column}");
            tokio::time::sleep(Duration::from_millis(5)).await;
        }
    }
    let mut waiting = 0;
    while waiting != level.waiting_chunks() {
        waiting = level.waiting_chunks();
        tokio::time::sleep(Duration::from_secs(1)).await;
    }

    let mut by_status = std::collections::BTreeMap::<_, Vec<SyncChunk>>::new();
    for chunk in level.waiting_terrain.lock().unwrap().values() {
        let status = format!("{:?}", chunk.status);
        by_status.entry(status).or_default().push(chunk.clone());
    }
    let mut total = 0;
    // A freed copy would give its memory to the next status.
    let mut held = Vec::new();
    for (status, chunks) in by_status {
        let copies = || -> Vec<_> {
            let chunks = chunks.iter().cycle().take(COPIES);
            chunks.map(|chunk| chunk.copy_for_save()).collect()
        };
        // The first ones fill the free memory of the process.
        let first = copies();
        let before = resident();
        let second = copies();
        let bytes = resident().saturating_sub(before) / COPIES;
        held.push((first, second));
        total += bytes * chunks.len();
        println!(
            "{status}: {} chunks, {} KiB each",
            chunks.len(),
            bytes / 1024
        );
    }
    drop(held);
    let start = std::time::Instant::now();
    let terrain = level.queue_terrain(&[], false);
    level.write_terrain(terrain).await.unwrap();
    println!(
        "{waiting} chunks wait, {} MiB, written in {:?}",
        total >> 20,
        start.elapsed()
    );
    level.shutdown().await;
}
