//! Chunks whose stored bytes do not read, from the request to the saved region file.

use super::*;
use crate::chunk::{
    format::anvil::AnvilRegion,
    io::{RegionFile, file_manager::COPYING},
};
use pumpkin_config::chunk::AnvilChunkConfig;
use std::{fs, path::Path};

const SPAWN: Vector2<i32> = Vector2::new(0, 0);
/// In another region file than the spawn chunk.
const NEIGHBOUR: Vector2<i32> = Vector2::new(-1, 0);

fn open(root: &Path) -> Arc<Level> {
    let level = Level::from_root_folder(
        &LevelConfig::default(),
        root.to_path_buf(),
        270,
        Dimension::OVERWORLD,
    )
    .unwrap();
    level.set_world_gen(Arc::new(WorldGenerator::Custom(Arc::new(BiomePerChunk))));
    level.world_portal.store(Arc::new(Some(Arc::new(NoPortal))));
    level
}

/// A stopped world with the chunks around the spawn chunk, without `absent`.
async fn saved_world(absent: Option<Vector2<i32>>) -> (TempDir, PathBuf) {
    let folder = TempDir::new().unwrap();
    let level = open(folder.path());
    let radius = StagedChunkEnum::FULL_RADIUS + 1;
    let saved = (-radius..=radius)
        .flat_map(|x| (-radius..=radius).map(move |z| Vector2::new(x, z)))
        .filter(|pos| Some(*pos) != absent)
        .map(|pos| {
            let (pos, chunk) = saved_chunk(pos, None);
            chunk.set_custom_data("test", "saved", NbtTag::Int(pos.x));
            (pos, chunk)
        })
        .collect();
    level.write_chunks(saved).await;
    let region = level.level_folder.region_folder.join("r.0.0.mca");
    level.shutdown().await;
    (folder, region)
}

fn is_saved(chunk: &SyncChunk) -> bool {
    chunk.get_custom_data("test", "saved").is_some()
}

/// The place of the first chunk of a region file.
fn first_record(bytes: &[u8]) -> std::ops::Range<usize> {
    let start = u32::from_be_bytes([0, bytes[0], bytes[1], bytes[2]]) as usize * 4096;
    start..start + usize::from(bytes[3]) * 4096
}

/// Breaks the data of the first chunk of a region file. Returns its record with the damage.
fn break_first_chunk(region: &Path) -> Vec<u8> {
    let mut bytes = fs::read(region).unwrap();
    let record = first_record(&bytes);
    bytes[record.start + 60] ^= 0xFF;
    fs::write(region, &bytes).unwrap();
    bytes[record].to_vec()
}

fn kept_records(region: &Path) -> Vec<(String, Vec<u8>)> {
    let Ok(entries) = fs::read_dir(region.with_file_name("corrupted")) else {
        return Vec::new();
    };
    entries
        .map(|entry| entry.unwrap())
        .map(|entry| {
            let name = entry.file_name().to_string_lossy().into_owned();
            (name, fs::read(entry.path()).unwrap())
        })
        .collect()
}

async fn fetch(level: &Arc<Level>, pos: Vector2<i32>) -> Option<SyncChunk> {
    timeout(
        // Only a hang reaches this limit: some tests generate hundreds of chunks at once.
        Duration::from_secs(120),
        level.try_get_or_fetch_chunk(pos, Arc::clone),
    )
    .await
    .unwrap_or_else(|_| panic!("the request for {pos:?} never ends"))
}

/// A read that began before the end of an error can still answer the first request.
#[cfg(unix)]
async fn fetch_after_error(level: &Arc<Level>, pos: Vector2<i32>) -> Option<SyncChunk> {
    match fetch(level, pos).await {
        None => fetch(level, pos).await,
        chunk => chunk,
    }
}

fn hold(level: &Level, pos: Vector2<i32>) {
    let mut loading = level.chunk_loading.lock().unwrap();
    loading.add_forced_chunk_ticket(pos);
    loading.send_change();
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_record_is_copied_before_generation() {
    let (folder, region) = saved_world(None).await;
    let record = break_first_chunk(&region);
    let broken = fs::read(&region).unwrap();

    let level = open(folder.path());
    let chunk = fetch(&level, SPAWN).await.expect("the chunk generates");
    assert!(!is_saved(&chunk));
    let kept = kept_records(&region);
    assert_eq!(kept.len(), 1, "no copy before the save");
    assert!(kept[0].0.starts_with("c.0.0."), "{}", kept[0].0);
    assert!(kept[0].1 == record);
    assert!(fs::read(&region).unwrap() == broken);
    drop(chunk);
    level.shutdown().await;
    assert!(fs::read(&region).unwrap() != broken);

    let level = open(folder.path());
    assert!(fetch(&level, SPAWN).await.is_some());
    assert_eq!(kept_records(&region).len(), 1);
    level.shutdown().await;
}

/// Broken chunks for each reader of the scheduler, while no copy can end.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_does_not_hold_the_other_chunks() {
    let (folder, region) = saved_world(None).await;
    let mut bytes = fs::read(&region).unwrap();
    let mut positions = Vec::new();
    for index in 0..1024 {
        let entry = bytes[index * 4..][..4].to_vec();
        let start = u32::from_be_bytes([0, entry[0], entry[1], entry[2]]) as usize * 4096;
        if start != 0 {
            bytes[start + 60] ^= 0xFF;
            positions.push(Vector2::new(index as i32 % 32, index as i32 / 32));
        }
    }
    fs::write(&region, bytes).unwrap();

    let level = open(folder.path());
    let copying = COPYING.lock().await;
    let requests: Vec<_> = positions
        .iter()
        .map(|&pos| {
            let level = level.clone();
            tokio::spawn(async move { fetch(&level, pos).await })
        })
        .collect();
    // The second request starts after the readers have met the broken chunks.
    for x in [-60, -100] {
        assert!(fetch(&level, Vector2::new(x, 0)).await.is_some());
    }
    assert!(requests.iter().all(|request| !request.is_finished()));
    assert!(kept_records(&region).is_empty());
    drop(copying);
    for request in requests {
        assert!(!is_saved(&request.await.unwrap().unwrap()));
    }
    assert_eq!(kept_records(&region).len(), positions.len());
    level.shutdown().await;
}

/// A region that lost more chunks than the scheduler runs at once.
#[tokio::test(flavor = "multi_thread")]
async fn a_copy_of_a_region_does_not_hold_the_other_regions() {
    const LOST: usize = 260;

    let folder = TempDir::new().unwrap();
    let level = open(folder.path());
    let saved = (-10..42)
        .flat_map(|x| (-10..20).map(move |z| saved_chunk(Vector2::new(x, z), None)))
        .collect();
    level.write_chunks(saved).await;
    let region = level.level_folder.region_folder.join("r.0.0.mca");
    level.shutdown().await;
    let mut bytes = fs::read(&region).unwrap();
    // The save times stay, so the open sees the damage.
    bytes[..LOST * 4].fill(0);
    fs::write(&region, bytes).unwrap();

    let level = open(folder.path());
    let copying = COPYING.lock().await;
    let requests: Vec<_> = (0..LOST as i32)
        .map(|index| {
            let level = level.clone();
            let pos = Vector2::new(index % 32, index / 32);
            tokio::spawn(async move { fetch(&level, pos).await })
        })
        .collect();
    // The second request starts after the readers have met the lost chunks.
    for x in [-100, -140] {
        assert!(fetch(&level, Vector2::new(x, 0)).await.is_some());
    }
    assert!(requests.iter().all(|request| !request.is_finished()));
    drop(copying);
    for request in requests {
        assert!(request.await.unwrap().is_some());
    }
    level.shutdown().await;
}

/// Takes the rights of a file or a folder away, and gives them back at the end.
#[cfg(unix)]
struct Denied(PathBuf, u32);

#[cfg(unix)]
impl Denied {
    /// `None` for root, whom no mode stops.
    fn new(path: &Path, mode: u32) -> Option<Self> {
        use std::os::unix::fs::PermissionsExt;

        let before = fs::metadata(path).unwrap().permissions().mode();
        fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
        let denied = Self(path.to_path_buf(), before);
        let probe = path.join("probe");
        let works = if path.is_dir() {
            fs::write(&probe, b"").is_ok()
        } else {
            fs::read(path).is_ok()
        };
        let _ = fs::remove_file(probe);
        (!works).then_some(denied)
    }
}

#[cfg(unix)]
impl Drop for Denied {
    fn drop(&mut self) {
        use std::os::unix::fs::PermissionsExt;

        fs::set_permissions(&self.0, fs::Permissions::from_mode(self.1)).unwrap();
    }
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn no_copy_no_write() {
    let cut_header = |region: &Path| {
        let mut bytes = fs::read(region).unwrap();
        bytes[0..3].copy_from_slice(&[0, 0, 1]);
        fs::write(region, bytes).unwrap();
    };
    let damages: [&dyn Fn(&Path); 2] = [&|region| drop(break_first_chunk(region)), &cut_header];
    for damage in damages {
        let (folder, region) = saved_world(None).await;
        damage(&region);
        let broken = fs::read(&region).unwrap();
        let level = open(folder.path());
        let Some(denied) = Denied::new(region.parent().unwrap(), 0o555) else {
            return;
        };
        assert!(fetch(&level, SPAWN).await.is_none());
        level.shutdown().await;
        assert!(fs::read(&region).unwrap() == broken);
        drop(denied);

        let level = open(folder.path());
        let chunk = fetch(&level, SPAWN).await.expect("the chunk generates");
        assert!(!is_saved(&chunk));
        drop(chunk);
        level.shutdown().await;
        assert!(fs::read(&region).unwrap() != broken);
    }
}

/// The spawn chunk keeps its ticket, as it does in a running server. Its neighbour generates, so
/// it needs the spawn chunk.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_io_error_is_read_again() {
    let (folder, region) = saved_world(Some(NEIGHBOUR)).await;
    let before = fs::read(&region).unwrap();
    let level = open(folder.path());
    let Some(denied) = Denied::new(&region, 0o000) else {
        return;
    };
    hold(&level, SPAWN);
    for _ in 0..2 {
        assert!(fetch(&level, SPAWN).await.is_none());
        assert!(fetch(&level, NEIGHBOUR).await.is_none());
    }
    drop(denied);
    assert!(fs::read(&region).unwrap() == before);

    let chunk = fetch_after_error(&level, SPAWN).await;
    assert!(is_saved(&chunk.expect("the file reads again")));
    let neighbour = fetch_after_error(&level, NEIGHBOUR).await;
    assert!(!is_saved(&neighbour.expect("it generates")));
    level.shutdown().await;

    let level = open(folder.path());
    assert!(is_saved(&fetch(&level, SPAWN).await.unwrap()));
    assert!(kept_records(&region).is_empty());
    level.shutdown().await;
}

/// No request follows the end of the error, only the ticket of a player is there.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_chunk_does_not_stall_its_neighbour_for_ever() {
    let (folder, region) = saved_world(Some(NEIGHBOUR)).await;
    let level = open(folder.path());
    let Some(denied) = Denied::new(&region, 0o000) else {
        return;
    };
    hold(&level, NEIGHBOUR);
    assert!(fetch(&level, NEIGHBOUR).await.is_none());
    drop(denied);
    let loads = async {
        while !level.is_chunk_loaded(&NEIGHBOUR) {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
    };
    timeout(Duration::from_secs(30), loads).await.unwrap();
    level.shutdown().await;
}

/// The spawn chunk is from a newer version, so it never loads.
#[tokio::test(flavor = "multi_thread")]
async fn a_refused_spawn_chunk_does_not_block_the_start() {
    let (folder, region) = saved_world(Some(NEIGHBOUR)).await;
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", i32::MAX);
    let newer = pumpkin_nbt::Nbt::new(String::new(), root).try_write();
    let mut file = AnvilRegion::open(&region, Vector2::new(0, 0)).unwrap();
    let newer = AnvilRegion::encode_chunk(newer.unwrap(), &AnvilChunkConfig::default()).unwrap();
    file.stage_chunk(0, newer);
    file.flush(true).unwrap();
    drop(file);
    let before = fs::read(&region).unwrap();

    let level = open(folder.path());
    hold(&level, SPAWN);
    for _ in 0..2 {
        assert!(fetch(&level, SPAWN).await.is_none());
        assert!(fetch(&level, NEIGHBOUR).await.is_none());
    }
    // A chunk that only needs its neighbours for the last step does not wait.
    let next = Vector2::new(0, 1);
    assert!(is_saved(&fetch(&level, next).await.unwrap()));
    level.shutdown().await;

    let after = fs::read(&region).unwrap();
    assert!(after[first_record(&after)] == before[first_record(&before)]);
    assert!(kept_records(&region).is_empty());
    let level = open(folder.path());
    assert!(is_saved(&fetch(&level, next).await.unwrap()));
    level.shutdown().await;
}

fn entity_chunk(pos: Vector2<i32>) -> (Vector2<i32>, SyncEntityChunk) {
    let mut pet = NbtCompound::new();
    pet.put_string("id", "minecraft:cat".to_string());
    pet.put_string("CustomName", "a name of some length".repeat(8));
    let chunk = ChunkEntityData::new(pos, vec![pet]);
    chunk.mark_dirty(true);
    (pos, Arc::new(chunk))
}

/// The number of entities of a chunk by the bulk path and by the single path. `None`: no chunk.
async fn entity_counts(
    level: &Arc<Level>,
    bulk: Vector2<i32>,
    single: Vector2<i32>,
) -> [Option<usize>; 2] {
    let count = |chunk: SyncEntityChunk| chunk.data.lock().unwrap().len();
    let wait = Duration::from_secs(10);
    let mut receiver = level.receive_entity_chunks(vec![bulk]);
    let received = timeout(wait, receiver.recv()).await.unwrap();
    let loaded = timeout(wait, level.load_entity_chunk(single)).await;
    [
        received.and_then(|chunk| chunk.upgrade()).map(count),
        loaded.unwrap().map(count),
    ]
}

async fn saved_entities(bulk: Vector2<i32>, single: Vector2<i32>) -> (TempDir, PathBuf) {
    let folder = TempDir::new().unwrap();
    let level = open(folder.path());
    let chunks = vec![entity_chunk(bulk), entity_chunk(single)];
    level.write_entity_chunks(chunks).await;
    let entities_folder = level.level_folder.entities_folder.clone();
    level.shutdown().await;
    (folder, entities_folder)
}

#[tokio::test(flavor = "multi_thread")]
async fn a_broken_entity_chunk_is_copied() {
    let (bulk, single) = (Vector2::new(0, 0), Vector2::new(32, 0));
    let (folder, entities) = saved_entities(bulk, single).await;
    let regions = ["r.0.0.mca", "r.1.0.mca"].map(|name| entities.join(name));
    let records = regions.each_ref().map(|region| break_first_chunk(region));

    let level = open(folder.path());
    assert_eq!(entity_counts(&level, bulk, single).await, [Some(0); 2]);
    let mut kept = kept_records(&regions[0]);
    kept.sort_unstable();
    assert_eq!(kept.len(), 2);
    assert!(kept[0].0.starts_with("c.0.0.") && kept[0].1 == records[0]);
    assert!(kept[1].0.starts_with("c.32.0.") && kept[1].1 == records[1]);
    level.shutdown().await;
}

/// A chunk whose record does not read counts as one without a record: it has no saved entity, and
/// the first new entity makes a write. The copy of the broken record comes before that write, and
/// a later write makes no second one.
#[tokio::test(flavor = "multi_thread")]
async fn new_entities_replace_a_broken_record_after_its_copy() {
    let (pos, other) = (Vector2::new(0, 0), Vector2::new(32, 0));
    let (folder, entities) = saved_entities(pos, other).await;
    let region = entities.join("r.0.0.mca");
    let record = break_first_chunk(&region);

    let level = open(folder.path());
    let chunk = level.load_entity_chunk(pos).await.unwrap();
    assert!(chunk.data.lock().unwrap().is_empty());
    assert!(chunk.stored.is_empty() && !chunk.has_snapshot());
    let copy = kept_records(&region);
    assert_eq!(copy.len(), 1);
    assert!(copy[0].1 == record);

    let mut dog = NbtCompound::new();
    dog.put_string("id", "minecraft:wolf".to_string());
    dog.put_uuid("UUID", uuid::Uuid::from_u128(7));
    chunk.data.lock().unwrap().push(dog.clone());
    for _ in 0..2 {
        chunk.mark_dirty(true);
        level.write_entity_chunks(vec![(pos, chunk.clone())]).await;
        assert!(!chunk.stored.is_empty());
        assert!(chunk.stored.uuids().contains(&uuid::Uuid::from_u128(7)));
    }
    assert!(kept_records(&region) == copy, "the copy changed");
    drop(chunk);
    level.shutdown().await;

    let level = open(folder.path());
    let chunk = level.load_entity_chunk(pos).await.unwrap();
    assert_eq!(*chunk.data.lock().unwrap(), [dog]);
    assert!(kept_records(&region) == copy, "the copy changed");
    level.shutdown().await;
}

/// The reader of refused entities waits as long as their chunk is watched, and a world that closes
/// waits for its tasks.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_close_does_not_wait_for_refused_entities() {
    let pos = Vector2::new(0, 0);
    let (folder, entities) = saved_entities(pos, pos).await;
    let level = open(folder.path());
    let denied = Denied::new(&entities.join("r.0.0.mca"), 0o000);
    if denied.is_none() {
        return;
    }
    level.mark_chunks_as_newly_watched(&[pos]);
    let mut receiver = level.receive_entity_chunks(vec![pos]);
    let reader = level.clone();
    level.spawn_task(async move {
        while receiver.recv().await.is_some() {}
        drop(reader);
    });
    // The first read is over, and the retry waits.
    tokio::time::sleep(Duration::from_millis(300)).await;
    timeout(Duration::from_secs(5), level.wait_for_tasks())
        .await
        .expect("the retry of the refused entities goes on");
    level.shutdown().await;
}

#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn an_io_error_gives_no_empty_entity_chunk() {
    let (bulk, single) = (Vector2::new(0, 0), Vector2::new(32, 0));
    let (folder, entities) = saved_entities(bulk, single).await;
    let level = open(folder.path());
    let regions = ["r.0.0.mca", "r.1.0.mca"].map(|name| entities.join(name));
    let denied = regions.each_ref().map(|region| Denied::new(region, 0o000));
    if denied[0].is_none() {
        return;
    }
    assert_eq!(entity_counts(&level, bulk, single).await, [None; 2]);
    drop(denied);
    assert_eq!(entity_counts(&level, bulk, single).await, [Some(1); 2]);
    level.shutdown().await;
}

/// One ticket for the whole view: in a debug build, each ticket checks the levels of all others.
#[cfg(unix)]
fn hold_view(level: &Level, view_distance: u8) {
    let mut loading = level.chunk_loading.lock().unwrap();
    loading.add_ticket(
        SPAWN,
        ChunkLoading::get_level_from_view_distance(view_distance),
    );
    loading.send_change();
}

/// The longest of 8 healthy loads beside the 4225 chunks of a player with view distance 32, which
/// are healthy too or refused with an IO error.
#[cfg(unix)]
async fn load_beside_a_view(refused: bool) -> Duration {
    const VIEW: i32 = 32;

    let folder = TempDir::new().unwrap();
    let level = open(folder.path());
    let radius = VIEW + 12;
    let saved = (-radius..=radius)
        .flat_map(|x| (-radius..=radius).map(move |z| saved_chunk(Vector2::new(x, z), None)))
        .collect();
    level.write_chunks(saved).await;
    let regions = level.level_folder.region_folder.clone();
    level.shutdown().await;
    let mut denied = Vec::new();
    if refused {
        for region in fs::read_dir(&regions).unwrap() {
            denied.push(Denied::new(&region.unwrap().path(), 0o000).unwrap());
        }
    }
    let level = open(folder.path());
    hold_view(&level, VIEW as u8);
    tokio::time::sleep(Duration::from_secs(12)).await;
    let mut worst = Duration::ZERO;
    for i in 0..8 {
        let start = std::time::Instant::now();
        let pos = Vector2::new(-300 - i * 30, -300);
        fetch(&level, pos).await;
        worst = worst.max(start.elapsed());
        tokio::time::sleep(Duration::from_millis(400)).await;
    }
    drop(denied);
    level.shutdown().await;
    worst
}

/// A copy fails, the administrator makes room, and stops the server at once.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn the_last_save_tries_a_failed_copy_again() {
    let (folder, entities) = saved_entities(Vector2::new(0, 0), Vector2::new(32, 0)).await;
    let region = entities.join("r.0.0.mca");
    let mut bytes = fs::read(&region).unwrap();
    bytes[100..103].copy_from_slice(&[0, 0, 1]);
    fs::write(&region, bytes).unwrap();
    let level = open(folder.path());
    let Some(denied) = Denied::new(&entities, 0o555) else {
        return;
    };
    let work = Vector2::new(3, 0);
    level.write_entity_chunks(vec![entity_chunk(work)]).await;
    drop(denied);
    level.shutdown().await;

    let level = open(folder.path());
    let chunk = level.load_entity_chunk(work).await.unwrap();
    assert_eq!(chunk.data.lock().unwrap().len(), 1, "the work is lost");
    level.shutdown().await;
}

/// Only the first fetch asks for the entities, as for a chunk that stays loaded.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
async fn refused_entities_come_back_after_the_error() {
    let (pos, unwatched) = (Vector2::new(0, 0), Vector2::new(32, 0));
    let (folder, entities) = saved_entities(pos, unwatched).await;
    let level = open(folder.path());
    let regions = ["r.0.0.mca", "r.1.0.mca"].map(|name| entities.join(name));
    let denied = regions.each_ref().map(|region| Denied::new(region, 0o000));
    if denied[0].is_none() {
        return;
    }
    level.mark_chunks_as_newly_watched(&[pos]);
    let mut receiver = level.receive_entity_chunks(vec![pos, unwatched]);
    // Waits for the read of the first fetch.
    let mut second = level.receive_entity_chunks(vec![pos]);
    assert!(
        timeout(Duration::from_secs(2), receiver.recv())
            .await
            .is_err()
    );
    drop(denied);

    for receiver in [&mut receiver, &mut second] {
        let chunk = timeout(Duration::from_secs(25), receiver.recv()).await;
        let chunk = chunk.unwrap().unwrap().upgrade().unwrap();
        assert_eq!(chunk.data.lock().unwrap().len(), 1);
        assert_eq!((chunk.x, chunk.z), (pos.x, pos.y));
        // The channel ends, because nothing watches the other chunk.
        let end = timeout(Duration::from_secs(25), receiver.recv()).await;
        assert!(end.unwrap().is_none());
    }
    level.shutdown().await;
}

/// The storage of a whole world is away while players are online.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread")]
#[ignore = "a measurement of a minute"]
async fn many_refused_chunks_do_not_slow_the_loads() {
    let healthy = load_beside_a_view(false).await;
    let refused = load_beside_a_view(true).await;
    assert!(
        refused < healthy * 3 + Duration::from_millis(300),
        "healthy {healthy:?}, refused {refused:?}"
    );
}
