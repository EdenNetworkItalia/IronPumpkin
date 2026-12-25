//! The fail-safe data rule for the world data files: an unreadable or unknown part of a file is
//! never replaced by a default over the only copy of it.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{
    fs,
    path::{Path, PathBuf},
};

use pumpkin_data::game_rules::GameRuleValue;
use pumpkin_nbt::{
    compound::NbtCompound,
    nbt_compress::{read_gzip_compound_tag, write_gzip_compound_tag_to_bytes},
    tag::NbtTag,
};
use pumpkin_util::world_seed::Seed;
use pumpkin_world::world_info::{
    LevelData, MAXIMUM_SUPPORTED_WORLD_DATA_VERSION, WorldGenSettings, WorldInfoReader,
    WorldInfoWriter,
    anvil::AnvilLevelInfo,
    data_files::{
        MAP_COLORS_LEN, MapBannerSaveData, MapSavedData, read_map_data, read_raids,
        read_random_sequences, write_map_data, write_raids, write_random_sequences,
    },
};
use tempfile::TempDir;

fn data_file(world: &Path, name: &str) -> PathBuf {
    world.join("data").join("minecraft").join(name)
}

fn old(path: &Path) -> PathBuf {
    let mut name = path.as_os_str().to_owned();
    name.push("_old");
    PathBuf::from(name)
}

/// A world of this server, saved twice so that the files have an `_old` copy.
fn world(level: &LevelData) -> TempDir {
    let dir = TempDir::new().unwrap();
    for _ in 0..2 {
        AnvilLevelInfo.write_world_info(level, dir.path()).unwrap();
    }
    dir
}

fn add_region_file(world: &Path) {
    let folder = world.join("dimensions/minecraft/overworld/region");
    fs::create_dir_all(&folder).unwrap();
    fs::write(folder.join("r.0.0.mca"), [0u8; 8192]).unwrap();
}

fn read_nbt(path: &Path) -> NbtCompound {
    read_gzip_compound_tag(fs::File::open(path).unwrap()).unwrap()
}

fn write_nbt(path: &Path, root: NbtCompound) {
    fs::create_dir_all(path.parent().unwrap()).unwrap();
    fs::write(path, write_gzip_compound_tag_to_bytes(root).unwrap()).unwrap();
}

fn saved_data(data: NbtCompound) -> NbtCompound {
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", MAXIMUM_SUPPORTED_WORLD_DATA_VERSION);
    root.put_compound("data", data);
    root
}

fn data_of(path: &Path) -> NbtCompound {
    read_nbt(path).get_compound("data").unwrap().clone()
}

/// The bytes of the `_corrupted_` copies of a file.
fn copies(path: &Path) -> Vec<Vec<u8>> {
    let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
    let prefix = format!("{stem}_corrupted_");
    fs::read_dir(path.parent().unwrap())
        .unwrap()
        .map(Result::unwrap)
        .filter(|entry| entry.file_name().to_string_lossy().starts_with(&prefix))
        .map(|entry| fs::read(entry.path()).unwrap())
        .collect()
}

/// The ways a file of the server breaks: its header, its middle, its end, and nothing left.
fn damaged(good: &[u8]) -> Vec<(&'static str, Vec<u8>)> {
    let mut header = good.to_vec();
    header[..10].fill(0xff);
    let mut middle = good.to_vec();
    let half = middle.len() / 2;
    middle[half - 4..half + 4].fill(0xff);
    vec![
        ("header", header),
        ("middle", middle),
        ("end", good[..good.len() * 2 / 3].to_vec()),
        ("empty", Vec::new()),
    ]
}

/// Makes a file fail to read with an IO error. `false` when this user reads every file.
#[cfg(unix)]
fn deny(path: &Path, denied: bool) -> bool {
    use std::os::unix::fs::PermissionsExt;

    let mode = if denied { 0o000 } else { 0o644 };
    fs::set_permissions(path, fs::Permissions::from_mode(mode)).unwrap();
    !denied || fs::read(path).is_err()
}

fn flat_level() -> LevelData {
    let mut level = LevelData::default(Seed(777));
    level.world_gen_settings =
        WorldGenSettings::from_preset_name("minecraft:flat", Seed(777)).unwrap();
    level
}

#[cfg(unix)]
#[test]
fn an_io_error_stops_the_save() {
    use pumpkin_world::data::safe_file::{read_gzip_or_old, write_replacing};

    let dir = TempDir::new().unwrap();
    let path = dir.path().join("a.dat");
    let mut value = NbtCompound::new();
    value.put_int("v", 1);
    let bytes = write_gzip_compound_tag_to_bytes(value).unwrap();
    write_replacing(&path, &bytes).unwrap();
    write_replacing(&path, &bytes).unwrap();

    for unreadable in [path.clone(), old(&path)] {
        // With no main file, the read goes to the `_old` copy.
        if unreadable != path {
            fs::rename(&path, dir.path().join("aside")).unwrap();
        }
        if !deny(&unreadable, true) {
            return;
        }
        let read = read_gzip_or_old(&path);
        let save = write_replacing(&path, b"default");
        deny(&unreadable, false);

        assert!(read.is_err(), "{}: no other data", unreadable.display());
        assert!(save.is_err(), "{}: no save", unreadable.display());
        assert!(copies(&path).is_empty(), "an IO error makes no copy");
        assert_eq!(fs::read(&unreadable).unwrap(), bytes);
        assert!(
            write_replacing(&path, b"default").is_err(),
            "not before a read worked"
        );
        assert!(read_gzip_or_old(&path).unwrap().is_some());
        write_replacing(&path, &bytes).unwrap();
    }
}

#[cfg(unix)]
#[test]
fn an_io_error_stops_the_start() {
    use pumpkin_world::world_info::data_files::{write_map_index, write_saved_data};

    let level = LevelData::default(Seed(1));
    let names = [
        "level.dat",
        "data/minecraft/game_rules.dat",
        "data/minecraft/world_gen_settings.dat",
        "data/minecraft/world_clocks.dat",
        "data/minecraft/weather.dat",
        "data/minecraft/wandering_trader.dat",
        "data/minecraft/random_sequences.dat",
        "data/minecraft/scoreboard.dat",
        "data/minecraft/custom_boss_events.dat",
        "data/minecraft/scheduled_events.dat",
        "data/minecraft/maps/last_id.dat",
        "dimensions/minecraft/overworld/data/minecraft/chunk_tickets.dat",
        "dimensions/minecraft/the_nether/data/minecraft/raids.dat",
    ];
    for name in names {
        let dir = world(&level);
        AnvilLevelInfo::backup_level_dat(dir.path()).unwrap();
        write_map_index(dir.path(), 3).unwrap();
        // The server writes these only for new content.
        for file in [
            "random_sequences.dat",
            "scoreboard.dat",
            "custom_boss_events.dat",
            "scheduled_events.dat",
        ] {
            write_saved_data(dir.path(), file, NbtCompound::new()).unwrap();
        }
        for dimension in ["overworld", "the_nether"] {
            let folder = dir.path().join("dimensions/minecraft").join(dimension);
            for file in ["chunk_tickets.dat", "raids.dat"] {
                write_saved_data(&folder, file, NbtCompound::new()).unwrap();
            }
        }
        let path = dir.path().join(name);
        let before = fs::read(&path).unwrap();
        if !deny(&path, true) {
            return;
        }
        let read = AnvilLevelInfo.read_world_info(dir.path());
        deny(&path, false);

        let error = read.expect_err(name).to_string();
        assert!(error.contains(&path.display().to_string()), "{error}");
        assert_eq!(fs::read(&path).unwrap(), before, "{name} changed");
        assert!(
            copies(&path).is_empty(),
            "{name}: an IO error makes no copy"
        );
        AnvilLevelInfo.read_world_info(dir.path()).expect(name);
    }

    // After a crash during a save, the `_old` copy is the only file.
    for name in ["level.dat", "data/minecraft/game_rules.dat"] {
        let dir = world(&level);
        AnvilLevelInfo::backup_level_dat(dir.path()).unwrap();
        let path = dir.path().join(name);
        fs::remove_file(&path).unwrap();
        let copy = old(&path);
        deny(&copy, true);
        let read = AnvilLevelInfo.read_world_info(dir.path());
        deny(&copy, false);
        let error = read.expect_err(name).to_string();
        assert!(error.contains(&copy.display().to_string()), "{error}");
    }
}

#[test]
fn a_broken_world_gen_settings_stops_a_world_with_regions() {
    let level = flat_level();
    let good = world(&level);
    let good_bytes = fs::read(data_file(good.path(), "world_gen_settings.dat")).unwrap();
    let mut damages = damaged(&good_bytes);
    damages.push((
        "no seed",
        write_gzip_compound_tag_to_bytes(saved_data(NbtCompound::new())).unwrap(),
    ));

    for (name, bytes) in damages {
        let dir = world(&level);
        let path = data_file(dir.path(), "world_gen_settings.dat");
        fs::write(&path, &bytes).unwrap();
        let _ = fs::remove_file(old(&path));
        add_region_file(dir.path());

        let error = AnvilLevelInfo
            .read_world_info(dir.path())
            .expect_err(name)
            .to_string();
        assert!(error.contains("world_gen_settings.dat"), "{name}: {error}");
        assert_eq!(fs::read(&path).unwrap(), bytes, "{name}");
        assert_eq!(copies(&path), std::slice::from_ref(&bytes), "{name}");

        // Without chunks there is no terrain to disagree with: the seed of level.dat counts.
        fs::remove_dir_all(dir.path().join("dimensions")).unwrap();
        let loaded = AnvilLevelInfo.read_world_info(dir.path()).expect(name);
        assert_eq!(loaded.world_gen_settings.seed, 777, "{name}");
    }
}

fn compound(entries: &[(&str, NbtTag)]) -> NbtCompound {
    let mut compound = NbtCompound::new();
    for (name, tag) in entries {
        compound.put(name, tag.clone());
    }
    compound
}

fn nbt(entries: &[(&str, NbtTag)]) -> NbtTag {
    NbtTag::Compound(compound(entries))
}

fn string(value: &str) -> NbtTag {
    NbtTag::String(value.into())
}

/// The settings of an imported world with the parts that this server does not model.
fn imported_settings() -> NbtCompound {
    let biomes = NbtTag::List(vec![nbt(&[
        ("biome", string("minecraft:plains")),
        ("parameters", nbt(&[("temperature", NbtTag::Float(0.5))])),
    ])]);
    let overworld = nbt(&[
        (
            "type",
            nbt(&[
                ("height", NbtTag::Int(512)),
                ("has_skylight", NbtTag::Byte(1)),
            ]),
        ),
        (
            "generator",
            nbt(&[
                ("type", string("minecraft:noise")),
                ("settings", string("minecraft:overworld")),
                (
                    "biome_source",
                    nbt(&[
                        ("type", string("minecraft:multi_noise")),
                        ("biomes", biomes),
                    ]),
                ),
                ("gone:option", NbtTag::Long(5)),
            ]),
        ),
    ]);
    let flat = nbt(&[
        ("type", string("minecraft:the_nether")),
        (
            "generator",
            nbt(&[
                ("type", string("minecraft:flat")),
                ("settings", nbt(&[("lakes", NbtTag::Byte(0))])),
            ]),
        ),
    ]);
    let bare = nbt(&[("type", string("gone:void")), ("gone:data", NbtTag::Int(9))]);
    compound(&[
        ("seed", NbtTag::Long(424_242)),
        ("generate_structures", NbtTag::Byte(0)),
        ("bonus_chest", NbtTag::Byte(1)),
        ("gone:setting", string("kept")),
        (
            "dimensions",
            nbt(&[
                ("minecraft:overworld", overworld),
                ("minecraft:the_nether", flat),
                ("gone:void", bare),
            ]),
        ),
    ])
}

#[test]
fn world_generation_settings_survive_a_save() {
    let dir = world(&LevelData::default(Seed(424_242)));
    let path = data_file(dir.path(), "world_gen_settings.dat");
    write_nbt(&path, saved_data(imported_settings()));

    let mut level = AnvilLevelInfo.read_world_info(dir.path()).unwrap();
    AnvilLevelInfo.write_world_info(&level, dir.path()).unwrap();
    assert_eq!(data_of(&path), imported_settings());

    // A new seed changes the seed and nothing else.
    level.world_gen_settings.seed = 7;
    AnvilLevelInfo.write_world_info(&level, dir.path()).unwrap();
    let mut expected = imported_settings();
    expected.put_long("seed", 7);
    assert_eq!(data_of(&path), expected);

    // A modelled key that the server removes does not come back from the raw copy.
    level
        .world_gen_settings
        .dimensions
        .get_mut("minecraft:overworld")
        .unwrap()
        .generator
        .biome_source = None;
    AnvilLevelInfo.write_world_info(&level, dir.path()).unwrap();
    let data = data_of(&path);
    let overworld = data
        .get_compound("dimensions")
        .and_then(|d| d.get_compound("minecraft:overworld"))
        .unwrap();
    let generator = overworld.get_compound("generator").unwrap();
    assert!(!generator.has("biome_source"));
    assert_eq!(generator.get_long("gone:option"), Some(5));
    assert!(overworld.get_compound("type").is_some());
}

#[test]
fn difficulty_settings_survive_a_save() {
    let dir = world(&LevelData::default(Seed(5)));
    let path = dir.path().join("level.dat");
    let mut root = read_nbt(&path);
    let mut data = root.get_compound("Data").unwrap().clone();
    data.put_compound(
        "difficulty_settings",
        compound(&[
            ("difficulty", string("hard")),
            ("hardcore", NbtTag::Byte(1)),
            ("locked", NbtTag::Byte(1)),
            ("gone:key", NbtTag::Int(3)),
        ]),
    );
    data.put_compound("DataPacks", compound(&[("gone:key", NbtTag::Int(4))]));
    root.put_compound("Data", data);
    write_nbt(&path, root);

    let level = AnvilLevelInfo.read_world_info(dir.path()).unwrap();
    AnvilLevelInfo.write_world_info(&level, dir.path()).unwrap();

    let data = read_nbt(&path).get_compound("Data").unwrap().clone();
    let settings = data.get_compound("difficulty_settings").unwrap();
    assert_eq!(settings.get_bool("hardcore"), Some(true));
    assert_eq!(settings.get_int("gone:key"), Some(3));
    assert_eq!(settings.get_string("difficulty"), Some("hard"));
    let packs = data.get_compound("DataPacks").unwrap();
    assert_eq!(packs.get_int("gone:key"), Some(4));
}

#[test]
fn unknown_game_rules_survive_a_save() {
    let dir = world(&LevelData::default(Seed(5)));
    let path = data_file(dir.path(), "game_rules.dat");
    let mut rules = data_of(&path);
    rules.put_int("gone:mana", 7);
    // Its feature is off in this world.
    rules.put_int("minecraft:max_minecart_speed", 40);
    rules.put_byte("minecraft:keep_inventory", 1);
    rules.put_string("minecraft:random_tick_speed", "fast".to_string());
    write_nbt(&path, saved_data(rules));
    let imported = fs::read(&path).unwrap();

    let mut level = AnvilLevelInfo.read_world_info(dir.path()).unwrap();
    assert!(level.game_rules.keep_inventory);
    // A value that does not read is replaced by the default only beside a copy.
    assert_eq!(copies(&path), [imported]);
    // `/gamerule` on a known rule.
    if let GameRuleValue::Bool(keep) = level
        .game_rules
        .get_mut(&pumpkin_data::game_rules::GameRule::KeepInventory)
    {
        *keep = false;
    }
    for _ in 0..2 {
        AnvilLevelInfo.write_world_info(&level, dir.path()).unwrap();
    }

    let rules = data_of(&path);
    assert_eq!(rules.get_int("gone:mana"), Some(7));
    assert_eq!(rules.get_int("minecraft:max_minecart_speed"), Some(40));
    assert_eq!(rules.get_byte("minecraft:keep_inventory"), Some(0));
}

#[test]
fn world_clocks_keep_their_other_keys() {
    let level = LevelData::default(Seed(5));
    let dir = world(&level);
    let path = data_file(dir.path(), "world_clocks.dat");
    let clock = |ticks| {
        nbt(&[
            ("total_ticks", NbtTag::Long(ticks)),
            ("rate", NbtTag::Float(2.0)),
            ("paused", NbtTag::Byte(1)),
        ])
    };
    let clocks = compound(&[
        ("minecraft:overworld", clock(100)),
        ("minecraft:the_end", clock(7)),
    ]);
    write_nbt(&path, saved_data(clocks));

    let mut level = AnvilLevelInfo.read_world_info(dir.path()).unwrap();
    level.day_time = 200;
    AnvilLevelInfo.write_world_info(&level, dir.path()).unwrap();

    let data = data_of(&path);
    assert_eq!(data.get("minecraft:overworld"), Some(&clock(200)));
    assert_eq!(data.get("minecraft:the_end"), Some(&clock(7)));
}

#[test]
fn a_stub_respects_the_old_file() {
    let level = LevelData::default(Seed(5));
    let dir = world(&level);
    let names = [
        "custom_boss_events.dat",
        "random_sequences.dat",
        "scoreboard.dat",
        "stopwatches.dat",
        "scheduled_events.dat",
    ];
    let paths = names.map(|name| data_file(dir.path(), name));
    for path in &paths {
        write_nbt(
            &old(path),
            saved_data(compound(&[("kept", NbtTag::Int(1))])),
        );
        let _ = fs::remove_file(path);
    }

    AnvilLevelInfo.write_world_info(&level, dir.path()).unwrap();

    for path in &paths {
        assert!(
            !path.exists(),
            "a stub hides the `_old` of {}",
            path.display()
        );
    }
}

fn raid(id: i32, status: &str) -> NbtCompound {
    let mut raid = compound(&[
        ("id", NbtTag::Int(id)),
        ("started", NbtTag::Byte(1)),
        ("active", NbtTag::Byte(1)),
        ("ticks_active", NbtTag::Long(1)),
        ("raid_omen_level", NbtTag::Int(1)),
        ("groups_spawned", NbtTag::Int(1)),
        ("cooldown_ticks", NbtTag::Int(1)),
        ("post_raid_ticks", NbtTag::Int(0)),
        ("total_health", NbtTag::Float(1.0)),
        ("group_count", NbtTag::Int(1)),
        ("center", NbtTag::IntArray(vec![0, 64, 0])),
    ]);
    raid.put_string("status", status.to_string());
    raid
}

#[test]
fn unread_raids_survive_a_save() {
    let dir = TempDir::new().unwrap();
    let path = data_file(dir.path(), "raids.dat");
    let mut broken = raid(8, "ongoing");
    broken.child_tags.remove("center");
    let unknown_status = raid(9, "gone:frozen");
    let raids = vec![
        NbtTag::Compound(raid(1, "ongoing")),
        NbtTag::Compound(broken.clone()),
        NbtTag::Compound(unknown_status.clone()),
    ];
    write_nbt(
        &path,
        saved_data(compound(&[
            ("raids", NbtTag::List(raids)),
            ("next_id", NbtTag::Int(2)),
        ])),
    );

    let mut data = read_raids(dir.path());
    assert_eq!(data.raids.len(), 1);
    assert!(data.next_id >= 9, "a new raid must not take a kept id");
    // The game removes the raid it knows: it does not come back.
    data.raids.clear();
    for _ in 0..2 {
        write_raids(dir.path(), &data).unwrap();
    }

    assert_eq!(
        data_of(&path).get_list("raids").unwrap(),
        [NbtTag::Compound(broken), NbtTag::Compound(unknown_status)]
    );
}

#[test]
fn a_saved_data_file_without_data_is_kept() {
    let dir = TempDir::new().unwrap();
    let path = data_file(dir.path(), "raids.dat");
    let mut root = NbtCompound::new();
    root.put_int("Data", 1);
    write_nbt(&path, root);
    let before = fs::read(&path).unwrap();

    let data = read_raids(dir.path());
    write_raids(dir.path(), &data).unwrap();

    assert_eq!(copies(&path), [before]);
}

#[test]
fn unread_sequences_survive_a_save() {
    let dir = TempDir::new().unwrap();
    let path = data_file(dir.path(), "random_sequences.dat");
    let good = nbt(&[("source", NbtTag::LongArray(vec![1, 2]))]);
    let broken = nbt(&[("gone:source", string("x"))]);
    write_nbt(
        &path,
        saved_data(compound(&[
            ("salt", NbtTag::Int(3)),
            (
                "sequences",
                nbt(&[("minecraft:good", good), ("gone:loot", broken.clone())]),
            ),
        ])),
    );

    let mut data = read_random_sequences(dir.path());
    // `/random reset *`: the sequences the server knows do not come back.
    data.sequences.clear();
    for _ in 0..2 {
        write_random_sequences(dir.path(), &data).unwrap();
    }

    let sequences = data_of(&path).get_compound("sequences").unwrap().clone();
    assert_eq!(sequences, compound(&[("gone:loot", broken)]));
}

fn saved_map() -> MapSavedData {
    let banner = |x| MapBannerSaveData {
        pos: [x, 64, 0],
        color: "red".to_string(),
        name: None,
    };
    MapSavedData {
        dimension: "minecraft:overworld".to_string(),
        center_x: 0,
        center_z: 0,
        scale: 1,
        colors: Box::new([3; MAP_COLORS_LEN]),
        tracking_position: true,
        unlimited_tracking: false,
        locked: false,
        banners: vec![banner(1), banner(2)],
        frames: Vec::new(),
    }
}

#[test]
fn unread_map_content_survives_a_save() {
    let dir = TempDir::new().unwrap();
    let path = data_file(dir.path(), "maps/4.dat");
    write_map_data(dir.path(), 4, &saved_map()).unwrap();
    let broken_banner = nbt(&[("color", string("gone:ultraviolet"))]);
    let broken_frame = nbt(&[("pos", NbtTag::IntArray(vec![1, 2, 3]))]);
    let mut data = data_of(&path);
    let mut banners = data.get_list("banners").unwrap().to_vec();
    banners.push(broken_banner.clone());
    data.put_list("banners", banners);
    data.put_list("frames", vec![broken_frame.clone()]);
    write_nbt(&path, saved_data(data));

    let mut map = read_map_data(dir.path(), 4).unwrap().unwrap();
    map.banners.remove(0);
    for _ in 0..2 {
        write_map_data(dir.path(), 4, &map).unwrap();
    }

    let data = data_of(&path);
    let banners = data.get_list("banners").unwrap();
    assert_eq!(
        banners.len(),
        2,
        "the removed banner came back: {banners:?}"
    );
    assert_eq!(banners[1], broken_banner);
    assert_eq!(data.get_list("frames").unwrap(), [broken_frame]);
}

#[test]
fn a_map_with_a_wrong_colors_length_is_kept() {
    let dir = TempDir::new().unwrap();
    let path = data_file(dir.path(), "maps/4.dat");
    write_map_data(dir.path(), 4, &saved_map()).unwrap();
    let mut data = data_of(&path);
    let colors = vec![3i8; MAP_COLORS_LEN - 1].into_boxed_slice();
    data.put("colors", NbtTag::ByteArray(colors));
    write_nbt(&path, saved_data(data));
    let before = fs::read(&path).unwrap();

    assert!(read_map_data(dir.path(), 4).is_err());
    assert_eq!(copies(&path), [before]);
}
