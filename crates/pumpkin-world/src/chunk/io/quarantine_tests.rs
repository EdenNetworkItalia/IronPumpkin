//! Breaks region files that the server wrote, and checks that no stored byte is lost.

use std::{
    cell::{Cell, RefCell},
    collections::BTreeMap,
    fmt::Write as _,
    fs,
    ops::Range,
    path::{Path, PathBuf},
    sync::Arc,
};

use bytes::Bytes;
use futures::future::join_all;
use pumpkin_config::chunk::{AnvilChunkConfig, ChunkCompression, ChunkConfig, Compression};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::vector2::Vector2;
use tempfile::TempDir;

use super::{
    Dirtiable, FileIO, LoadedData, RegionFile,
    converter::convert_folder,
    file_manager::{ChunkFileManager, PathFromLevelFolder},
    region_chunk_index,
};
use crate::{
    chunk::{
        ChunkEntityData, ChunkReadingError, ChunkSerializingError,
        format::{
            anvil::{AnvilRegion, SingleChunkDataSerializer},
            linear::LinearV2File,
            pump::PumpFile,
        },
    },
    level::LevelFolder,
};

type Manager<R> = ChunkFileManager<R, ChunkEntityData>;
type Entities = Vec<NbtCompound>;
type Positions = [Vector2<i32>];
/// The bytes of each file of a folder, by name.
type Files = BTreeMap<String, Vec<u8>>;
/// Finds the place of each stored chunk in an intact region file.
type Records = fn(&[u8]) -> Vec<(usize, Range<usize>)>;

const REGION: Vector2<i32> = Vector2::new(0, 0);

struct Random(u64);

impl Random {
    fn next(&mut self) -> u64 {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        self.0
    }

    fn below(&mut self, end: usize) -> usize {
        (self.next() >> 16) as usize % end
    }
}

fn level_folder(root: &Path) -> LevelFolder {
    let folder = LevelFolder {
        root_folder: root.into(),
        dim_folder: root.into(),
        region_folder: root.join("region"),
        entities_folder: root.join("entities"),
        poi_folder: root.join("poi"),
    };
    fs::create_dir_all(&folder.entities_folder).unwrap();
    folder
}

/// Entities whose size does not shrink with compression.
fn entities(random: &mut Random, len: usize) -> Entities {
    let mut entity = NbtCompound::new();
    entity.put_string("id", "minecraft:chest_minecart".to_string());
    // The NBT reader takes no array of more than `pumpkin_nbt::MAX_ARRAY_LENGTH` elements.
    for start in (0..len).step_by(400_000) {
        let part = start..len.min(start + 400_000);
        let noise: Vec<i8> = part.map(|_| random.next() as i8).collect();
        entity.put(
            &format!("Items{start}"),
            NbtTag::ByteArray(noise.into_boxed_slice()),
        );
    }
    vec![entity]
}

fn entity_chunk(pos: Vector2<i32>, data: Entities) -> Arc<ChunkEntityData> {
    let chunk = ChunkEntityData::new(pos, data);
    chunk.mark_dirty(true);
    Arc::new(chunk)
}

async fn save<R: RegionFile>(
    manager: &Manager<R>,
    folder: &LevelFolder,
    pos: Vector2<i32>,
    data: Entities,
) -> bool {
    save_all(manager, folder, vec![(pos, data)]).await
}

/// One save, so one pair of syncs, for all `chunks`.
async fn save_all<R: RegionFile>(
    manager: &Manager<R>,
    folder: &LevelFolder,
    chunks: Vec<(Vector2<i32>, Entities)>,
) -> bool {
    let chunks = chunks
        .into_iter()
        .map(|(pos, data)| (pos, entity_chunk(pos, data)))
        .collect();
    manager.save_chunks(folder, chunks).await.is_ok()
}

/// What the level does with a chunk after a read.
enum Read {
    Loaded(Entities),
    /// The level makes a new chunk in its place.
    Generates,
    Refused(ChunkReadingError),
}

async fn read<R: RegionFile>(
    manager: &Manager<R>,
    folder: &LevelFolder,
    positions: &Positions,
) -> Vec<(Vector2<i32>, Read)> {
    let (send, mut recv) = tokio::sync::mpsc::channel(positions.len());
    manager.fetch_chunks(folder, positions, send).await;
    let mut chunks = Vec::new();
    while let Some(loaded) = recv.recv().await {
        chunks.push(match loaded {
            LoadedData::Loaded(chunk) => (
                Vector2::new(chunk.x, chunk.z),
                Read::Loaded(chunk.data.lock().unwrap().clone()),
            ),
            LoadedData::Missing(pos) => (pos, Read::Generates),
            LoadedData::Error((pos, err)) if generates(&err) => (pos, Read::Generates),
            LoadedData::Error((pos, err)) => (pos, Read::Refused(err)),
        });
    }
    assert_eq!(chunks.len(), positions.len(), "a chunk got no answer");
    chunks
}

const fn generates(err: &ChunkReadingError) -> bool {
    err.may_replace()
}

fn files(folder: &Path) -> Files {
    fs::read_dir(folder)
        .map(|entries| {
            entries
                .map(|entry| entry.unwrap())
                .filter(|entry| entry.file_type().unwrap().is_file())
                .map(|entry| {
                    let name = entry.file_name().to_string_lossy().into_owned();
                    (name, fs::read(entry.path()).unwrap())
                })
                .collect()
        })
        .unwrap_or_default()
}

/// The copies of single records that lie beside the regions of `folder`.
fn kept_records(folder: &Path) -> Files {
    files(&folder.join("corrupted"))
}

/// The copies of the whole region file.
fn kept_regions(folder: &Path) -> Files {
    files(folder)
        .into_iter()
        .filter(|(name, _)| name.starts_with("r.0.0_corrupted_"))
        .collect()
}

/// The place of each stored chunk in an intact Anvil region.
fn anvil_records(bytes: &[u8]) -> Vec<(usize, Range<usize>)> {
    (0..1024)
        .filter_map(|index| {
            let location = u32::from_be_bytes(bytes[index * 4..][..4].try_into().unwrap());
            let start = (location >> 8) as usize * 4096;
            (location != 0).then(|| (index, start..start + (location & 0xFF) as usize * 4096))
        })
        .collect()
}

/// The place of each stored chunk in an intact Pump region.
fn pump_records(bytes: &[u8]) -> Vec<(usize, Range<usize>)> {
    (0..1024)
        .filter_map(|index| {
            let entry = &bytes[256 + index * 8..][..8];
            let start = u32::from_be_bytes(entry[..4].try_into().unwrap()) as usize * 256;
            let len = u32::from_be_bytes(entry[4..].try_into().unwrap()) as usize;
            (len != 0).then(|| (index, start..start + len))
        })
        .collect()
}

/// A chunk of a Linear region has no place of its own: its bucket is compressed as one.
fn linear_records(bytes: &[u8]) -> Vec<(usize, Range<usize>)> {
    (0..1024).map(|index| (index, 0..bytes.len())).collect()
}

struct World {
    files: Files,
    chunks: BTreeMap<(i32, i32), Entities>,
    records: BTreeMap<usize, Range<usize>>,
}

/// A region with chunks of many sizes and with the holes of chunks that were saved again.
async fn world<R: RegionFile<Config: Default>>(records: Records, external: bool) -> World {
    let dir = TempDir::new().unwrap();
    let folder = level_folder(dir.path());
    let manager = Manager::<R>::new(R::Config::default());
    let mut random = Random(0x0279_0279);
    let mut chunks = BTreeMap::new();
    for round in 0..3 {
        let mut saved = Vec::new();
        for index in 0..60 {
            if round > 0 && random.below(3) != 0 {
                continue;
            }
            let pos = Vector2::new(index % 20, index / 20 * 7);
            let len = match (external, index) {
                (true, 17) => 1_200_000,
                _ => random.below(14_000),
            };
            let data = entities(&mut random, len);
            chunks.insert((pos.x, pos.y), data.clone());
            saved.push((pos, data));
        }
        for chunks in saved.chunks(10) {
            assert!(save_all(&manager, &folder, chunks.to_vec()).await);
        }
        manager.flush_all().await;
    }
    let files = files(&folder.entities_folder);
    let region = &files[&R::file_name(REGION)];
    World {
        records: records(region).into_iter().collect(),
        files,
        chunks,
    }
}

/// Breaks 1 to 3 places of a file: half of them in the first `header` bytes.
fn break_bytes(bytes: &mut Vec<u8>, header: usize, random: &mut Random) -> String {
    let mut story = String::new();
    for _ in 0..=random.below(3) {
        if bytes.is_empty() {
            break;
        }
        let end = if random.below(2) == 0 {
            header.min(bytes.len())
        } else {
            bytes.len()
        };
        let at = random.below(end);
        let len = 1 + random.below(600).min(bytes.len() - at - 1);
        let kind = random.below(8);
        match kind {
            0 => bytes.truncate(at),
            1 => bytes[at..at + len].fill(0),
            2 => bytes[at..at + len].fill_with(|| random.next() as u8),
            3 => bytes[at] = random.next() as u8,
            _ => bytes[at] ^= 1 << random.below(8),
        }
        write!(story, " kind {kind} at {at} len {len};").unwrap();
    }
    story
}

/// Runs a server on a broken region: a save of another chunk first, two reads of each chunk at
/// the same time, new chunks in place of those that do not read, then saves that fill the holes.
async fn no_byte_is_lost<R: RegionFile<Config: Default>>(world: &World, header: usize, seed: u64) {
    let mut random = Random(seed.wrapping_mul(0x9E37_79B9_7F4A_7C15) | 1);
    let dir = TempDir::new().unwrap();
    let folder = level_folder(dir.path());
    let entities_folder = &folder.entities_folder;
    let name = R::file_name(REGION);
    let mut broken = world.files.clone();
    let story = break_bytes(broken.get_mut(&name).unwrap(), header, &mut random);
    for (name, bytes) in &broken {
        fs::write(entities_folder.join(name), bytes).unwrap();
    }
    let case = format!("seed {seed}:{story}");
    if broken[&name].is_empty() {
        return;
    }

    let manager = Manager::<R>::new(R::Config::default());
    let filler = |x: i32| Vector2::new(x, 31);
    let data = entities(&mut random, 9000);
    let wrote = save(&manager, &folder, filler(0), data).await;
    let positions: Vec<_> = world
        .chunks
        .keys()
        .map(|&(x, z)| Vector2::new(x, z))
        .collect();
    let (first, second) = tokio::join!(
        read(&manager, &folder, &positions),
        read(&manager, &folder, &positions)
    );
    let mut generated = Vec::new();
    for (pos, chunk) in first {
        match chunk {
            Read::Loaded(_) => {}
            Read::Generates => generated.push((pos, Vec::new())),
            Read::Refused(err) => assert!(!err.can_pass(), "{case}: {err}"),
        }
    }
    drop(second);
    assert!(
        save_all(&manager, &folder, generated).await,
        "{case}: a chunk generated without a safe copy"
    );
    for batch in [1..5, 5..9, 9..12] {
        let fillers = batch
            .map(|x| (filler(x), entities(&mut random, 500 * x as usize)))
            .collect();
        save_all(&manager, &folder, fillers).await;
    }
    manager.flush_all().await;
    drop(manager);

    let kept_whole = kept_regions(entities_folder)
        .into_values()
        .collect::<Vec<_>>();
    assert!(kept_whole.len() <= 1, "{case}: {} copies", kept_whole.len());
    let now = files(entities_folder);
    if !wrote {
        assert_eq!(now[&name], broken[&name], "{case}: a refused file changed");
        return;
    }
    if kept_whole.contains(&broken[&name]) {
        return;
    }
    assert!(kept_whole.is_empty(), "{case}: the copy differs");

    let kept = kept_records(entities_folder);
    let manager = Manager::<R>::new(R::Config::default());
    for (pos, chunk) in read(&manager, &folder, &positions).await {
        if matches!(&chunk, Read::Loaded(data) if *data == world.chunks[&(pos.x, pos.y)]) {
            continue;
        }
        let record = world.records[&region_chunk_index(pos)].clone();
        let stored = broken[&name].get(record.clone()).unwrap_or_default();
        assert!(
            !stored.is_empty(),
            "{case}: a cut chunk {pos:?} without a copy"
        );
        assert!(
            now[&name].get(record) == Some(stored)
                || kept.values().any(|bytes| bytes.starts_with(stored)),
            "{case}: the bytes of chunk {pos:?} are gone"
        );
    }
}

async fn break_many<R: RegionFile<Config: Default>>(
    records: Records,
    external: bool,
    header: usize,
    seeds: u64,
) {
    let world = world::<R>(records, external).await;
    // The cases mostly wait for the syncs of the disk, so ten of them run at once.
    for first in (1..=seeds).step_by(10) {
        let cases = first..=seeds.min(first + 9);
        join_all(cases.map(|seed| no_byte_is_lost::<R>(&world, header, seed))).await;
    }
}

#[tokio::test]
async fn a_broken_anvil_region_loses_no_byte() {
    break_many::<AnvilRegion>(anvil_records, false, 8192, 100).await;
}

/// With a chunk of more than 1 MiB, which takes most of the time of the test.
#[tokio::test]
async fn a_broken_anvil_region_with_an_external_chunk_loses_no_byte() {
    break_many::<AnvilRegion>(anvil_records, true, 8192, 50).await;
}

#[tokio::test]
async fn a_broken_pump_region_loses_no_byte() {
    break_many::<PumpFile>(pump_records, false, 33 * 256, 100).await;
}

#[tokio::test]
async fn a_broken_linear_region_loses_no_byte() {
    break_many::<LinearV2File>(linear_records, false, 26 + 128 + 1 + 4 * 13, 100).await;
}

/// The stored region of `world` in a new folder, changed by `change`.
fn stored<R: RegionFile>(
    world: &World,
    change: impl FnOnce(&mut Vec<u8>),
) -> (TempDir, LevelFolder, PathBuf, Vec<u8>) {
    let dir = TempDir::new().unwrap();
    let folder = level_folder(dir.path());
    let mut files = world.files.clone();
    let name = R::file_name(REGION);
    change(files.get_mut(&name).unwrap());
    for (name, bytes) in &files {
        fs::write(folder.entities_folder.join(name), bytes).unwrap();
    }
    let path = folder.entities_folder.join(&name);
    let bytes = files.remove(&name).unwrap();
    (dir, folder, path, bytes)
}

/// Saves a chunk that has nothing to do with the damage: the whole file has a copy before that.
async fn a_neighbour_save_copies_the_region_first<R: RegionFile<Config: Default>>(
    world: &World,
    what: &str,
    change: &dyn Fn(&mut Vec<u8>),
) {
    let (_dir, folder, path, broken) = stored::<R>(world, change);
    let manager = Manager::<R>::new(R::Config::default());
    assert!(save(&manager, &folder, Vector2::new(31, 31), Vec::new()).await);
    manager.flush_all().await;
    assert_ne!(
        fs::read(&path).unwrap(),
        broken,
        "{what}: nothing was saved"
    );
    let kept: Vec<_> = kept_regions(&folder.entities_folder)
        .into_values()
        .collect();
    assert!(kept == [broken], "{what}: {} copies", kept.len());

    // The next run does not copy the region again.
    let manager = Manager::<R>::new(R::Config::default());
    assert!(save(&manager, &folder, Vector2::new(30, 31), Vec::new()).await);
    manager.flush_all().await;
    assert_eq!(kept_regions(&folder.entities_folder).len(), 1, "{what}");
}

#[tokio::test]
async fn a_damaged_anvil_header_is_copied_before_the_first_write() {
    let world = world::<AnvilRegion>(anvil_records, false).await;
    let index = *world.records.keys().next().unwrap();
    let entry = index * 4;
    let other = *world.records.keys().nth(5).unwrap() * 4;
    let test = a_neighbour_save_copies_the_region_first::<AnvilRegion>;
    test(&world, "a cut header", &|bytes| bytes.truncate(5000)).await;
    test(&world, "a cut record", &|bytes| bytes.truncate(40_000)).await;
    test(&world, "a sector in the header", &|bytes| {
        bytes[entry..entry + 3].copy_from_slice(&[0, 0, 1]);
    })
    .await;
    test(&world, "a sector after the end", &|bytes| {
        bytes[entry] = 0x40;
    })
    .await;
    let long = world.records.iter().find(|(_, record)| record.len() > 4096);
    let long = *long.unwrap().0 * 4;
    test(&world, "a record longer than its sectors", &|bytes| {
        bytes[long + 3] -= 1;
    })
    .await;
    test(&world, "an entry without sectors", &|bytes| {
        bytes[entry + 3] = 0;
    })
    .await;
    test(&world, "two entries for one record", &|bytes| {
        bytes.copy_within(other..other + 4, entry);
    })
    .await;
    test(&world, "an empty table", &|bytes| bytes[..8192].fill(0)).await;
}

#[tokio::test]
async fn a_damaged_pump_table_is_copied_before_the_first_write() {
    let world = world::<PumpFile>(pump_records, false).await;
    let entry = 256 + *world.records.keys().next().unwrap() * 8;
    let other = 256 + *world.records.keys().nth(5).unwrap() * 8;
    let test = a_neighbour_save_copies_the_region_first::<PumpFile>;
    test(&world, "a cut header", &|bytes| bytes.truncate(5000)).await;
    test(&world, "a broken signature", &|bytes| bytes[1] = 0).await;
    test(&world, "an offset after the end", &|bytes| {
        bytes[entry] = 0x40;
    })
    .await;
    test(&world, "two entries for one record", &|bytes| {
        bytes.copy_within(other..other + 8, entry);
    })
    .await;
    test(&world, "an entry without a length", &|bytes| {
        bytes[entry + 4..entry + 8].fill(0);
    })
    .await;
    test(&world, "an empty table", &|bytes| {
        bytes[256..33 * 256].fill(0);
    })
    .await;
}

#[tokio::test]
async fn a_damaged_linear_file_is_copied_before_the_first_write() {
    let world = world::<LinearV2File>(linear_records, false).await;
    let test = a_neighbour_save_copies_the_region_first::<LinearV2File>;
    test(&world, "a wrong bucket hash", &|bytes| bytes[155 + 5] ^= 1).await;
    test(&world, "a broken bucket", &|bytes| bytes[300] ^= 1).await;
    test(&world, "a cut file", &|bytes| {
        bytes.truncate(bytes.len() * 2 / 3);
    })
    .await;
    test(&world, "a broken signature", &|bytes| bytes[0] = 0).await;
    test(&world, "a broken footer", &|bytes| {
        *bytes.last_mut().unwrap() ^= 1;
    })
    .await;
}

/// The storage is away for a moment (a mount that comes back, a file that an administrator puts
/// back), so the open finds no file, and chunks generate.
#[tokio::test]
async fn a_region_that_comes_back_after_the_open_loses_no_chunk() {
    async fn comes_back<R: RegionFile<Config: Default>>(records: Records) {
        let world = world::<R>(records, false).await;
        let (_dir, folder, path, stored) = stored::<R>(&world, |_| {});
        let away = path.with_extension("away");
        fs::rename(&path, &away).unwrap();
        let manager = Manager::<R>::new(R::Config::default());
        let (new, replaced) = (Vector2::new(31, 31), Vector2::new(3, 0));
        for (_, chunk) in read(&manager, &folder, &[new, replaced]).await {
            assert!(matches!(chunk, Read::Generates));
        }
        // The last moment before the first write: another open of the region meets the file.
        let mut late = R::open(&path, REGION).unwrap();
        let nbt = R::serialize_chunk(&*entity_chunk(new, Vec::new())).unwrap();
        late.stage_chunk(0, R::encode_chunk(nbt, &R::Config::default()).unwrap());
        fs::rename(&away, &path).unwrap();
        assert!(late.flush(true).is_err());
        assert!(fs::read(&path).unwrap() == stored);

        let mut random = Random(4);
        let work = entities(&mut random, 3000);
        assert!(save(&manager, &folder, new, work.clone()).await);
        assert!(save(&manager, &folder, replaced, work.clone()).await);
        manager.flush_all().await;
        let kept: Vec<_> = kept_regions(&folder.entities_folder)
            .into_values()
            .collect();
        assert!(kept == [stored], "{} copies", kept.len());
        let mut expected = world.chunks.clone();
        expected.insert((new.x, new.y), work.clone());
        expected.insert((replaced.x, replaced.y), work);
        let positions: Vec<_> = expected.keys().map(|&(x, z)| Vector2::new(x, z)).collect();
        let manager = Manager::<R>::new(R::Config::default());
        for (pos, chunk) in read(&manager, &folder, &positions).await {
            assert!(
                matches!(chunk, Read::Loaded(data) if data == expected[&(pos.x, pos.y)]),
                "{pos:?}"
            );
        }
    }
    comes_back::<AnvilRegion>(anvil_records).await;
    comes_back::<PumpFile>(pump_records).await;
    comes_back::<LinearV2File>(linear_records).await;
}

/// The chunks that were saved while the region was away are not lost, and the stored ones load
/// again without a save.
#[tokio::test]
async fn a_linear_region_that_comes_back_keeps_the_waiting_chunks() {
    let world = world::<LinearV2File>(linear_records, false).await;
    let (_dir, folder, path, _) = stored::<LinearV2File>(&world, |_| {});
    let away = path.with_extension("away");
    fs::rename(&path, &away).unwrap();
    let manager = Manager::<LinearV2File>::new(());
    let new = Vector2::new(31, 31);
    let work = entities(&mut Random(4), 3000);
    assert!(save(&manager, &folder, new, work.clone()).await);
    fs::rename(&away, &path).unwrap();
    let stored = Vector2::new(3, 0);
    for (pos, chunk) in read(&manager, &folder, &[new, stored]).await {
        let expected = if pos == new {
            &work
        } else {
            &world.chunks[&(3, 0)]
        };
        assert!(matches!(&chunk, Read::Loaded(data) if data == expected));
    }
    manager.flush_all().await;
    let manager = Manager::<LinearV2File>::new(());
    for (pos, chunk) in read(&manager, &folder, &[new, stored]).await {
        let expected = if pos == new {
            &work
        } else {
            &world.chunks[&(3, 0)]
        };
        assert!(matches!(&chunk, Read::Loaded(data) if data == expected));
    }
}

/// The readable chunks of a file with a broken signature still load.
#[tokio::test]
async fn a_broken_signature_does_not_cost_the_chunks() {
    async fn all_load<R: RegionFile<Config: Default>>(world: &World) {
        let (_dir, folder, ..) = stored::<R>(world, |bytes| bytes[0] ^= 1);
        let manager = Manager::<R>::new(R::Config::default());
        let positions: Vec<_> = world
            .chunks
            .keys()
            .map(|&(x, z)| Vector2::new(x, z))
            .collect();
        for (pos, chunk) in read(&manager, &folder, &positions).await {
            assert!(
                matches!(chunk, Read::Loaded(data) if data == world.chunks[&(pos.x, pos.y)]),
                "{pos:?}"
            );
        }
    }
    all_load::<PumpFile>(&world::<PumpFile>(pump_records, false).await).await;
    all_load::<LinearV2File>(&world::<LinearV2File>(linear_records, false).await).await;
}

/// The file loads no chunk, takes no save, and does not change.
async fn is_refused<R: RegionFile<Config: Default>>(folder: &LevelFolder) {
    let path = folder.entities_folder.join(R::file_name(REGION));
    let stored = fs::read(&path).unwrap();
    let manager = Manager::<R>::new(R::Config::default());
    let pos = Vector2::new(0, 0);
    for (_, chunk) in read(&manager, folder, &[pos, Vector2::new(31, 31)]).await {
        assert!(matches!(chunk, Read::Refused(err) if err.is_unsupported_version()));
    }
    assert!(!save(&manager, folder, pos, Vec::new()).await);
    manager.flush_all().await;
    assert!(fs::read(&path).unwrap() == stored);
    assert_eq!(files(&folder.entities_folder).len(), 1);
}

/// The version of a region file says that another server wrote it. That is no damage.
#[tokio::test]
async fn a_region_of_another_version_is_refused_and_does_not_change() {
    let world_pump = world::<PumpFile>(pump_records, false).await;
    for (at, version) in [(7, 0), (7, 2), (7, 3), (7, 255), (4, 1)] {
        let (_dir, folder, ..) = stored::<PumpFile>(&world_pump, |bytes| bytes[at] = version);
        is_refused::<PumpFile>(&folder).await;
    }
    let world_linear = world::<LinearV2File>(linear_records, false).await;
    for version in [0, 1, 3, 255] {
        let (_dir, folder, ..) = stored::<LinearV2File>(&world_linear, |bytes| bytes[8] = version);
        is_refused::<LinearV2File>(&folder).await;
    }
}

/// The layout that `LinearPaper`, `LinearPurpur`, `Kaiiju` and `Leaves` write.
fn classic_linear(version: u8, level: u8) -> Vec<u8> {
    let signature = 0xc3ff_1318_3cca_9d9au64.to_be_bytes();
    let mut random = Random(77);
    let stream: Vec<u8> = (0..60_000).map(|_| random.next() as u8).collect();
    let mut file = signature.to_vec();
    file.push(version);
    file.extend_from_slice(&1_700_000_000u64.to_be_bytes());
    file.push(level);
    file.extend_from_slice(&300u16.to_be_bytes());
    file.extend_from_slice(&(stream.len() as u32).to_be_bytes());
    file.extend_from_slice(&[0; 8]);
    file.extend_from_slice(&stream);
    file.extend_from_slice(&signature);
    file
}

#[tokio::test]
async fn a_classic_linear_region_is_refused_and_does_not_change() {
    // The level lies where v2 has the grid size: 1 is also a valid grid size.
    for (version, level) in [(1, 1), (2, 1), (2, 6)] {
        let dir = TempDir::new().unwrap();
        let folder = level_folder(dir.path());
        let path = folder.entities_folder.join("r.0.0.linear");
        let file = classic_linear(version, level);
        fs::write(&path, &file).unwrap();
        is_refused::<LinearV2File>(&folder).await;
        // The converter stops before it takes the file for a damaged one.
        assert!(convert_folder(&folder.entities_folder, &ChunkConfig::Pump, true).is_err());
        assert!(fs::read(&path).unwrap() == file);
    }
}

/// An intact v2 file may have the length that its bytes name in the classic layout.
#[test]
fn a_v2_region_with_the_length_of_a_classic_one_opens() {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join("r.1.0.linear");
    let mut random = Random(78);
    // The classic length of a file for region 1, 0.
    let target = 32 + 65_536 + 8;
    let mut len = 65_000;
    let mut opened = false;
    for _ in 0..40 {
        let _ = fs::remove_file(&path);
        let mut region = LinearV2File::open(&path, Vector2::new(1, 0)).unwrap();
        let nbt: Vec<u8> = (0..len).map(|_| random.next() as u8).collect();
        region.stage_chunk(0, nbt.into());
        region.flush(true).unwrap();
        let written = fs::metadata(&path).unwrap().len() as i64;
        if written == target {
            let region = LinearV2File::open(&path, Vector2::new(1, 0)).unwrap();
            assert!(!region.guard().is_damaged() && region.has_chunk(0));
            opened = true;
            break;
        }
        len = (len as i64 + target - written) as usize;
    }
    assert!(opened, "no file of this length");
}

/// The chunk at `index` of an Anvil region, with a broken byte in the middle of its data.
fn break_record(world: &World, index: usize) -> impl FnOnce(&mut Vec<u8>) + use<> {
    let record = world.records[&index].clone();
    move |bytes| bytes[record.start + 200] ^= 0xFF
}

/// Several readers and a writer meet one broken record: it has one copy, byte for byte, and the
/// external file of a large chunk has one too.
#[tokio::test]
async fn a_broken_record_has_one_copy() {
    let world = world::<AnvilRegion>(anvil_records, true).await;
    let small = Vector2::new(3, 0);
    let large = Vector2::new(17, 0);
    let external = "c.17.0.mcc";
    let (_dir, folder, path, broken) =
        stored::<AnvilRegion>(&world, break_record(&world, region_chunk_index(small)));
    let mut external_bytes = world.files[external].clone();
    external_bytes[5000] ^= 0xFF;
    fs::write(folder.entities_folder.join(external), &external_bytes).unwrap();

    let manager = Manager::<AnvilRegion>::new(AnvilChunkConfig::default());
    let positions = [small, large];
    let (first, second, third, _) = tokio::join!(
        read(&manager, &folder, &positions),
        read(&manager, &folder, &positions),
        read(&manager, &folder, &positions),
        save(&manager, &folder, Vector2::new(31, 31), Vec::new()),
    );
    for (pos, chunk) in first.into_iter().chain(second).chain(third) {
        assert!(matches!(chunk, Read::Generates), "{pos:?}");
        assert!(save(&manager, &folder, pos, Vec::new()).await);
    }
    manager.flush_all().await;

    assert!(!folder.entities_folder.join(external).exists());
    let record = |pos| broken[world.records[&region_chunk_index(pos)].clone()].to_vec();
    let mut kept: Vec<_> = kept_records(&folder.entities_folder).into_iter().collect();
    kept.sort_by_key(|(name, _)| !name.starts_with("c.3.0."));
    let (names, bytes): (Vec<_>, Vec<_>) = kept.into_iter().unzip();
    assert_eq!(names.len(), 3, "{names:?}");
    assert!(names[0].starts_with("c.3.0."));
    assert!(bytes[0] == record(small));
    assert!(bytes[1..].contains(&record(large)));
    assert!(bytes[1..].contains(&external_bytes));
    assert!(kept_regions(&folder.entities_folder).is_empty());
    assert_ne!(fs::read(path).unwrap(), broken);
}

/// A mod or another server can read the record. The chunk does not generate, and its record
/// survives the saves of its neighbours and the repair of a damaged table.
#[tokio::test]
async fn a_record_with_an_unknown_compression_stays_in_the_region() {
    let world = world::<AnvilRegion>(anvil_records, false).await;
    let pos = Vector2::new(3, 0);
    let index = region_chunk_index(pos);
    let record = world.records[&index].clone();
    for (compression, shared) in [(127, false), (9, false), (0, false), (127, true)] {
        let (_dir, folder, path, broken) = stored::<AnvilRegion>(&world, |bytes| {
            bytes[record.start + 4] = compression;
            if shared {
                // An earlier entry takes the sectors, so the repair moves the chunk.
                bytes.copy_within(index * 4..index * 4 + 4, 0);
            }
        });
        let bytes = &broken[record.clone()];
        let manager = Manager::<AnvilRegion>::new(AnvilChunkConfig::default());
        for x in 20..25 {
            let chunk = read(&manager, &folder, &[pos]).await.remove(0).1;
            assert!(
                matches!(chunk, Read::Refused(err) if !err.can_pass()),
                "type {compression}: the chunk generates again"
            );
            let data = entities(&mut Random(x), 9000);
            assert!(save(&manager, &folder, Vector2::new(x as i32, 31), data).await);
        }
        manager.flush_all().await;
        let now = fs::read(&path).unwrap();
        let (_, place) = anvil_records(&now)
            .into_iter()
            .find(|(at, _)| *at == index)
            .unwrap();
        assert!(now[place] == *bytes, "type {compression}, shared {shared}");
        assert!(kept_records(&folder.entities_folder).is_empty());
    }
}

/// Regions that are not damaged: other compressions, an unpadded end, other sector orders, an
/// empty file, an empty header, and a pump file without the hash.
#[tokio::test]
async fn healthy_regions_are_not_damaged() {
    fn damaged<R: RegionFile>(path: &Path) -> bool {
        let region = R::open(path, REGION).unwrap();
        region.check_before_write().unwrap();
        region.guard().is_damaged()
    }
    for algorithm in [Compression::GZip, Compression::ZLib, Compression::LZ4] {
        let config = AnvilChunkConfig {
            compression: ChunkCompression {
                algorithm,
                level: 6,
            },
        };
        let dir = TempDir::new().unwrap();
        let folder = level_folder(dir.path());
        let manager = Manager::<AnvilRegion>::new(config);
        let mut random = Random(5);
        let data = entities(&mut random, 9000);
        assert!(save(&manager, &folder, REGION, data.clone()).await);
        manager.flush_all().await;
        let manager = Manager::<AnvilRegion>::new(AnvilChunkConfig::default());
        let chunk = read(&manager, &folder, &[REGION]).await.remove(0).1;
        assert!(matches!(chunk, Read::Loaded(got) if got == data));
        assert!(!damaged::<AnvilRegion>(
            &folder.entities_folder.join("r.0.0.mca")
        ));
    }

    let world_anvil = world::<AnvilRegion>(anvil_records, false).await;
    let last = world_anvil
        .records
        .values()
        .max_by_key(|r| r.end)
        .unwrap()
        .clone();
    let (_dir, _folder, path, _) = stored::<AnvilRegion>(&world_anvil, |bytes| {
        let len = u32::from_be_bytes(bytes[last.start..last.start + 4].try_into().unwrap());
        bytes.truncate(last.start + 4 + len as usize);
        assert_ne!(bytes.len() % 4096, 0);
    });
    assert!(!damaged::<AnvilRegion>(&path), "an unpadded end");

    let dir = TempDir::new().unwrap();
    let path = dir.path().join("r.0.0.mca");
    for len in [0, 8192] {
        fs::write(&path, vec![0; len]).unwrap();
        assert!(!damaged::<AnvilRegion>(&path), "{len} bytes");
    }
    let world_pump = world::<PumpFile>(pump_records, false).await;
    let (_dir, _folder, path, _) = stored::<PumpFile>(&world_pump, |bytes| bytes[16..24].fill(0));
    assert!(!damaged::<PumpFile>(&path), "a pump file without the hash");
}

type SyncFile<'a> = &'a dyn Fn(&fs::File) -> std::io::Result<()>;

/// The changes from `disk` to `now` reach the disk in any order until the next sync. In each
/// order, the table there must name whole chunks.
fn assert_safe_cut(disk: &[u8], now: &[u8], header: usize, records: Records) {
    let mut tables = vec![disk];
    if disk.get(..header) != now.get(..header) {
        tables.push(now);
    }
    for table in tables {
        if table.len() < header {
            continue;
        }
        for (index, record) in records(table) {
            let stored = now.get(record.clone());
            assert!(
                stored.is_some() && stored == disk.get(record.clone()),
                "a cut loses the chunk at index {index}, {record:?}"
            );
        }
    }
}

fn a_cut_between_two_syncs_loses_no_chunk<R: RegionFile<Config: Default>>(
    records: Records,
    header: usize,
    flush: fn(&mut R, bool, SyncFile<'_>) -> std::io::Result<()>,
) {
    let dir = TempDir::new().unwrap();
    let path = dir.path().join(R::file_name(REGION));
    let mut region = R::open(&path, REGION).unwrap();
    let mut random = Random(0x279);
    let mut expected = BTreeMap::new();
    let disk = RefCell::new(Vec::new());
    for round in 0..150 {
        for _ in 0..random.below(12) {
            let index = random.below(60);
            let nbt: Bytes = (0..random.below(14_000))
                .map(|_| random.next() as u8)
                .collect();
            expected.insert(index, nbt.clone());
            region.stage_chunk(index, R::encode_chunk(nbt, &R::Config::default()).unwrap());
        }
        // The first or the second sync of some flushes fails.
        let fails = if round < 149 { random.below(8) } else { 8 };
        let syncs = Cell::new(0);
        let sync_file = |_: &fs::File| {
            let now = fs::read(&path).unwrap();
            assert_safe_cut(&disk.borrow(), &now, header, records);
            if syncs.replace(syncs.get() + 1) == fails {
                return Err(std::io::Error::other("no sync"));
            }
            *disk.borrow_mut() = now;
            Ok(())
        };
        let sync = round == 149 || random.below(3) != 0;
        let result = flush(&mut region, sync, &sync_file);
        assert!(result.is_ok() || syncs.get() > fails);
        if let Ok(now) = fs::read(&path) {
            assert_safe_cut(&disk.borrow(), &now, header, records);
        }
    }
    assert!(fs::read(&path).unwrap()[..header] == disk.borrow()[..header]);
    let region = R::open(&path, REGION).unwrap();
    region.check_before_write().unwrap();
    assert!(!region.guard().is_damaged());
    for (index, nbt) in expected {
        let raw = region.read_chunk(index).unwrap().unwrap();
        assert!(R::decode_chunk(raw).unwrap() == nbt);
    }
}

#[test]
fn a_cut_during_an_anvil_flush_loses_no_chunk() {
    a_cut_between_two_syncs_loses_no_chunk::<AnvilRegion>(
        anvil_records,
        8192,
        |region, sync, sync_file| region.flush_with_sync(sync, sync_file),
    );
}

#[test]
fn a_cut_during_a_pump_flush_loses_no_chunk() {
    a_cut_between_two_syncs_loses_no_chunk::<PumpFile>(
        pump_records,
        33 * 256,
        |region, sync, sync_file| region.flush_with_sync(sync, sync_file),
    );
}

/// The repair takes a chunk that shares its sectors out of the table, to write it to others.
#[tokio::test]
async fn a_kill_after_a_deletion_keeps_the_moved_chunk() {
    async fn deletes<R: RegionFile<Config: Default>>(
        records: Records,
        entry: fn(usize) -> Range<usize>,
    ) {
        let world = world::<R>(records, false).await;
        let indices: Vec<_> = world.records.keys().copied().collect();
        let (first, shared, other) = (indices[0], indices[5], indices[7]);
        for deleted in [other, first, shared] {
            let (_dir, _folder, path, _) = stored::<R>(&world, |bytes| {
                bytes.copy_within(entry(shared), entry(first).start);
            });
            let mut region = R::open(&path, REGION).unwrap();
            assert!(region.delete_chunk(deleted).unwrap());
            drop(region);
            let region = R::open(&path, REGION).unwrap();
            region.check_before_write().unwrap();
            assert!(!region.guard().is_damaged());
            for index in [first, shared, other] {
                assert_eq!(region.has_chunk(index), index != deleted, "{index}");
            }
        }
    }
    deletes::<AnvilRegion>(anvil_records, |index| index * 4..index * 4 + 4).await;
    deletes::<PumpFile>(pump_records, |index| 256 + index * 8..264 + index * 8).await;
}

/// Decodes each chunk but the one at 3, 0.
struct Panics(Vector2<i32>);

impl Dirtiable for Panics {
    fn is_dirty(&self) -> bool {
        false
    }

    fn mark_dirty(&self, _: bool) {}
}

impl PathFromLevelFolder for Panics {
    fn file_path(folder: &LevelFolder, file_name: &str) -> PathBuf {
        folder.entities_folder.join(file_name)
    }
}

impl SingleChunkDataSerializer for Panics {
    fn to_bytes(&self) -> Result<Bytes, ChunkSerializingError> {
        Ok(Bytes::new())
    }

    fn from_bytes(_: &Bytes, pos: Vector2<i32>) -> Result<Self, ChunkReadingError> {
        assert!(pos != Vector2::new(3, 0), "a decoder panics on this chunk");
        Ok(Self(pos))
    }

    fn position(&self) -> (i32, i32) {
        (self.0.x, self.0.y)
    }
}

/// The chunk is refused, and the server and the other chunks of the read live.
#[tokio::test(flavor = "multi_thread")]
async fn a_panic_of_a_decoder_refuses_the_chunk() {
    let world = world::<AnvilRegion>(anvil_records, false).await;
    let (_dir, folder, path, stored) = stored::<AnvilRegion>(&world, |_| {});
    let manager = ChunkFileManager::<AnvilRegion, Panics>::new(AnvilChunkConfig::default());
    let positions = [Vector2::new(2, 0), Vector2::new(3, 0), Vector2::new(4, 0)];
    for _ in 0..2 {
        let (send, mut recv) = tokio::sync::mpsc::channel(positions.len());
        manager.fetch_chunks(&folder, &positions, send).await;
        let mut answers = 0;
        while let Some(answer) = recv.recv().await {
            answers += 1;
            match answer {
                LoadedData::Loaded(chunk) => assert_ne!(chunk.0, positions[1]),
                LoadedData::Missing(pos) => panic!("{pos:?} generates"),
                LoadedData::Error((pos, err)) => {
                    assert!(pos == positions[1] && !generates(&err));
                }
            }
        }
        assert_eq!(answers, positions.len());
    }
    assert!(fs::read(path).unwrap() == stored);
    assert!(kept_records(&folder.entities_folder).is_empty());
}

/// The chunks of a source that the converter cannot read stay on the disk.
#[tokio::test]
async fn a_damaged_source_survives_the_conversion() {
    async fn converts<R: RegionFile<Config: Default>>(
        world: &World,
        target: &ChunkConfig,
        what: &str,
        change: impl FnOnce(&mut Vec<u8>),
    ) {
        let (_dir, folder, path, broken) = stored::<R>(world, change);
        let entities_folder = &folder.entities_folder;
        convert_folder(entities_folder, target, true).unwrap();
        assert!(!path.exists(), "{what}: the source is still a region");
        let kept: Vec<_> = kept_regions(entities_folder).into_values().collect();
        assert!(kept == [broken], "{what}: {} copies", kept.len());
        let external = world
            .files
            .iter()
            .filter(|(name, _)| name.starts_with("c."));
        for (name, bytes) in external {
            let kept = kept_records(entities_folder);
            assert!(
                files(entities_folder).get(name) == Some(bytes)
                    || kept.values().any(|kept| kept == bytes),
                "{what}: {name} is gone"
            );
        }

        // The readable chunks are converted.
        let manager = Manager::<LinearV2File>::new(());
        let positions: Vec<_> = world
            .chunks
            .keys()
            .map(|&(x, z)| Vector2::new(x, z))
            .collect();
        let mut lost = Vec::new();
        for (pos, chunk) in read(&manager, &folder, &positions).await {
            match chunk {
                Read::Loaded(data) if data == world.chunks[&(pos.x, pos.y)] => {}
                Read::Loaded(data) => lost.push((pos, format!("{} other entities", data.len()))),
                Read::Generates => lost.push((pos, "generates".to_string())),
                Read::Refused(err) => lost.push((pos, err.to_string())),
            }
        }
        assert_eq!(
            lost,
            [(Vector2::new(3, 0), "generates".to_string())],
            "{what}"
        );
    }

    let world_anvil = world::<AnvilRegion>(anvil_records, true).await;
    let index = region_chunk_index(Vector2::new(3, 0));
    let linear = ChunkConfig::Linear;
    converts::<AnvilRegion>(
        &world_anvil,
        &linear,
        "a broken record",
        break_record(&world_anvil, index),
    )
    .await;
    converts::<AnvilRegion>(&world_anvil, &linear, "a broken entry", |bytes| {
        bytes[index * 4] = 0x40;
    })
    .await;
    let world_pump = world::<PumpFile>(pump_records, false).await;
    converts::<PumpFile>(
        &world_pump,
        &linear,
        "a broken pump record",
        break_record(&world_pump, index),
    )
    .await;
}

/// A broken chunk in the target does not hide the readable one of an older source.
#[tokio::test]
async fn the_conversion_replaces_a_broken_chunk_of_the_target() {
    let world_anvil = world::<AnvilRegion>(anvil_records, false).await;
    let world_pump = world::<PumpFile>(pump_records, false).await;
    let pos = Vector2::new(3, 0);
    let index = region_chunk_index(pos);
    let (_dir, folder, _, _) = stored::<AnvilRegion>(&world_anvil, |_| {});
    let target = folder.entities_folder.join(PumpFile::file_name(REGION));
    let mut broken = world_pump.files[&PumpFile::file_name(REGION)].clone();
    break_record(&world_pump, index)(&mut broken);
    fs::write(&target, &broken).unwrap();
    let newer = std::time::SystemTime::now() + std::time::Duration::from_secs(60);
    fs::File::options()
        .write(true)
        .open(&target)
        .unwrap()
        .set_modified(newer)
        .unwrap();

    convert_folder(&folder.entities_folder, &ChunkConfig::Pump, true).unwrap();
    let manager = Manager::<PumpFile>::new(());
    let chunks = read(&manager, &folder, &[pos]).await;
    assert!(matches!(&chunks[0].1, Read::Loaded(data) if *data == world_anvil.chunks[&(3, 0)]));
    let record = &broken[world_pump.records[&index].clone()];
    assert!(
        kept_records(&folder.entities_folder)
            .values()
            .any(|kept| kept == record)
    );
}

/// The files lie in the world after a copy without times, so the time of a file does not tell
/// which of two readable chunks is the good one: the other one has a copy.
#[tokio::test]
async fn the_conversion_keeps_the_readable_chunk_that_it_replaces() {
    let world_anvil = world::<AnvilRegion>(anvil_records, false).await;
    let pos = Vector2::new(3, 0);
    for source_is_newer in [true, false] {
        let (_dir, folder, source, stored_source) = stored::<AnvilRegion>(&world_anvil, |_| {});
        let manager = Manager::<PumpFile>::new(());
        let work = entities(&mut Random(99), 5000);
        assert!(save(&manager, &folder, pos, work.clone()).await);
        manager.flush_all().await;
        drop(manager);
        let target = folder.entities_folder.join(PumpFile::file_name(REGION));
        let stored_target = fs::read(&target).unwrap();
        let newer = if source_is_newer { &source } else { &target };
        fs::File::options()
            .write(true)
            .open(newer)
            .unwrap()
            .set_modified(std::time::SystemTime::now() + std::time::Duration::from_secs(60))
            .unwrap();

        convert_folder(&folder.entities_folder, &ChunkConfig::Pump, true).unwrap();
        assert!(!source.exists());
        let manager = Manager::<PumpFile>::new(());
        let chunk = read(&manager, &folder, &[pos]).await.remove(0).1;
        let (expected, loser) = if source_is_newer {
            let record = pump_records(&stored_target).remove(0).1;
            (&world_anvil.chunks[&(3, 0)], &stored_target[record])
        } else {
            let record = world_anvil.records[&region_chunk_index(pos)].clone();
            (&work, &stored_source[record])
        };
        assert!(matches!(&chunk, Read::Loaded(data) if data == expected));
        let kept: Vec<_> = kept_records(&folder.entities_folder)
            .into_values()
            .collect();
        assert!(kept == [loser], "{} copies", kept.len());
    }
}

/// The start upgrades old Pump chunks. A broken chunk stays for the level, and the start goes on.
#[tokio::test]
async fn the_start_goes_on_after_a_broken_pump_chunk() {
    let world = world::<PumpFile>(pump_records, false).await;
    let index = region_chunk_index(Vector2::new(3, 0));
    let (_dir, folder, path, broken) = stored::<PumpFile>(&world, break_record(&world, index));
    convert_folder(&folder.entities_folder, &ChunkConfig::Pump, true).unwrap();
    assert_eq!(fs::read(path).unwrap(), broken);
}
