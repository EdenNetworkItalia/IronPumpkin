//! The fail-safe data rule for the start of a world, the map index and the data pack list.
#![allow(clippy::unwrap_used, clippy::expect_used)]

use std::{fs, path::Path, sync::Arc};

use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
use pumpkin_core::{
    data::{VanillaData, datapack::DatapackManager},
    server::Server,
    world::map::{MapData, MapManager},
};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::world_seed::Seed;
use pumpkin_world::world_info::{
    DataPacks, LevelData,
    data_files::{MAP_COLORS_LEN, MapBannerSaveData, MapSavedData, write_map_index},
};
use tempfile::TempDir;

async fn start(world: &Path) -> Result<Arc<Server>, String> {
    let basic = BasicConfiguration {
        seed: Seed(123),
        default_level_name: world.to_string_lossy().into_owned(),
        allow_nether: false,
        allow_end: false,
        ..BasicConfiguration::default()
    };
    let mut advanced = AdvancedConfiguration::default();
    advanced.networking.bedrock.online_mode = false;
    advanced.networking.bedrock.authentication.enabled = false;
    let telemetry = TelemetryConfig {
        enabled: false,
        ..TelemetryConfig::default()
    };
    let data = VanillaData {
        banned_ip_list: Default::default(),
        banned_player_list: Default::default(),
        operator_config: Default::default(),
        user_cache: Default::default(),
        whitelist_config: Default::default(),
    };
    Server::new(basic, advanced, telemetry, data, Vec::new())
        .await
        .map_err(|error| error.to_string())
}

#[tokio::test]
async fn a_world_without_level_dat_is_refused() {
    let dir = TempDir::new().unwrap();
    let region = dir.path().join("dimensions/minecraft/the_nether/region");
    fs::create_dir_all(&region).unwrap();
    fs::write(region.join("r.0.0.mca"), [0u8; 8192]).unwrap();

    let started = start(dir.path()).await;

    let error = match started {
        Ok(server) => {
            server.shutdown().await;
            panic!("a new world started over old region files");
        }
        Err(error) => error,
    };
    assert!(error.contains("level.dat"), "{error}");
    assert!(!dir.path().join("level.dat").exists());
    assert!(!dir.path().join("data").exists(), "a default was saved");
}

#[test]
fn a_lost_index_starts_after_the_last_map() {
    let dir = TempDir::new().unwrap();
    let maps = dir.path().join("data/minecraft/maps");
    fs::create_dir_all(&maps).unwrap();
    for name in ["0.dat", "1.dat", "5.dat_old", "9_corrupted_x.dat"] {
        fs::write(maps.join(name), b"map").unwrap();
    }
    let next = || MapManager::new(dir.path().to_path_buf(), 0).next_map_id();

    assert_eq!(next(), 6, "no index");

    fs::write(maps.join("last_id.dat"), b"broken").unwrap();
    assert_eq!(next(), 6, "a broken index");

    // An index from before the last maps, as the `_old` copy of an index is.
    fs::remove_file(maps.join("last_id.dat")).unwrap();
    write_map_index(dir.path(), 1).unwrap();
    assert_eq!(next(), 6, "a stale index");
}

#[test]
fn a_banner_name_that_does_not_parse_stays() {
    let name = NbtTag::List(vec![NbtTag::Int(3)]);
    let saved = MapSavedData {
        dimension: "minecraft:overworld".to_string(),
        center_x: 0,
        center_z: 0,
        scale: 0,
        colors: Box::new([0; MAP_COLORS_LEN]),
        tracking_position: true,
        unlimited_tracking: false,
        locked: false,
        banners: vec![MapBannerSaveData {
            pos: [1, 64, 1],
            color: "red".to_string(),
            name: Some(name.clone()),
        }],
        frames: Vec::new(),
    };

    let map = MapData::from_saved_data(saved).unwrap();

    assert_eq!(map.to_saved_data().banners[0].name, Some(name));
}

fn packs(ids: &[&str]) -> Vec<String> {
    ids.iter().map(|id| (*id).to_string()).collect()
}

#[tokio::test]
async fn an_absent_pack_keeps_its_place() {
    let dir = TempDir::new().unwrap();
    for name in ["a", "b"] {
        let pack = dir.path().join("datapacks").join(name);
        fs::create_dir_all(&pack).unwrap();
        fs::write(
            pack.join("pack.mcmeta"),
            r#"{"pack":{"description":"test","min_format":1,"max_format":999}}"#,
        )
        .unwrap();
    }
    let saved = packs(&["vanilla", "file/b", "file/gone", "file/a"]);
    let mut level = LevelData::default(Seed(1));
    level.data_packs = DataPacks {
        enabled: saved.clone(),
        disabled: packs(&["file/off"]),
    };

    DatapackManager::configure_world_packs(dir.path(), &mut level, false);
    assert_eq!(level.data_packs.enabled, saved);
    let off = "file/off".to_string();
    assert!(level.data_packs.disabled.contains(&off));

    let server = start(dir.path()).await.unwrap();
    server.level_info.rcu(|info| {
        let mut info = (**info).clone();
        info.data_packs.clone_from(&level.data_packs);
        info
    });
    let enabled = DatapackManager::get_enabled_packs(&server);
    let available = DatapackManager::get_available_packs(&server);
    let disabled = DatapackManager::disable_pack(&server, "gone");
    let after = server.level_info.load().data_packs.clone();
    server.shutdown().await;

    assert!(!enabled.contains(&"file/gone".to_string()), "{enabled:?}");
    assert!(enabled.contains(&"file/a".to_string()), "{enabled:?}");
    assert!(!available.contains(&"file/gone".to_string()));
    // An administrator can still remove it.
    assert_eq!(disabled, Ok(()));
    assert_eq!(after.enabled, packs(&["vanilla", "file/b", "file/a"]));
}
