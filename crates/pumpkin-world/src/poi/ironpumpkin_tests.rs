use super::*;
use std::io::Write;
use std::path::Path;

#[test]
fn poi_records_store_the_vanilla_pos_array() {
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

    let section = |record: NbtCompound| {
        let mut section = NbtCompound::new();
        section.put_byte("Valid", 1);
        section.put_list("Records", vec![NbtTag::Compound(record)]);
        let mut sections = NbtCompound::new();
        sections.put_compound("4", section);
        let mut root = NbtCompound::new();
        root.put_int("DataVersion", 5023);
        root.put_compound("Sections", sections);
        let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
        encoder
            .write_all(&pumpkin_nbt::Nbt::from(root).try_write().unwrap())
            .unwrap();
        encoder.finish().unwrap()
    };
    let read_position = |compressed: &[u8]| {
        let data = PoiRegion::decompress_chunk_data(compressed, &mut false).unwrap();
        let record = &data.sections["4"].records[0];
        (record.pos(), record.poi_type.clone(), record.free_tickets)
    };

    // 26.3 `PoiRecord.Packed.CODEC`: `pos` with `BlockPos.CODEC`, an int array.
    let mut vanilla = NbtCompound::new();
    vanilla.put("pos", NbtTag::IntArray(vec![12, 70, -3]));
    vanilla.put_string("type", "minecraft:meeting".to_string());
    vanilla.put_int("free_tickets", 32);
    let expected = (
        BlockPos(Vector3::new(12, 70, -3)),
        "minecraft:meeting".to_string(),
        32,
    );
    assert_eq!(read_position(&section(vanilla)), expected);

    let mut old = NbtCompound::new();
    old.put_int("x", 12);
    old.put_int("y", 70);
    old.put_int("z", -3);
    old.put_string("type", "minecraft:meeting".to_string());
    old.put_int("free_tickets", 32);
    assert_eq!(read_position(&section(old)), expected);

    let mut vanilla = NbtCompound::new();
    vanilla.put("pos", NbtTag::IntArray(vec![12, 70, -3]));
    vanilla.put_string("type", "minecraft:meeting".to_string());
    let data = PoiRegion::decompress_chunk_data(&section(vanilla), &mut false).unwrap();
    let written = PoiRegion::compress_chunk_data(&data).unwrap();
    let mut uncompressed = Vec::new();
    ZlibDecoder::new(&written[..])
        .read_to_end(&mut uncompressed)
        .unwrap();
    let mut cursor = Cursor::new(uncompressed);
    let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
        pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
    );
    let root = pumpkin_nbt::Nbt::read(&mut reader).unwrap().root_tag;
    let records = root
        .get_compound("Sections")
        .and_then(|sections| sections.get_compound("4"))
        .and_then(|section| section.get_list("Records"))
        .unwrap();
    let record = records[0].extract_compound().unwrap();
    assert_eq!(record.get_int_array("pos"), Some(&[12, 70, -3][..]));
    assert!(record.get_int("x").is_none());
}

/// Records in the chunks (0, 0) and (1, 0) of region (0, 0). The save puts the first chunk in
/// sector 2 and the second in sector 3.
const FIRST: BlockPos = BlockPos(Vector3::new(1, 64, 1));
const SECOND: BlockPos = BlockPos(Vector3::new(17, 64, 1));
const ADDED: BlockPos = BlockPos(Vector3::new(33, 64, 1));

/// The bytes of a region file as the server writes it.
fn written_region(folder: &Path) -> Vec<u8> {
    let mut storage = PoiStorage::new(folder.to_path_buf());
    storage.add_portal(FIRST);
    storage.add_portal(SECOND);
    storage.save_all().unwrap();
    std::fs::read(folder.join("r.0.0.mca")).unwrap()
}

fn positions(folder: &Path) -> Vec<BlockPos> {
    let mut region = PoiRegion::load(&folder.join("r.0.0.mca"))
        .unwrap()
        .get_all()
        .into_iter()
        .map(PoiEntry::pos)
        .collect::<Vec<_>>();
    region.sort_unstable_by_key(|pos| pos.0.x);
    region
}

fn kept_copies(folder: &Path) -> Vec<Vec<u8>> {
    std::fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap())
        .filter(|entry| entry.file_name().to_string_lossy().contains("_corrupted_"))
        .map(|entry| std::fs::read(entry.path()).unwrap())
        .collect()
}

#[test]
fn a_broken_poi_region_is_copied() {
    type Damage = fn(&mut Vec<u8>);
    let cases: [(&str, Damage, &[BlockPos]); 6] = [
        ("cut header", |bytes| bytes.truncate(100), &[]),
        (
            "sector entry past the end",
            |bytes| bytes[..4].copy_from_slice(&[0, 0xFF, 0xFF, 1]),
            &[SECOND],
        ),
        ("zeroed header", |bytes| bytes[..HEADER_SIZE].fill(0), &[]),
        (
            "compressed record",
            |bytes| bytes[3 * SECTOR_SIZE + 5..][..8].fill(0xFF),
            &[FIRST],
        ),
        (
            "compression type",
            |bytes| bytes[3 * SECTOR_SIZE + 4] = 9,
            &[FIRST],
        ),
        (
            "cut end",
            |bytes| bytes.truncate(bytes.len() - SECTOR_SIZE),
            &[FIRST],
        ),
    ];
    for (name, damage, still_read) in cases {
        let dir = tempfile::tempdir().unwrap();
        let mut bytes = written_region(dir.path());
        damage(&mut bytes);
        std::fs::write(dir.path().join("r.0.0.mca"), &bytes).unwrap();

        let mut storage = PoiStorage::new(dir.path().to_path_buf());
        storage.add_portal(ADDED);
        storage.save_all().unwrap();

        assert_eq!(kept_copies(dir.path()), [bytes], "{name}");
        let mut expected = still_read.to_vec();
        expected.push(ADDED);
        assert_eq!(positions(dir.path()), expected, "{name}");
    }
}

/// `PoiRecord.Packed.CODEC` requires `pos` and `type`. A record without one is not invented, and
/// the file that held it is kept.
#[test]
fn a_poi_record_that_does_not_read_is_copied() {
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

    let mut no_pos = NbtCompound::new();
    no_pos.put_string("type", "minecraft:meeting".to_string());
    let mut no_type = NbtCompound::new();
    no_type.put("pos", NbtTag::IntArray(vec![2, 64, 2]));
    let mut good = NbtCompound::new();
    good.put("pos", NbtTag::IntArray(vec![1, 64, 1]));
    good.put_string("type", "minecraft:meeting".to_string());

    let mut section = NbtCompound::new();
    section.put_list(
        "Records",
        [no_pos, no_type, good].map(NbtTag::Compound).to_vec(),
    );
    let mut sections = NbtCompound::new();
    sections.put_compound("4", section);
    let mut root = NbtCompound::new();
    root.put_compound("Sections", sections);
    let mut encoder = ZlibEncoder::new(Vec::new(), Compression::default());
    pumpkin_nbt::Nbt::from(root)
        .write_to_writer(&mut encoder)
        .unwrap();
    let compressed = encoder.finish().unwrap();

    let mut bytes = vec![0; 3 * SECTOR_SIZE];
    bytes[..4].copy_from_slice(&[0, 0, 2, 1]);
    bytes[HEADER_SIZE..][..4].copy_from_slice(&(compressed.len() as u32 + 1).to_be_bytes());
    bytes[HEADER_SIZE + 4] = COMPRESSION_ZLIB;
    bytes[HEADER_SIZE + 5..][..compressed.len()].copy_from_slice(&compressed);

    let dir = tempfile::tempdir().unwrap();
    std::fs::write(dir.path().join("r.0.0.mca"), &bytes).unwrap();

    assert_eq!(positions(dir.path()), [FIRST]);
    assert_eq!(kept_copies(dir.path()), [bytes]);
}

/// A crash between the two renames of a save leaves only the `_old` copy.
#[test]
fn a_poi_region_that_has_only_its_old_copy_is_read() {
    let dir = tempfile::tempdir().unwrap();
    written_region(dir.path());
    std::fs::rename(
        dir.path().join("r.0.0.mca"),
        dir.path().join("r.0.0.mca_old"),
    )
    .unwrap();

    assert_eq!(positions(dir.path()), [FIRST, SECOND]);
}

#[test]
fn a_poi_region_with_no_record_left_stays_empty() {
    let dir = tempfile::tempdir().unwrap();
    written_region(dir.path());
    let mut storage = PoiStorage::new(dir.path().to_path_buf());
    assert!(storage.remove(&FIRST) && storage.remove(&SECOND));
    storage.save_all().unwrap();

    assert_eq!(positions(dir.path()), []);
    assert!(kept_copies(dir.path()).is_empty());
}

#[cfg(unix)]
fn set_mode(path: &Path, mode: u32) {
    use std::os::unix::fs::PermissionsExt;
    std::fs::set_permissions(path, std::fs::Permissions::from_mode(mode)).unwrap();
}

/// Root writes into every folder, so the two tests below cannot make a write fail for it.
#[cfg(unix)]
fn read_only_folder_is_writable(folder: &Path) -> bool {
    set_mode(folder, 0o555);
    let probe = folder.join("probe");
    let writable = std::fs::write(&probe, []).is_ok();
    if writable {
        set_mode(folder, 0o755);
    }
    writable
}

#[cfg(unix)]
#[test]
fn a_failed_poi_write_keeps_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = written_region(dir.path());
    let mut storage = PoiStorage::new(dir.path().to_path_buf());
    storage.add_portal(ADDED);
    if read_only_folder_is_writable(dir.path()) {
        return;
    }

    let result = storage.save_all();
    set_mode(dir.path(), 0o755);

    assert!(result.is_err());
    assert_eq!(std::fs::read(dir.path().join("r.0.0.mca")).unwrap(), bytes);
    // The record is not lost: the next save writes it.
    storage.save_all().unwrap();
    assert_eq!(positions(dir.path()), [FIRST, SECOND, ADDED]);
}

#[cfg(unix)]
#[test]
fn a_broken_poi_region_without_a_copy_is_not_written() {
    let dir = tempfile::tempdir().unwrap();
    let mut bytes = written_region(dir.path());
    bytes[3 * SECTOR_SIZE + 4] = 9;
    std::fs::write(dir.path().join("r.0.0.mca"), &bytes).unwrap();
    if read_only_folder_is_writable(dir.path()) {
        return;
    }

    let mut storage = PoiStorage::new(dir.path().to_path_buf());
    storage.add_portal(ADDED);
    let result = storage.save_all();
    set_mode(dir.path(), 0o755);

    assert!(result.is_err());
    assert_eq!(std::fs::read(dir.path().join("r.0.0.mca")).unwrap(), bytes);
}

/// A read error that can pass is not corruption: no copy, no write, and the next save reads again.
#[cfg(unix)]
#[test]
fn an_unreadable_poi_region_is_not_saved_over() {
    let dir = tempfile::tempdir().unwrap();
    let bytes = written_region(dir.path());
    let path = dir.path().join("r.0.0.mca");
    set_mode(&path, 0o200);
    if std::fs::read(&path).is_ok() {
        return; // Root reads every file.
    }

    let mut storage = PoiStorage::new(dir.path().to_path_buf());
    storage.add_portal(ADDED);
    let result = storage.save_all();
    set_mode(&path, 0o600);

    assert!(result.is_err());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert!(kept_copies(dir.path()).is_empty());
    storage.save_all().unwrap();
    assert_eq!(positions(dir.path()), [FIRST, SECOND, ADDED]);
}

#[test]
fn a_shared_poi_storage_is_saved() {
    let dir = tempfile::tempdir().unwrap();
    let storage = std::sync::Mutex::new(PoiStorage::new(dir.path().to_path_buf()));
    storage.lock().unwrap().add_portal(FIRST);

    PoiStorage::save_shared(&storage).unwrap();

    assert_eq!(positions(dir.path()), [FIRST]);
}

const LATER: BlockPos = BlockPos(Vector3::new(49, 64, 1));

/// Loads a region that was saved twice after `damage` broke its file. Its `_old` file has FIRST
/// and SECOND. Returns the records that read and whether a save keeps the `_old` content.
fn good_old_after(damage: impl FnOnce(&mut Vec<u8>)) -> (Vec<BlockPos>, bool) {
    let dir = tempfile::tempdir().unwrap();
    let mut storage = PoiStorage::new(dir.path().to_path_buf());
    storage.add_portal(FIRST);
    storage.add_portal(SECOND);
    storage.save_all().unwrap();
    storage.add_portal(ADDED);
    storage.save_all().unwrap();
    let old = std::fs::read(dir.path().join("r.0.0.mca_old")).unwrap();

    let path = dir.path().join("r.0.0.mca");
    let mut bytes = std::fs::read(&path).unwrap();
    damage(&mut bytes);
    std::fs::write(&path, &bytes).unwrap();

    let mut storage = PoiStorage::new(dir.path().to_path_buf());
    let mut read = storage.get_in_square(FIRST, 100, Some(POI_TYPE_NETHER_PORTAL));
    read.sort_unstable_by_key(|pos| pos.0.x);
    storage.add_portal(LATER);
    storage.save_all().unwrap();
    let old_is_kept = std::fs::read_dir(dir.path())
        .unwrap()
        .any(|entry| std::fs::read(entry.unwrap().path()).unwrap() == old);
    (read, old_is_kept)
}

#[test]
fn a_damaged_region_does_not_cost_its_good_old_copy() {
    let (read, old_is_kept) = good_old_after(|bytes| bytes.truncate(100));
    assert_eq!((read, old_is_kept), (vec![FIRST, SECOND], true));
}

#[test]
fn an_empty_region_file_does_not_cost_its_good_old_copy() {
    let (read, old_is_kept) = good_old_after(Vec::clear);
    assert_eq!((read, old_is_kept), (vec![FIRST, SECOND], true));
}

/// Only the chunk that does not read comes from `_old`: the others are newer in the file.
#[test]
fn a_damaged_chunk_is_read_from_the_old_copy() {
    let (read, old_is_kept) = good_old_after(|bytes| bytes[3 * SECTOR_SIZE + 4] = 9);
    assert_eq!((read, old_is_kept), (vec![FIRST, SECOND, ADDED], true));
}

/// `RegionFile.padToFullSector` runs at the close only: a killed vanilla server leaves the last
/// record without its padding, and `getChunkDataInputStream` reads it.
#[test]
fn a_last_sector_without_padding_reads() {
    let dir = tempfile::tempdir().unwrap();
    let mut bytes = written_region(dir.path());
    let start = 3 * SECTOR_SIZE;
    let length = u32::from_be_bytes(bytes[start..start + 4].try_into().unwrap()) as usize;
    bytes.truncate(start + 4 + length);
    std::fs::write(dir.path().join("r.0.0.mca"), &bytes).unwrap();

    assert_eq!(positions(dir.path()), [FIRST, SECOND]);
    assert!(kept_copies(dir.path()).is_empty());
}

/// Vanilla `RegionFile.clear` empties the table entry, keeps the sectors and writes the time.
#[test]
fn a_region_that_vanilla_cleared_is_no_damage() {
    let dir = tempfile::tempdir().unwrap();
    let mut bytes = written_region(dir.path());
    bytes[..SECTOR_SIZE].fill(0);
    std::fs::write(dir.path().join("r.0.0.mca"), &bytes).unwrap();

    assert_eq!(positions(dir.path()), []);
    assert!(kept_copies(dir.path()).is_empty());
}

/// A bed that a villager holds, and a portal that breaks while the file does not read.
#[cfg(unix)]
#[test]
fn changes_during_a_read_error_are_kept() {
    let dir = tempfile::tempdir().unwrap();
    let bed = ADDED;
    let mut storage = PoiStorage::new(dir.path().to_path_buf());
    storage.add_portal(FIRST);
    assert!(storage.add_poi(bed, PoiType::Home));
    assert!(storage.acquire_ticket(&bed));
    storage.save_all().unwrap();
    let path = dir.path().join("r.0.0.mca");
    set_mode(&path, 0o200);
    if std::fs::read(&path).is_ok() {
        return; // Root reads every file.
    }

    let mut storage = PoiStorage::new(dir.path().to_path_buf());
    storage.remove(&FIRST);
    storage.refresh_section(SectionPos::of(&bed), &[(bed, PoiType::Home)]);
    assert!(storage.save_all().is_err());
    set_mode(&path, 0o600);
    storage.save_all().unwrap();

    let portal = storage.get_type(&FIRST).is_some();
    let free = storage.acquire_ticket(&bed);
    assert!(
        !portal && !free,
        "the broken portal is back: {portal}, the taken bed is free: {free}"
    );
}

#[cfg(unix)]
#[test]
fn a_released_claim_during_a_read_error_is_kept() {
    let dir = tempfile::tempdir().unwrap();
    let bed = ADDED;
    let mut storage = PoiStorage::new(dir.path().to_path_buf());
    assert!(storage.add_poi(bed, PoiType::Home));
    assert!(storage.acquire_ticket(&bed));
    storage.save_all().unwrap();
    let path = dir.path().join("r.0.0.mca");
    set_mode(&path, 0o200);
    if std::fs::read(&path).is_ok() {
        return; // Root reads every file.
    }

    let mut storage = PoiStorage::new(dir.path().to_path_buf());
    storage.release(&bed);
    set_mode(&path, 0o600);
    storage.save_all().unwrap();

    assert!(storage.acquire_ticket(&bed));
}

#[cfg(unix)]
#[test]
fn a_failed_shared_save_keeps_the_record() {
    let dir = tempfile::tempdir().unwrap();
    written_region(dir.path());
    let storage = std::sync::Mutex::new(PoiStorage::new(dir.path().to_path_buf()));
    storage.lock().unwrap().add_portal(ADDED);
    if read_only_folder_is_writable(dir.path()) {
        return;
    }

    let result = PoiStorage::save_shared(&storage);
    set_mode(dir.path(), 0o755);

    assert!(result.is_err());
    PoiStorage::save_shared(&storage).unwrap();
    assert_eq!(positions(dir.path()), [FIRST, SECOND, ADDED]);
}

/// Writers and savers: every record that was added is in the file at the end.
#[test]
fn records_added_during_saves_are_written() {
    let dir = tempfile::tempdir().unwrap();
    let storage = std::sync::Mutex::new(PoiStorage::new(dir.path().to_path_buf()));
    std::thread::scope(|scope| {
        for _ in 0..3 {
            scope.spawn(|| {
                for _ in 0..40 {
                    PoiStorage::save_shared(&storage).unwrap();
                }
            });
        }
        scope.spawn(|| {
            for x in 0..500 {
                storage
                    .lock()
                    .unwrap()
                    .add_portal(BlockPos(Vector3::new(x, 64, 1)));
                std::thread::yield_now();
            }
        });
    });
    PoiStorage::save_shared(&storage).unwrap();
    let mut read = PoiStorage::new(dir.path().to_path_buf());
    assert_eq!(read.get_in_square(FIRST, 1000, None).len(), 500);
    assert!(std::fs::read_dir(dir.path()).unwrap().count() <= 2);
}

/// The dimension was deeper. The records below it stay in the file, no query sees them, and they
/// are there when the depth returns.
#[test]
fn a_poi_record_below_the_dimension_stays_in_the_file() {
    let dir = tempfile::tempdir().unwrap();
    let below = BlockPos(Vector3::new(1, -100, 1));
    let mut storage = PoiStorage::new(dir.path().to_path_buf()).with_heights(-128, 448);
    storage.add_portal(below);
    storage.add_portal(FIRST);
    storage.save_all().unwrap();

    let queries = |storage: &mut PoiStorage| {
        let any: &dyn Fn(PoiType) -> bool = &|_| true;
        let mut square = storage.get_in_square(below, 16, None);
        square.sort_unstable_by_key(|pos| pos.0.y);
        let mut records = storage.get_records_in_square(any, below, 16, Occupancy::Any);
        records.sort_unstable_by_key(|record| record.pos.0.y);
        (
            square,
            records
                .into_iter()
                .map(|record| record.pos)
                .collect::<Vec<_>>(),
            storage
                .find_closest_matching(below, 16, |_| true)
                .map(|(pos, _)| pos),
            storage.get_type(&below).is_some(),
        )
    };
    let mut storage = PoiStorage::new(dir.path().to_path_buf()).with_heights(-64, 384);
    assert_eq!(
        queries(&mut storage),
        (vec![FIRST], vec![FIRST], Some(FIRST), false)
    );
    storage.add_portal(ADDED);
    storage.save_all().unwrap();

    let mut storage = PoiStorage::new(dir.path().to_path_buf()).with_heights(-128, 448);
    assert_eq!(
        queries(&mut storage),
        (vec![below, FIRST], vec![below, FIRST], Some(below), true)
    );
}
