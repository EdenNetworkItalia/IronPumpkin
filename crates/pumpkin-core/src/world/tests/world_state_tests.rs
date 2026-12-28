//! `world_border.dat`, `weather.dat` and `world_clocks.dat` carry the state across a restart.

use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

use pumpkin_config::{AdvancedConfiguration, BasicConfiguration, TelemetryConfig};
use pumpkin_data::dimension::Dimension;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::java::client::play::{
    CGameEvent, CInitializeWorldBorder, CKeepAlive, CUpdateTime, GameEvent,
};
use pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder;
use pumpkin_protocol::packet::MultiVersionJavaPacket;
use pumpkin_protocol::ser::NetworkReadExt;
use pumpkin_world::world_info::MAXIMUM_SUPPORTED_WORLD_DATA_VERSION;

use crate::data::VanillaData;
use crate::entity::ai::test_support;
use crate::server::Server;
use crate::world::World;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// A server with the Nether and the End.
async fn start(folder: &tempfile::TempDir) -> Result<Arc<Server>, Box<dyn std::error::Error>> {
    let basic_config = BasicConfiguration {
        default_level_name: folder.path().to_string_lossy().into_owned(),
        allow_chat_reports: false,
        ..Default::default()
    };
    let mut advanced_config = AdvancedConfiguration::default();
    advanced_config.update_checker.enabled = false;
    advanced_config.networking.java.online_mode = false;
    advanced_config.networking.bedrock.enabled = false;
    advanced_config.networking.bedrock.authentication.enabled = false;
    Ok(Server::new(
        basic_config,
        advanced_config,
        TelemetryConfig::default(),
        VanillaData::default(),
        Vec::new(),
    )
    .await?)
}

async fn stop(server: Arc<Server>) {
    server.shutdown().await;
    drop(server);
}

fn overworld(server: &Server) -> Arc<World> {
    server.get_world_from_dimension(&Dimension::OVERWORLD)
}

fn server_file(folder: &Path, name: &str) -> PathBuf {
    folder.join("data/minecraft").join(name)
}

fn border_file(folder: &Path, dimension: &str) -> PathBuf {
    folder
        .join("dimensions/minecraft")
        .join(dimension)
        .join("data/minecraft/world_border.dat")
}

fn compound(entries: &[(&str, NbtTag)]) -> NbtCompound {
    let mut compound = NbtCompound::new();
    for (key, value) in entries {
        compound.put(key, value.clone());
    }
    compound
}

fn write_data(path: &Path, data: NbtCompound) -> TestResult {
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", MAXIMUM_SUPPORTED_WORLD_DATA_VERSION);
    root.put_compound("data", data);
    std::fs::create_dir_all(path.parent().ok_or("no folder")?)?;
    let bytes = pumpkin_nbt::nbt_compress::write_gzip_compound_tag_to_bytes(root)?;
    std::fs::write(path, bytes)?;
    Ok(())
}

fn read_data(path: &Path) -> Result<NbtCompound, Box<dyn std::error::Error>> {
    let bytes = std::fs::read(path)?;
    let root = pumpkin_nbt::nbt_compress::read_gzip_compound_tag(std::io::Cursor::new(bytes))?;
    Ok(root.get_compound("data").cloned().ok_or("no data")?)
}

fn border_data(size: f64) -> NbtCompound {
    compound(&[
        ("center_x", NbtTag::Double(12.5)),
        ("center_z", NbtTag::Double(-7.0)),
        ("damage_per_block", NbtTag::Double(0.2)),
        ("safe_zone", NbtTag::Double(5.0)),
        ("warning_blocks", NbtTag::Int(5)),
        ("warning_time", NbtTag::Int(300)),
        ("size", NbtTag::Double(size)),
        ("lerp_time", NbtTag::Long(0)),
        ("lerp_target", NbtTag::Double(size)),
    ])
}

fn weather_data() -> NbtCompound {
    compound(&[
        ("clear_weather_time", NbtTag::Int(0)),
        ("rain_time", NbtTag::Int(5000)),
        ("thunder_time", NbtTag::Int(3000)),
        ("raining", NbtTag::Byte(1)),
        ("thundering", NbtTag::Byte(1)),
    ])
}

fn clocks_data() -> NbtCompound {
    let overworld = compound(&[
        ("total_ticks", NbtTag::Long(13_000)),
        ("partial_tick", NbtTag::Float(0.25)),
        ("rate", NbtTag::Float(2.5)),
        ("paused", NbtTag::Byte(1)),
    ]);
    let end = compound(&[("total_ticks", NbtTag::Long(500))]);
    compound(&[
        ("minecraft:overworld", NbtTag::Compound(overworld)),
        ("minecraft:the_end", NbtTag::Compound(end)),
    ])
}

/// The three files of a world, as vanilla writes them.
fn files(folder: &Path) -> [(PathBuf, NbtCompound); 3] {
    [
        (border_file(folder, "overworld"), border_data(800.0)),
        (server_file(folder, "weather.dat"), weather_data()),
        (server_file(folder, "world_clocks.dat"), clocks_data()),
    ]
}

/// A world with a first save, then `change` on its files.
async fn world_with(
    folder: &tempfile::TempDir,
    change: impl FnOnce(&Path) -> TestResult,
) -> Result<Arc<Server>, Box<dyn std::error::Error>> {
    stop(start(folder).await?).await;
    change(folder.path())?;
    start(folder).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_world_border_is_saved_in_each_dimension() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = start(&folder).await?;
    let world = overworld(&server);
    {
        let mut border = world.worldborder.lock().unwrap();
        border.set_center(&world, 100.0, -200.0);
        border.set_diameter(&world, 500.0, None);
        border.set_diameter(&world, 1000.0, Some(4000));
        border.set_damage_per_block(1.5);
        border.set_damage_buffer(3.0);
        border.set_warning_distance(&world, 7);
        border.set_warning_delay(&world, 200);
    };
    for _ in 0..100 {
        world.tick_environment();
    }
    let nether = server.get_world_from_dimension(&Dimension::THE_NETHER);
    nether
        .worldborder
        .lock()
        .unwrap()
        .set_diameter(&nether, 64.0, None);
    drop((world, nether));
    stop(server).await;

    let saved = read_data(&border_file(folder.path(), "overworld"))?;
    assert_eq!(saved.get_double("size"), Some(512.5));
    assert_eq!(saved.get_long("lerp_time"), Some(3900));
    assert_eq!(saved.get_double("lerp_target"), Some(1000.0));
    assert_eq!(saved.get_double("safe_zone"), Some(3.0));

    let server = start(&folder).await?;
    {
        let world = overworld(&server);
        let border = world.worldborder.lock().unwrap();
        assert_eq!((border.center_x, border.center_z), (100.0, -200.0));
        assert_eq!(
            (border.old_diameter, border.new_diameter, border.speed),
            (512.5, 1000.0, 3900)
        );
        assert_eq!((border.damage_per_block, border.buffer), (1.5, 3.0));
        assert_eq!((border.warning_blocks, border.warning_time), (7, 200));
        let nether = server.get_world_from_dimension(&Dimension::THE_NETHER);
        let nether = nether.worldborder.lock().unwrap();
        assert_eq!((nether.center_x, nether.new_diameter), (0.0, 64.0));
    };
    stop(server).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_weather_is_saved() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = start(&folder).await?;
    {
        let world = overworld(&server);
        let mut weather = world.weather.lock().unwrap();
        weather.raining = true;
        weather.rain_time = 5000;
        weather.thundering = true;
        weather.thunder_time = 3000;
    };
    stop(server).await;

    assert_eq!(
        read_data(&server_file(folder.path(), "weather.dat"))?,
        weather_data()
    );
    let server = start(&folder).await?;
    {
        let world = overworld(&server);
        let weather = world.weather.lock().unwrap();
        assert!(weather.raining && weather.thundering);
        assert_eq!((weather.rain_time, weather.thunder_time), (5000, 3000));
        // Vanilla `ServerLevel.prepareWeather`.
        assert_eq!((weather.rain_level, weather.thunder_level), (1.0, 1.0));
    };
    stop(server).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_clocks_are_saved() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = start(&folder).await?;
    {
        let world = overworld(&server);
        let mut time = world.level_time.lock().unwrap();
        time.time_of_day = 13_000;
        time.partial_tick = 0.25;
        time.rate = 2.5;
        time.paused = true;
        let end = server.get_world_from_dimension(&Dimension::THE_END);
        end.level_time.lock().unwrap().time_of_day = 500;
    };
    stop(server).await;

    assert_eq!(
        read_data(&server_file(folder.path(), "world_clocks.dat"))?,
        clocks_data()
    );
    let server = start(&folder).await?;
    {
        let world = overworld(&server);
        let time = world.level_time.lock().unwrap();
        assert_eq!(
            (time.time_of_day, time.partial_tick, time.rate, time.paused),
            (13_000, 0.25, 2.5, true)
        );
        let end = server.get_world_from_dimension(&Dimension::THE_END);
        let time = end.level_time.lock().unwrap();
        assert_eq!(
            (time.time_of_day, time.rate, time.paused),
            (500, 1.0, false)
        );
    };
    stop(server).await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_joining_client_gets_the_restored_state() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = world_with(&folder, |folder| {
        for (path, data) in files(folder) {
            write_data(&path, data)?;
        }
        Ok(())
    })
    .await?;
    let world = overworld(&server);
    let (player, peer) = test_support::java_sound_recipient(&server, &world, "Joiner")?;
    let client = player.client.java().ok_or("no java client")?;
    let version = client.version.load();
    let reader = tokio::spawn(async move {
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let mut packets = Vec::new();
        while let Ok(packet) = decoder.get_raw_packet().await {
            if packet.id == CKeepAlive::to_id(version) {
                break;
            }
            packets.push((packet.id, packet.payload.to_vec()));
        }
        packets
    });
    let level = server.level_info.load();
    let spawn = pumpkin_util::math::vector2::Vector2::new(level.spawn_x >> 4, level.spawn_z >> 4);
    world.level.get_or_fetch_chunk(spawn, |_| ()).await;
    // The join ends with a wait for an answer of the client, and no client answers here.
    let join = world.spawn_java_player(&server.basic_config, &player, &server);
    let _ = tokio::time::timeout(Duration::from_secs(10), join).await;
    // The clocks of a player in the Nether: it has none of its own.
    player.send_time(&server.get_world_from_dimension(&Dimension::THE_NETHER));
    client.try_send_packet(&CKeepAlive::new(1));
    let packets = tokio::time::timeout(Duration::from_secs(30), reader).await??;
    let of = |id: i32| {
        packets
            .iter()
            .filter(move |(packet, _)| *packet == id)
            .map(|(_, payload)| payload.as_slice())
    };

    let mut border = of(CInitializeWorldBorder::to_id(version))
        .next()
        .ok_or("no border")?;
    let values = [(); 4].map(|()| border.get_f64_be().unwrap());
    assert_eq!(values, [12.5, -7.0, 800.0, 800.0]);

    let mut clocks = Vec::new();
    for mut payload in of(CUpdateTime::to_id(version)) {
        payload.get_i64_be()?;
        let mut entries = Vec::new();
        for _ in 0..payload.get_var_int()?.0 {
            let id = payload.get_var_int()?.0;
            let ticks = payload.get_var_long()?.0;
            payload.get_f32_be()?;
            entries.push((id, ticks, payload.get_f32_be()?));
        }
        clocks.push(entries);
    }
    // The paused overworld clock has the rate 0 on the wire.
    let both = vec![(0, 13_000, 0.0), (1, 500, 1.0)];
    assert_eq!(clocks.first(), Some(&both), "at the join");
    assert_eq!(clocks.last(), Some(&both), "in the Nether");

    let weather: Vec<(u8, f32)> = of(CGameEvent::to_id(version))
        .map(|mut payload| {
            let event = payload.get_u8().unwrap();
            (event, payload.get_f32_be().unwrap())
        })
        .collect();
    for expected in [
        (GameEvent::BeginRaining as u8, 0.0),
        (GameEvent::RainLevelChange as u8, 1.0),
        (GameEvent::ThunderLevelChange as u8, 1.0),
    ] {
        assert!(
            weather.contains(&expected),
            "{expected:?} is not in {weather:?}"
        );
    }
    stop(server).await;
    Ok(())
}

/// A time change reaches the players of the End as the clock of the End.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_time_of_the_end_is_the_clock_of_the_end() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = start(&folder).await?;
    let end = server.get_world_from_dimension(&Dimension::THE_END);
    let (player, peer) = test_support::java_sound_recipient(&server, &end, "Ender")?;
    let client = player.client.java().ok_or("no java client")?;
    let version = client.version.load();
    end.level_time.lock().unwrap().send_time(&end);
    client.try_send_packet(&CKeepAlive::new(1));
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let mut clocks = Vec::new();
    loop {
        let packet =
            tokio::time::timeout(Duration::from_secs(30), decoder.get_raw_packet()).await??;
        if packet.id == CKeepAlive::to_id(version) {
            break;
        }
        if packet.id == CUpdateTime::to_id(version) {
            let mut payload = packet.payload.as_ref();
            payload.get_i64_be()?;
            assert_eq!(payload.get_var_int()?.0, 1, "one clock");
            clocks.push(payload.get_var_int()?.0);
        }
    }
    assert_eq!(clocks, [1]);
    stop(server).await;
    Ok(())
}

/// Criterion 5: vanilla writes these files only for new content.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_vanilla_file_stays_as_it_is() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = world_with(&folder, |folder| {
        for (path, data) in files(folder) {
            write_data(&path, data)?;
            let mut old = path.into_os_string();
            old.push("_old");
            let _ = std::fs::remove_file(old);
        }
        Ok(())
    })
    .await?;
    let bytes = files(folder.path()).map(|(path, _)| std::fs::read(path).unwrap());
    server.save_all().await?;
    stop(server).await;
    for ((path, data), bytes) in files(folder.path()).into_iter().zip(bytes) {
        assert_eq!(read_data(&path)?, data, "{}", path.display());
        assert_eq!(std::fs::read(&path)?, bytes, "{}", path.display());
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_keys_and_clocks_are_written_back() -> TestResult {
    let unknown = NbtTag::Int(7);
    let folder = tempfile::tempdir()?;
    let server = world_with(&folder, |folder| {
        for (path, mut data) in files(folder) {
            data.put("gone:key", unknown.clone());
            write_data(&path, data)?;
        }
        let path = server_file(folder, "world_clocks.dat");
        let mut data = read_data(&path)?;
        let gone = compound(&[("total_ticks", NbtTag::Long(9))]);
        data.put_compound("gone:moon", gone);
        let mut overworld = data.get_compound("minecraft:overworld").unwrap().clone();
        overworld.put("gone:phase", unknown.clone());
        data.put_compound("minecraft:overworld", overworld);
        write_data(&path, data)
    })
    .await?;
    {
        let world = overworld(&server);
        world
            .worldborder
            .lock()
            .unwrap()
            .set_diameter(&world, 900.0, None);
        world.weather.lock().unwrap().rain_time = 77;
        world.level_time.lock().unwrap().time_of_day = 14_000;
    };
    stop(server).await;

    let border = read_data(&border_file(folder.path(), "overworld"))?;
    assert_eq!(border.get_double("size"), Some(900.0));
    assert_eq!(border.get("gone:key"), Some(&unknown));
    let weather = read_data(&server_file(folder.path(), "weather.dat"))?;
    assert_eq!(weather.get_int("rain_time"), Some(77));
    assert_eq!(weather.get("gone:key"), Some(&unknown));
    let clocks = read_data(&server_file(folder.path(), "world_clocks.dat"))?;
    let overworld = clocks.get_compound("minecraft:overworld").ok_or("gone")?;
    assert_eq!(overworld.get_long("total_ticks"), Some(14_000));
    assert_eq!(overworld.get("gone:phase"), Some(&unknown));
    assert_eq!(clocks.get("gone:key"), Some(&unknown));
    let gone = clocks
        .get_compound("gone:moon")
        .ok_or("the clock is gone")?;
    assert_eq!(gone.get_long("total_ticks"), Some(9));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_file_that_does_not_read_is_copied_before_a_new_one() -> TestResult {
    let folder = tempfile::tempdir()?;
    let mut originals = Vec::new();
    let server = world_with(&folder, |folder| {
        // One value of each file has a wrong content.
        for ((path, mut data), (key, value)) in files(folder).into_iter().zip([
            ("center_x", NbtTag::Double(1.0e9)),
            ("rain_time", NbtTag::String("soon".into())),
            (
                "minecraft:overworld",
                NbtTag::Compound(compound(&[
                    ("total_ticks", NbtTag::Long(3)),
                    ("rate", NbtTag::Float(-1.0)),
                ])),
            ),
        ]) {
            data.put(key, value);
            write_data(&path, data)?;
            let mut old = path.clone().into_os_string();
            old.push("_old");
            let _ = std::fs::remove_file(old);
            originals.push((path.clone(), std::fs::read(path)?));
        }
        Ok(())
    })
    .await?;
    server.save_all().await?;
    stop(server).await;

    for (path, original) in originals {
        let stem = path.file_stem().unwrap().to_string_lossy().into_owned();
        let copies: Vec<_> = std::fs::read_dir(path.parent().unwrap())?
            .map(|entry| entry.unwrap().path())
            .filter(|copy| {
                let name = copy.file_name().unwrap().to_string_lossy().into_owned();
                name.starts_with(&format!("{stem}_corrupted_"))
            })
            .collect();
        assert_eq!(copies.len(), 1, "{}", path.display());
        assert_eq!(std::fs::read(&copies[0])?, original);
        assert_ne!(std::fs::read(&path)?, original, "no new file");
    }
    // The clock that reads is not lost with the one that does not.
    let clocks = read_data(&server_file(folder.path(), "world_clocks.dat"))?;
    let end = clocks.get_compound("minecraft:the_end").ok_or("no clock")?;
    assert_eq!(end.get_long("total_ticks"), Some(500));
    Ok(())
}

/// Criterion 6: the files of a world that an earlier build saved.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_existing_world_keeps_its_time() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = world_with(&folder, |folder| {
        // Earlier builds wrote only the time, and the version inside `data`.
        let clock = compound(&[("total_ticks", NbtTag::Long(123_456))]);
        let data = compound(&[
            ("minecraft:overworld", NbtTag::Compound(clock)),
            (
                "DataVersion",
                NbtTag::Int(MAXIMUM_SUPPORTED_WORLD_DATA_VERSION),
            ),
        ]);
        write_data(&server_file(folder, "world_clocks.dat"), data)
    })
    .await?;
    assert_eq!(overworld(&server).get_time_of_day(), 123_456);
    stop(server).await;

    let server = start(&folder).await?;
    assert_eq!(overworld(&server).get_time_of_day(), 123_456);
    let clocks = read_data(&server_file(folder.path(), "world_clocks.dat"))?;
    assert!(!clocks.has("DataVersion"));
    stop(server).await;
    Ok(())
}
