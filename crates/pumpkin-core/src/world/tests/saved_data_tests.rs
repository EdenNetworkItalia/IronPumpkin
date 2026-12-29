//! The saved data that `data/minecraft` holds.

use crate::command::commands::data::{DataAccessor, StorageDataAccessor};
use crate::command::{CommandSender, CommandSource};
use crate::entity::ai::test_support;
use crate::entity::player::Player;
use crate::net::bedrock::nethernet::{test_client, test_packets};
use crate::net::{ClientPlatform, GameProfile, PlayerConfig};
use crate::server::Server;
use crate::world::World;
use crate::world::scoreboard::{NoTarget, ObjectiveCriterion, Scoreboard};
use pumpkin_data::dimension::Dimension;
use pumpkin_data::dynamic::BlockDefinition;
use pumpkin_data::scoreboard::ScoreboardDisplaySlot;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::NumberFormat;
use pumpkin_protocol::bedrock::client::boss_event::CBossEvent;
use pumpkin_protocol::bedrock::server::set_local_player_as_initialized::SSetLocalPlayerAsInitialized;
use pumpkin_protocol::codec::{var_uint::VarUInt, var_ulong::VarULong};
use pumpkin_protocol::java::client::play::RenderType;
use pumpkin_protocol::packet::Packet;
use pumpkin_protocol::serial::PacketRead;
use pumpkin_util::GameMode;
use pumpkin_util::identifier::Identifier;
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
use pumpkin_util::text::TextComponent;
use pumpkin_world::world_info::MAXIMUM_SUPPORTED_WORLD_DATA_VERSION;
use pumpkin_world::world_info::data_files::{minecraft_data_dir, read_random_sequences};
use std::path::{Path, PathBuf};
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Runs the tick that starts an autosave. `false`: it did not return in ten seconds.
async fn autosave_tick(world: &Arc<World>) -> (bool, tokio::task::JoinHandle<()>) {
    let server = world.server.upgrade().unwrap();
    let mut tick = tokio::task::spawn_blocking(move || {
        server.autosave_at_next_tick();
        server.tick_saves();
    });
    let returned = tokio::time::timeout(Duration::from_secs(10), &mut tick)
        .await
        .is_ok();
    // A finished task must not be awaited again.
    let rest = if returned {
        tokio::spawn(async {})
    } else {
        tick
    };
    (returned, rest)
}

fn sequence(server: &Server, id: &str) -> crate::world::random_sequences::SequenceHandle {
    let id = Identifier::parse(id).unwrap();
    server
        .random_sequences
        .lock()
        .unwrap()
        .get_or_create(&id, 42)
        .handle()
}

fn set_salt(server: &Server, salt: i32) {
    server
        .random_sequences
        .lock()
        .unwrap()
        .set_seed_defaults(salt, true, true);
}

/// A roll that holds a sequence stands for a slow disk: the save waits for it. The tick does
/// not, and the save of a later tick is not replaced by the save of an earlier one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_autosave_tick_queues_its_saves_in_order() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let roll = sequence(&server, "minecraft:slow").check_out();

    set_salt(&server, 1);
    let (first, first_rest) = autosave_tick(&world).await;
    set_salt(&server, 2);
    let (second, second_rest) = if first {
        autosave_tick(&world).await
    } else {
        (false, tokio::spawn(async {}))
    };
    drop(roll);
    first_rest.await?;
    second_rest.await?;
    assert!(first && second, "the tick waited for the save");

    server.save_all().await?;
    let saved = read_random_sequences(folder.path());
    assert_eq!(saved.salt, 2);
    assert!(saved.sequences.contains_key("minecraft:slow"));
    server.shutdown().await;
    Ok(())
}

/// Vanilla `SavedDataStorage` writes what is dirty: a new world has no
/// `random_sequences.dat`, and an unchanged one is not written again.
#[tokio::test]
async fn a_saved_data_file_is_written_only_for_new_content() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let file = minecraft_data_dir(folder.path()).join("random_sequences.dat");
    let old = minecraft_data_dir(folder.path()).join("random_sequences.dat_old");
    server.save_all().await?;
    assert!(!file.exists(), "a file with nothing to save");

    set_salt(&server, 1);
    server.save_all().await?;
    assert_eq!(read_random_sequences(folder.path()).salt, 1);
    server.save_all().await?;
    assert!(!old.exists(), "the unchanged file was written again");

    set_salt(&server, 3);
    server.shutdown().await;
    assert_eq!(read_random_sequences(folder.path()).salt, 3);
    Ok(())
}

fn try_run(server: &Arc<Server>, command: &str) -> Result<i32, String> {
    let source = CommandSource::new(
        CommandSender::Console,
        server.get_world_from_dimension(&Dimension::OVERWORLD),
        None,
        Vector3::new(0.0, 0.0, 0.0),
        Vector2::new(0.0, 0.0),
        "Test".to_string(),
        TextComponent::text("Test"),
        server.clone(),
    )
    .with_silent();
    server
        .command_dispatcher
        .load()
        .execute_input(command, &source)
        .map_err(|err| err.message.get_text())
}

fn run(server: &Arc<Server>, command: &str) {
    try_run(server, command).unwrap_or_else(|err| panic!("{command}: {err}"));
}

async fn restart(
    folder: &tempfile::TempDir,
    server: Arc<Server>,
) -> Result<Arc<Server>, Box<dyn std::error::Error>> {
    server.shutdown().await;
    drop(server);
    Ok(test_support::server(folder).await?)
}

fn data_file(folder: &Path, namespace: &str, name: &str) -> PathBuf {
    folder.join("data").join(namespace).join(name)
}

fn write_data(path: &Path, data: NbtCompound) -> TestResult {
    write_data_of(path, MAXIMUM_SUPPORTED_WORLD_DATA_VERSION, data)
}

fn write_data_of(path: &Path, version: i32, data: NbtCompound) -> TestResult {
    let mut root = NbtCompound::new();
    root.put_int("DataVersion", version);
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

fn compound(entries: &[(&str, NbtTag)]) -> NbtCompound {
    let mut compound = NbtCompound::new();
    for (key, value) in entries {
        compound.put(key, value.clone());
    }
    compound
}

fn text(value: &str) -> NbtTag {
    NbtTag::String(value.to_string().into())
}

fn list(data: &NbtCompound, key: &str) -> Vec<NbtCompound> {
    data.get_list(key)
        .unwrap_or_default()
        .iter()
        .filter_map(|tag| tag.extract_compound().cloned())
        .collect()
}

fn named<'a>(entries: &'a [NbtCompound], name: &str) -> &'a NbtCompound {
    entries
        .iter()
        .find(|entry| entry.get_string("Name") == Some(name))
        .unwrap_or_else(|| panic!("no entry {name}"))
}

#[tokio::test]
async fn the_scoreboard_is_saved() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    for command in [
        "scoreboard objectives add kills dummy \"Kills\"",
        "scoreboard objectives add lives trigger",
        "scoreboard objectives setdisplay sidebar kills",
        "scoreboard objectives setdisplay sidebar.team.red lives",
        "scoreboard players set alice kills 5",
        "scoreboard players enable alice lives",
        "team add red \"Red team\"",
        "team modify red color red",
        "team modify red friendlyFire false",
        "team modify red nametagVisibility never",
        "team modify red collisionRule pushOwnTeam",
        "team modify red deathMessageVisibility hideForOtherTeams",
        "team modify red prefix \"[R]\"",
        "team join red alice",
        "team add plain",
    ] {
        run(&server, command);
    }
    {
        // The server has no command for these values.
        let mut scoreboard = server.scoreboard.lock().unwrap();
        let mut kills = scoreboard
            .get_objective("kills")
            .ok_or("no objective")?
            .clone();
        kills.render_type = RenderType::Hearts;
        kills.number_format = Some(NumberFormat::Blank);
        scoreboard.update_objective(&NoTarget, kills);
        let mut score = scoreboard
            .get_score("alice", "kills")
            .ok_or("no score")?
            .clone();
        score.display_name = Some(TextComponent::text("Alice"));
        scoreboard.update_score(&NoTarget, score);
    };
    let server = restart(&folder, server).await?;

    let path = data_file(folder.path(), "minecraft", "scoreboard.dat");
    let data = read_data(&path)?;
    let red = named(&list(&data, "Teams"), "red").clone();
    assert_eq!(red.get_string("TeamColor"), Some("red"));
    assert_eq!(
        red.get_string("DeathMessageVisibility"),
        Some("hideForOtherTeams")
    );
    assert!(!named(&list(&data, "Teams"), "plain").has("TeamColor"));
    {
        let scoreboard = server.scoreboard.lock().unwrap();
        let kills = scoreboard.get_objective("kills").ok_or("no objective")?;
        assert_eq!(kills.display_name, TextComponent::text("Kills"));
        assert!(kills.number_format.is_some());
        let score = scoreboard.get_score("alice", "kills").ok_or("no score")?;
        assert_eq!(score.value.0, 5);
        assert!(score.display_name.is_some());
        assert!(
            !scoreboard
                .get_score("alice", "lives")
                .ok_or("no score")?
                .locked
        );
        assert_eq!(
            scoreboard.get_display_objective(ScoreboardDisplaySlot::Sidebar),
            Some("kills")
        );
        assert_eq!(
            scoreboard.get_display_objective(ScoreboardDisplaySlot::TeamRed),
            Some("lives")
        );
        let team = scoreboard.get_team("red").ok_or("no team")?;
        assert_eq!(team.players, ["alice"]);
        assert!(!team.is_allow_friendly_fire());
    };
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn unknown_scoreboard_content_is_kept() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = data_file(folder.path(), "minecraft", "scoreboard.dat");
    // A world with a data file and no `level.dat` is a new world.
    let objective = |name: &str, criterion: &str| {
        NbtTag::Compound(compound(&[
            ("Name", text(name)),
            ("CriteriaName", text(criterion)),
            ("DisplayName", text(name)),
            ("display_auto_update", NbtTag::Byte(1)),
            ("modded", NbtTag::Int(1)),
        ]))
    };
    let score = |objective: &str| {
        NbtTag::Compound(compound(&[
            ("Name", text("alice")),
            ("Objective", text(objective)),
            ("Score", NbtTag::Int(3)),
            ("modded", NbtTag::Int(2)),
        ]))
    };
    write_data(
        &path,
        compound(&[
            (
                "Objectives",
                NbtTag::List(vec![
                    objective("kills", "dummy"),
                    objective("modded", "mymod.thing"),
                ]),
            ),
            (
                "PlayerScores",
                NbtTag::List(vec![score("kills"), score("modded"), score("gone")]),
            ),
            (
                "Teams",
                NbtTag::List(vec![NbtTag::Compound(compound(&[
                    ("Name", text("odd")),
                    ("CollisionRule", text("mymod:ghost")),
                ]))]),
            ),
            ("modded", NbtTag::Int(3)),
        ]),
    )?;
    let server = test_support::server(&folder).await?;
    {
        let scoreboard = server.scoreboard.lock().unwrap();
        assert_eq!(
            scoreboard
                .get_score("alice", "kills")
                .ok_or("no score")?
                .value
                .0,
            3
        );
        assert!(scoreboard.get_objective("modded").is_none());
        assert!(scoreboard.get_team("odd").is_none());
    };
    run(&server, "scoreboard players set alice kills 4");
    server.shutdown().await;

    let data = read_data(&path)?;
    assert_eq!(data.get_int("modded"), Some(3));
    let objectives = list(&data, "Objectives");
    assert_eq!(named(&objectives, "kills").get_int("modded"), Some(1));
    assert_eq!(
        named(&objectives, "modded").get_string("CriteriaName"),
        Some("mymod.thing")
    );
    let scores = list(&data, "PlayerScores");
    let of = |objective| {
        scores
            .iter()
            .find(|score| score.get_string("Objective") == Some(objective))
            .ok_or("no score")
    };
    assert_eq!(of("kills")?.get_int("Score"), Some(4));
    assert_eq!(of("kills")?.get_int("modded"), Some(2));
    assert_eq!(of("modded")?.get_int("Score"), Some(3));
    assert_eq!(of("gone")?.get_int("Score"), Some(3));
    assert_eq!(
        named(&list(&data, "Teams"), "odd").get_string("CollisionRule"),
        Some("mymod:ghost")
    );
    Ok(())
}

#[tokio::test]
async fn custom_boss_bars_are_saved() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    for command in [
        "bossbar add mymod:boss \"Boss\"",
        "bossbar set mymod:boss color red",
        "bossbar set mymod:boss style notched_6",
        "bossbar set mymod:boss max 10",
        "bossbar set mymod:boss value 5",
        "bossbar set mymod:boss visible false",
    ] {
        run(&server, command);
    }
    let player = uuid::Uuid::from_u128(0x0123_4567_89ab_cdef_0123_4567_89ab_cdef);
    {
        let mut bossbars = server.bossbars.lock().unwrap();
        let mut boss = bossbars.get_bossbar("mymod:boss").ok_or("no bar")?;
        boss.players.push(player);
        bossbars.replace_bossbar("mymod:boss".to_string(), boss);
    };
    let server = restart(&folder, server).await?;

    let path = data_file(folder.path(), "minecraft", "custom_boss_events.dat");
    let mut data = read_data(&path)?;
    let boss = data.get_compound("mymod:boss").ok_or("no bar")?;
    assert_eq!(boss.get_string("Color"), Some("red"));
    assert_eq!(boss.get_string("Overlay"), Some("notched_6"));
    {
        let bossbars = server.bossbars.lock().unwrap();
        // A hidden bar is not sent to a joining player.
        assert!(bossbars.get_player_bars(&player).is_none());
        let boss = bossbars.get_bossbar("mymod:boss").ok_or("no bar")?;
        assert_eq!((boss.value, boss.max, boss.visible), (5, 10, false));
        assert_eq!(boss.players, [player]);
    };
    server.shutdown().await;

    data.put_compound(
        "mymod:odd",
        compound(&[("Name", text("Odd")), ("Color", text("mymod:black"))]),
    );
    write_data(&path, data)?;
    let server = test_support::server(&folder).await?;
    assert!(
        server
            .bossbars
            .lock()
            .unwrap()
            .get_bossbar("mymod:odd")
            .is_none()
    );
    run(&server, "bossbar set mymod:boss value 6");
    server.shutdown().await;
    let data = read_data(&path)?;
    let odd = data.get_compound("mymod:odd").ok_or("the bar is lost")?;
    assert_eq!(odd.get_string("Color"), Some("mymod:black"));
    assert_eq!(
        data.get_compound("mymod:boss")
            .and_then(|boss| boss.get_int("Value")),
        Some(6)
    );
    Ok(())
}

/// Vanilla keeps the game time in `level.dat` as `Time`.
#[tokio::test]
async fn the_game_time_is_saved() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    server
        .get_world_from_dimension(&Dimension::OVERWORLD)
        .level_time
        .lock()
        .unwrap()
        .world_age = 1234;
    let server = restart(&folder, server).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    assert_eq!(world.get_world_age(), 1234);
    server.shutdown().await;
    Ok(())
}

/// The timers and the game time are one snapshot: with an older game time, a timer fires late after
/// a crash.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_timer_fires_on_time_after_a_crash() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let set_time = |time| world.level_time.lock().unwrap().world_age = time;
    set_time(1000);
    server.save_all().await?;
    run(&server, "schedule function mymod:soon 100t");
    set_time(1040);
    server.run_autosave().await;
    set_time(1090);

    let (_image, after, vault) = super::ride_save_tests::after_a_crash(&folder).await?;
    let start = vault.get_world_age();
    let ticks = tokio::task::spawn_blocking({
        let after = after.clone();
        move || {
            let _runtime = after.runtime.enter();
            (0..200)
                .take_while(|_| {
                    let waits = !after.scheduled_functions.get_event_ids().is_empty();
                    if waits {
                        after.tick();
                    }
                    waits
                })
                .count()
        }
    })
    .await?;
    let fired = vault.get_world_age();
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!((start, ticks, fired), (1040, 60, 1100));
    Ok(())
}

/// A panic in the write of a file is an error of this file. It keeps its old content, the other
/// files and the later saves are written, and `/save-all` reports it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_panic_in_the_write_of_a_file_stops_no_other_file() -> TestResult {
    use crate::server::saved_data::BREAKS;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let scoreboard = data_file(folder.path(), "minecraft", "scoreboard.dat");
    let timers = data_file(folder.path(), "minecraft", "scheduled_events.dat");
    run(&server, "scoreboard objectives add first dummy");
    server.save_all().await?;
    let old = std::fs::read(&scoreboard)?;

    *BREAKS.lock().unwrap() = Some(scoreboard.clone());
    run(&server, "scoreboard objectives add second dummy");
    run(&server, "schedule function mymod:soon 100t");
    server.run_autosave().await;
    let kept = std::fs::read(&scoreboard)?;
    let events = list(&read_data(&timers)?, "events").len();
    let failed = server.save_all().await;
    *BREAKS
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = None;
    let later = server.save_all().await;
    let objectives = list(&read_data(&scoreboard)?, "Objectives").len();
    server.shutdown().await;
    assert_eq!(kept, old);
    assert_eq!(events, 1);
    let error = failed.err().ok_or("the save reported no error")?;
    assert!(error.contains("scoreboard.dat"), "{error}");
    later?;
    assert_eq!(objectives, 2);
    Ok(())
}

#[tokio::test]
async fn scheduled_functions_are_saved() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    world.level_time.lock().unwrap().world_age = 1000;
    drop(world);
    server.scheduled_functions.schedule(
        "mymod:later".to_string(),
        1300,
        "mymod:later".to_string(),
        false,
        true,
    );
    run(&server, "schedule function mymod:soon 100t");
    let server = restart(&folder, server).await?;

    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    assert_eq!(world.get_world_age(), 1000);
    let path = data_file(folder.path(), "minecraft", "scheduled_events.dat");
    let data = read_data(&path)?;
    let times: Vec<_> = list(&data, "events")
        .iter()
        .map(|event| {
            (
                event.get_string("id").map(str::to_string),
                event.get_long("trigger_time"),
            )
        })
        .collect();
    assert_eq!(
        times,
        [
            (Some("mymod:soon".to_string()), Some(1100)),
            (Some("mymod:later".to_string()), Some(1300)),
        ]
    );
    assert_eq!(
        server.scheduled_functions.get_event_ids(),
        ["mymod:later", "mymod:soon"]
    );

    world.level_time.lock().unwrap().world_age = 1200;
    drop(world);
    server.tick();
    assert_eq!(server.scheduled_functions.get_event_ids(), ["mymod:later"]);
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn unknown_timers_are_kept() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = data_file(folder.path(), "minecraft", "scheduled_events.dat");
    let event = |id: &str, kind: &str| {
        NbtTag::Compound(compound(&[
            ("trigger_time", NbtTag::Long(500)),
            ("id", text(id)),
            (
                "callback",
                NbtTag::Compound(compound(&[("type", text(kind)), ("id", text("mymod:f"))])),
            ),
            ("modded", NbtTag::Int(1)),
        ]))
    };
    write_data(
        &path,
        compound(&[(
            "events",
            NbtTag::List(vec![
                event("mymod:odd", "mymod:callback"),
                event("mymod:tag", "minecraft:function_tag"),
            ]),
        )]),
    )?;
    let server = test_support::server(&folder).await?;
    assert_eq!(server.scheduled_functions.get_event_ids(), ["mymod:tag"]);
    run(&server, "schedule function mymod:more 100t");
    server.shutdown().await;

    let events = list(&read_data(&path)?, "events");
    let kinds: Vec<_> = events
        .iter()
        .map(|event| (event.get_string("id"), event.get_int("modded")))
        .collect();
    assert_eq!(
        kinds,
        [
            (Some("mymod:more"), None),
            (Some("mymod:tag"), Some(1)),
            (Some("mymod:odd"), Some(1)),
        ]
    );
    Ok(())
}

#[tokio::test]
async fn stopwatches_are_saved() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = data_file(folder.path(), "minecraft", "stopwatches.dat");
    write_data(
        &path,
        compound(&[
            (
                "stopwatches",
                NbtTag::Compound(compound(&[
                    ("mymod:old", NbtTag::Long(3_600_000)),
                    ("mymod:odd", text("soon")),
                ])),
            ),
            ("modded", NbtTag::Int(1)),
        ]),
    )?;
    let server = test_support::server(&folder).await?;
    run(&server, "stopwatch create mymod:new");
    let server = restart(&folder, server).await?;
    {
        let stopwatches = server.stopwatches.lock().unwrap();
        assert_eq!(stopwatches.ids(), ["mymod:new", "mymod:old"]);
    };
    server.shutdown().await;

    let data = read_data(&path)?;
    assert_eq!(data.get_int("modded"), Some(1));
    let saved = data.get_compound("stopwatches").ok_or("no stopwatches")?;
    assert!(saved.get_long("mymod:old").ok_or("no old")? >= 3_600_000);
    assert!(saved.get_long("mymod:new").ok_or("no new")? < 3_600_000);
    assert_eq!(saved.get_string("mymod:odd"), Some("soon"));
    Ok(())
}

#[tokio::test]
async fn command_storage_is_saved() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    for command in [
        "data modify storage mymod:config speed set value 3",
        "data modify storage mymod:state on set value 1b",
        "data modify storage other:state on set value 1b",
        "data remove storage mymod:state on",
    ] {
        run(&server, command);
    }
    let server = restart(&folder, server).await?;
    {
        let storage = server.command_storage.lock().unwrap();
        assert_eq!(
            storage
                .get("mymod:config")
                .and_then(|value| value.get_int("speed")),
            Some(3)
        );
        assert!(!storage.contains_key("mymod:state"));
        assert!(storage.contains_key("other:state"));
    };
    server.shutdown().await;

    let path = data_file(folder.path(), "mymod", "command_storage.dat");
    let data = read_data(&path)?;
    let contents = data.get_compound("contents").ok_or("no contents")?;
    assert!(contents.has("config"));
    assert!(!contents.has("state"));
    Ok(())
}

/// The copy takes one lock at a time, so it cannot close a lock cycle with a command.
#[tokio::test]
async fn the_copy_of_a_save_holds_one_lock_at_a_time() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let held = server.scoreboard.lock().unwrap();
    let copy = {
        let server = server.clone();
        std::thread::spawn(move || drop(server.copy_saved_data()))
    };
    // Time for the copy to reach the lock that this test holds.
    std::thread::sleep(Duration::from_millis(500));
    let free = server.random_sequences.try_lock().is_ok();
    drop(held);
    copy.join().map_err(|_| "the copy panicked")?;
    assert!(free, "the copy held the random sequences while it waited");
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_saved_data_file_of_the_wrong_shape_is_copied() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = data_file(folder.path(), "minecraft", "scoreboard.dat");
    write_data(&path, compound(&[("Objectives", NbtTag::Int(1))]))?;
    let original = std::fs::read(&path)?;
    let server = test_support::server(&folder).await?;
    run(&server, "scoreboard objectives add new dummy");
    server.shutdown().await;

    assert_eq!(list(&read_data(&path)?, "Objectives").len(), 1);
    let copies: Vec<_> = std::fs::read_dir(path.parent().ok_or("no folder")?)?
        .filter_map(Result::ok)
        .filter(|entry| {
            let name = entry.file_name();
            name.to_string_lossy().starts_with("scoreboard_corrupted")
        })
        .collect();
    assert_eq!(copies.len(), 1);
    assert_eq!(std::fs::read(copies[0].path())?, original);
    Ok(())
}

/// An IO error is not corruption: the start stops and nothing is written over the file.
#[tokio::test]
async fn an_unreadable_saved_data_file_stops_the_start() -> TestResult {
    let folder = tempfile::tempdir()?;
    // A folder cannot be read as a file.
    std::fs::create_dir_all(data_file(folder.path(), "mymod", "command_storage.dat"))?;
    assert!(test_support::server(&folder).await.is_err());
    Ok(())
}

/// A plain file in `<world>/data` (an old layout, a backup, `.DS_Store`) is no namespace.
#[tokio::test]
async fn a_plain_file_in_the_data_folder_does_not_stop_the_start() -> TestResult {
    let folder = tempfile::tempdir()?;
    std::fs::create_dir_all(folder.path().join("data"))?;
    std::fs::write(folder.path().join("data").join("villages.dat"), b"old")?;
    let server = test_support::server(&folder).await?;
    server.shutdown().await;
    Ok(())
}

/// Vanilla allows the namespace `.`, whose file is `data/command_storage.dat`, and refuses `..`.
#[tokio::test]
async fn the_dot_namespaces_stay_inside_the_data_folder() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = folder.path().join("data").join("command_storage.dat");
    // As vanilla writes it.
    let value = NbtTag::Compound(compound(&[("a", NbtTag::Int(1))]));
    write_data(
        &path,
        compound(&[(
            "contents",
            NbtTag::Compound(compound(&[("vanilla", value)])),
        )]),
    )?;
    let server = test_support::server(&folder).await?;
    run(&server, "data modify storage .:x a set value 2");
    assert!(try_run(&server, "data modify storage ..:x a set value 3").is_err());
    let server = restart(&folder, server).await?;
    {
        let storage = server.command_storage.lock().unwrap();
        let value = |id: &str| storage.get(id).and_then(|value| value.get_int("a"));
        assert_eq!((value(".:vanilla"), value(".:x")), (Some(1), Some(2)));
    };
    server.shutdown().await;
    assert!(!folder.path().join("command_storage.dat").exists());
    Ok(())
}

/// A namespace can have the name of a file that the server or the upgrade reads.
#[tokio::test]
async fn a_namespace_with_the_name_of_a_file_stops_nothing() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    for namespace in ["command_storage.dat", "scoreboard.dat"] {
        run(
            &server,
            &format!("data modify storage {namespace}:x a set value 1"),
        );
    }
    server.save_all().await?;
    run(&server, "data modify storage .:x a set value 1");
    // `.` cannot have its file while a folder is there, and the save says so.
    assert!(server.save_all().await.is_err());
    let server = restart(&folder, server).await?;
    {
        let storage = server.command_storage.lock().unwrap();
        assert!(storage.contains_key("command_storage.dat:x"));
        assert!(storage.contains_key("scoreboard.dat:x"));
    };
    server.shutdown().await;
    Ok(())
}

/// Vanilla writes only what changes: a scoreboard of 1.20.1 can stay in a world of the current
/// version.
#[tokio::test]
async fn an_old_scoreboard_file_is_converted_and_kept() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = data_file(folder.path(), "minecraft", "scoreboard.dat");
    let json = |value: &str| text(&format!("{{\"text\":\"{value}\"}}"));
    let objective = compound(&[
        ("Name", text("kills")),
        ("CriteriaName", text("dummy")),
        ("DisplayName", json("Kills")),
        ("RenderType", text("integer")),
    ]);
    let team = compound(&[
        ("Name", text("red")),
        ("DisplayName", json("Red")),
        ("MemberNamePrefix", json("[R]")),
    ]);
    let score = compound(&[
        ("Name", text("alice")),
        ("Objective", text("kills")),
        ("Score", NbtTag::Int(3)),
        ("display", json("Alice")),
    ]);
    let entries = |entry: NbtCompound| NbtTag::List(vec![NbtTag::Compound(entry)]);
    write_data_of(
        &path,
        3465,
        compound(&[
            ("Objectives", entries(objective)),
            ("Teams", entries(team)),
            ("PlayerScores", entries(score)),
            (
                "DisplaySlots",
                NbtTag::Compound(compound(&[("slot_1", text("kills"))])),
            ),
        ]),
    )?;
    let original = std::fs::read(&path)?;
    let server = test_support::server(&folder).await?;
    {
        let scoreboard = server.scoreboard.lock().unwrap();
        let kills = scoreboard.get_objective("kills").ok_or("no objective")?;
        assert_eq!(kills.display_name, TextComponent::text("Kills"));
        assert_eq!(
            scoreboard.get_display_objective(ScoreboardDisplaySlot::Sidebar),
            Some("kills")
        );
        let team = scoreboard.get_team("red").ok_or("no team")?;
        assert_eq!(team.player_prefix, TextComponent::text("[R]"));
        let score = scoreboard.get_score("alice", "kills").ok_or("no score")?;
        assert_eq!(score.display_name, Some(TextComponent::text("Alice")));
    };
    run(&server, "scoreboard players set alice kills 4");
    server.shutdown().await;

    let kept = path.with_file_name("scoreboard.dat_original");
    assert_eq!(std::fs::read(kept)?, original);
    let data = read_data(&path)?;
    let objective = named(&list(&data, "Objectives"), "kills").clone();
    assert_ne!(
        objective.get_string("DisplayName"),
        Some(r#"{"text":"Kills"}"#)
    );
    Ok(())
}

/// The bytes that do not read have a copy before a save replaces them, also when only the `_old`
/// file is there.
#[tokio::test]
async fn an_unreadable_old_copy_is_kept() -> TestResult {
    let wrong_type = compound(&[("Objectives", NbtTag::Int(1))]);
    let mut no_data = NbtCompound::new();
    no_data.put_int("DataVersion", MAXIMUM_SUPPORTED_WORLD_DATA_VERSION);
    for data in [Some(wrong_type), None] {
        let folder = tempfile::tempdir()?;
        let old = data_file(folder.path(), "minecraft", "scoreboard.dat_old");
        if let Some(data) = data {
            write_data(&old, data)?;
        } else {
            std::fs::create_dir_all(old.parent().ok_or("no folder")?)?;
            let bytes =
                pumpkin_nbt::nbt_compress::write_gzip_compound_tag_to_bytes(no_data.clone())?;
            std::fs::write(&old, bytes)?;
        }
        let original = std::fs::read(&old)?;
        let server = test_support::server(&folder).await?;
        run(&server, "scoreboard objectives add one dummy");
        server.save_all().await?;
        run(&server, "scoreboard objectives add two dummy");
        server.save_all().await?;
        server.shutdown().await;
        let kept = std::fs::read_dir(old.parent().ok_or("no folder")?)?
            .filter_map(Result::ok)
            .any(|entry| std::fs::read(entry.path()).is_ok_and(|bytes| bytes == original));
        assert!(kept, "no file holds the original bytes");
    }
    Ok(())
}

/// Vanilla `LevelDatToSavedDataFileFix` moves both out of the `level.dat` of 1.21.11 (4671).
#[tokio::test]
async fn the_timers_and_bars_of_an_old_level_dat_are_loaded() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    // A new world has no `level.dat` before its first save.
    server.save_all().await?;
    server.shutdown().await;
    drop(server);
    let level = folder.path().join("level.dat");
    let bytes = std::fs::read(&level)?;
    let mut root = pumpkin_nbt::nbt_compress::read_gzip_compound_tag(std::io::Cursor::new(bytes))?;
    let mut data = root.get_compound("Data").cloned().ok_or("no Data")?;
    data.put_int("DataVersion", 4671);
    data.put_compound(
        "CustomBossEvents",
        compound(&[(
            "mymod:boss",
            NbtTag::Compound(compound(&[("Name", text("Boss"))])),
        )]),
    );
    let callback = compound(&[
        ("Type", text("minecraft:function")),
        ("Name", text("mymod:f")),
    ]);
    let event = compound(&[
        ("Name", text("mymod:f")),
        ("TriggerTime", NbtTag::Long(5000)),
        ("Callback", NbtTag::Compound(callback)),
    ]);
    data.put(
        "ScheduledEvents",
        NbtTag::List(vec![NbtTag::Compound(event)]),
    );
    root.put_compound("Data", data);
    let bytes = pumpkin_nbt::nbt_compress::write_gzip_compound_tag_to_bytes(root)?;
    std::fs::write(&level, bytes)?;
    let server = test_support::server(&folder).await?;
    assert!(server.bossbars.lock().unwrap().has_bossbar("mymod:boss"));
    assert_eq!(server.scheduled_functions.get_event_ids(), ["mymod:f"]);

    // A file that is there is not replaced by `level.dat` again.
    run(&server, "bossbar remove mymod:boss");
    let server = restart(&folder, server).await?;
    assert!(!server.bossbars.lock().unwrap().has_bossbar("mymod:boss"));
    server.shutdown().await;
    Ok(())
}

/// The server does not start beside the folders of the layout before 26.1: the players would join
/// with nothing. The upgrade moves them, also when `level.dat` has the current version.
#[tokio::test]
async fn a_world_with_folders_of_the_old_layout_waits_for_the_upgrade() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    server.save_all().await?;
    server.shutdown().await;
    drop(server);
    let old = [
        folder.path().join("playerdata/a.dat"),
        folder.path().join("DIM1/poi/r.0.0.mca"),
    ];
    for file in &old {
        std::fs::create_dir_all(file.parent().ok_or("no folder")?)?;
        std::fs::write(file, b"old")?;
    }

    let error = test_support::server(&folder)
        .await
        .err()
        .ok_or("the server started")?;
    for name in ["playerdata", "DIM1", "--force-upgrade"] {
        assert!(error.to_string().contains(name), "{error}");
    }
    for file in &old {
        assert_eq!(std::fs::read(file)?, b"old");
    }

    let config = pumpkin_config::chunk::AnvilChunkConfig::default();
    pumpkin_world::chunk::io::converter::force_upgrade_world(folder.path(), &config)?;
    let server = test_support::server(&folder).await?;
    let moved = [
        "players/data/a.dat",
        "dimensions/minecraft/the_end/poi/r.0.0.mca",
    ];
    for file in moved {
        assert_eq!(std::fs::read(folder.path().join(file))?, b"old", "{file}");
    }
    server.shutdown().await;
    Ok(())
}

/// A data pack with the functions `t:<name>`.
fn write_pack(folder: &Path, functions: &[(&str, &str)]) -> TestResult {
    let pack = folder.join("datapacks/test");
    std::fs::create_dir_all(pack.join("data/t/function"))?;
    std::fs::write(
        pack.join("pack.mcmeta"),
        r#"{"pack":{"description":"","min_format":1,"max_format":1000}}"#,
    )?;
    for (name, body) in functions {
        std::fs::write(
            pack.join(format!("data/t/function/{name}.mcfunction")),
            body,
        )?;
    }
    Ok(())
}

/// Vanilla `TimerQueue.tick` takes one timer at a time: a function can clear one of its tick.
#[tokio::test]
async fn a_function_clears_a_timer_of_the_same_tick() -> TestResult {
    let folder = tempfile::tempdir()?;
    write_pack(
        folder.path(),
        &[
            (
                "a",
                "data modify storage t:o a set value 1\nschedule clear t:b",
            ),
            ("b", "data modify storage t:o b set value 1"),
        ],
    )?;
    let server = test_support::server(&folder).await?;
    run(&server, "schedule function t:a 1t");
    run(&server, "schedule function t:b 1t");
    server.tick();
    let ran = server
        .command_storage
        .lock()
        .unwrap()
        .get("t:o")
        .cloned()
        .unwrap_or_default();
    server.shutdown().await;
    assert!(ran.has("a"), "the pack is not loaded: {ran:?}");
    assert!(!ran.has("b"), "the cleared timer ran");
    Ok(())
}

/// A function that schedules itself runs once in each tick.
#[tokio::test]
async fn a_function_that_schedules_itself_runs_once_a_tick() -> TestResult {
    let folder = tempfile::tempdir()?;
    write_pack(
        folder.path(),
        &[(
            "again",
            "data modify storage t:o runs append value 1\nschedule function t:again 1t",
        )],
    )?;
    let server = test_support::server(&folder).await?;
    run(&server, "schedule function t:again 1t");
    for ticks in 1..=3 {
        server.tick();
        let runs = server
            .command_storage
            .lock()
            .unwrap()
            .get("t:o")
            .and_then(|value| value.get_list("runs").map(<[NbtTag]>::len));
        assert_eq!(runs, Some(ticks));
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn a_timer_with_a_negative_time_fires() -> TestResult {
    let folder = tempfile::tempdir()?;
    let callback = compound(&[("type", text("minecraft:function")), ("id", text("t:f"))]);
    let event = compound(&[
        ("trigger_time", NbtTag::Long(-5)),
        ("id", text("t:f")),
        ("callback", NbtTag::Compound(callback)),
    ]);
    write_data(
        &data_file(folder.path(), "minecraft", "scheduled_events.dat"),
        compound(&[("events", NbtTag::List(vec![NbtTag::Compound(event)]))]),
    )?;
    let server = test_support::server(&folder).await?;
    server.tick();
    let left = server.scheduled_functions.get_event_ids();
    server.shutdown().await;
    assert!(left.is_empty(), "{left:?}");
    Ok(())
}

/// Vanilla loads each member of a team with `addPlayerToTeam`, which gives a player one team.
#[tokio::test]
async fn a_player_is_in_one_team_after_a_load() -> TestResult {
    let folder = tempfile::tempdir()?;
    let team = |name: &str| {
        NbtTag::Compound(compound(&[
            ("Name", text(name)),
            ("Players", NbtTag::List(vec![text("alice")])),
        ]))
    };
    write_data(
        &data_file(folder.path(), "minecraft", "scoreboard.dat"),
        compound(&[("Teams", NbtTag::List(vec![team("red"), team("blue")]))]),
    )?;
    let server = test_support::server(&folder).await?;
    let teams: Vec<_> = server
        .scoreboard
        .lock()
        .unwrap()
        .get_teams()
        .values()
        .filter(|team| team.players.iter().any(|player| player == "alice"))
        .map(|team| team.name.clone())
        .collect();
    server.shutdown().await;
    assert_eq!(teams, ["blue"]);
    Ok(())
}

/// An entry that the game removed is gone. A new one with its name has the defaults, also when no
/// save lies between.
#[tokio::test]
async fn a_removed_entry_leaves_nothing_to_a_new_one() -> TestResult {
    for save_between in [true, false] {
        let folder = tempfile::tempdir()?;
        let path = data_file(folder.path(), "minecraft", "scoreboard.dat");
        let bars = data_file(folder.path(), "minecraft", "custom_boss_events.dat");
        let entry = |name: &str| {
            NbtTag::Compound(compound(&[
                ("Name", text(name)),
                ("DisplayName", text(name)),
                ("modded", NbtTag::Int(7)),
            ]))
        };
        write_data(
            &path,
            compound(&[
                ("Objectives", NbtTag::List(vec![entry("kills")])),
                ("Teams", NbtTag::List(vec![entry("red")])),
            ]),
        )?;
        write_data(&bars, compound(&[("mymod:boss", entry("boss"))]))?;
        let server = test_support::server(&folder).await?;
        for command in [
            "scoreboard objectives remove kills",
            "team remove red",
            "bossbar remove mymod:boss",
        ] {
            run(&server, command);
        }
        if save_between {
            server.save_all().await?;
        }
        for command in [
            "scoreboard objectives add kills dummy",
            "team add red",
            "bossbar add mymod:boss \"Boss\"",
        ] {
            run(&server, command);
        }
        server.shutdown().await;

        let data = read_data(&path)?;
        for key in ["Objectives", "Teams"] {
            let entries = list(&data, key);
            assert!(!entries[0].has("modded"), "{key}: {entries:?}");
        }
        let data = read_data(&bars)?;
        let boss = data.get_compound("mymod:boss").ok_or("no bar")?;
        assert!(!boss.has("modded"), "{boss:?}");
    }
    Ok(())
}

/// A new objective starts without scores and in no slot: it gets no name that the file holds for
/// an absent one, until an operator removes that.
#[tokio::test]
async fn a_new_entry_takes_no_inactive_name() -> TestResult {
    let folder = tempfile::tempdir()?;
    let scoreboard = data_file(folder.path(), "minecraft", "scoreboard.dat");
    let entry = |entries: &[(&str, NbtTag)]| NbtTag::Compound(compound(entries));
    let score = entry(&[
        ("Name", text("alice")),
        ("Objective", text("gone")),
        ("Score", NbtTag::Int(3)),
    ]);
    let team = entry(&[
        ("Name", text("odd")),
        ("CollisionRule", text("mymod:ghost")),
    ]);
    write_data(
        &scoreboard,
        compound(&[
            ("PlayerScores", NbtTag::List(vec![score])),
            ("Teams", NbtTag::List(vec![team])),
            (
                "DisplaySlots",
                NbtTag::Compound(compound(&[("sidebar", text("gone"))])),
            ),
        ]),
    )?;
    let odd = entry(&[("Name", text("Odd")), ("Color", text("mymod:black"))]);
    write_data(
        &data_file(folder.path(), "minecraft", "custom_boss_events.dat"),
        compound(&[("mymod:odd", odd)]),
    )?;
    let callback = entry(&[("type", text("mymod:callback")), ("id", text("mymod:f"))]);
    let event = entry(&[
        ("trigger_time", NbtTag::Long(500)),
        ("id", text("mymod:odd")),
        ("callback", callback),
    ]);
    write_data(
        &data_file(folder.path(), "minecraft", "scheduled_events.dat"),
        compound(&[("events", NbtTag::List(vec![event]))]),
    )?;
    write_data(
        &data_file(folder.path(), "minecraft", "stopwatches.dat"),
        compound(&[(
            "stopwatches",
            NbtTag::Compound(compound(&[("mymod:odd", text("soon"))])),
        )]),
    )?;
    let server = test_support::server(&folder).await?;
    let slot = |server: &Arc<Server>| {
        server
            .scoreboard
            .lock()
            .unwrap()
            .get_display_objective(ScoreboardDisplaySlot::Sidebar)
            .map(str::to_string)
    };
    assert_eq!(slot(&server), None, "an inactive slot is hidden");
    let cases = [
        (
            "scoreboard objectives add gone dummy",
            "scoreboard objectives remove gone",
        ),
        ("team add odd", "team remove odd"),
        ("bossbar add mymod:odd \"Odd\"", "bossbar remove mymod:odd"),
        ("schedule function mymod:odd 9t", "schedule clear mymod:odd"),
        ("stopwatch create mymod:odd", "stopwatch remove mymod:odd"),
    ];
    for (add, remove) in cases {
        let refused = try_run(&server, add).expect_err(add);
        assert!(refused.contains(&format!("/{remove}")), "{add}: {refused}");
    }
    for (add, remove) in cases {
        run(&server, remove);
        run(&server, add);
    }
    assert_eq!(slot(&server), None);
    let server = restart(&folder, server).await?;
    assert_eq!(slot(&server), None);
    assert_eq!(
        server
            .scoreboard
            .lock()
            .unwrap()
            .get_score_value("alice", "gone"),
        None
    );
    server.shutdown().await;
    let data = read_data(&scoreboard)?;
    assert!(!list(&data, "Teams")[0].has("CollisionRule"));
    Ok(())
}

/// The deepest value that a command accepts reads again after a restart. A value that is deeper,
/// however it got there, costs the other storages of its namespace nothing.
#[tokio::test]
async fn the_deepest_storage_survives() -> TestResult {
    let nested = |levels: usize| {
        let mut value = compound(&[("end", NbtTag::Int(1))]);
        for _ in 0..levels {
            value = compound(&[("a", NbtTag::Compound(value))]);
        }
        value
    };
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let accessor = |id: &str| StorageDataAccessor::new(id.to_string(), server.clone());
    let read = compound(&[]);
    assert!(accessor("deep:x").set_data(&nested(508), &read).is_err());
    assert!(accessor("deep:x").set_data(&nested(507), &read).is_ok());
    {
        let mut storage = server.command_storage.lock().unwrap();
        storage.insert("deep:other".to_string(), nested(1));
        // No command gets this in.
        storage.insert("deep:hidden".to_string(), nested(509));
    };
    server.save_all().await?;
    let server = restart(&folder, server).await?;
    {
        let storage = server.command_storage.lock().unwrap();
        assert!(storage.contains_key("deep:x"));
        assert!(storage.contains_key("deep:other"));
        assert!(!storage.contains_key("deep:hidden"));
    };
    server.shutdown().await;
    Ok(())
}

/// Vanilla `ObjectiveCriteria.byName` reads both parts with `Identifier.bySeparator`.
#[test]
fn a_criterion_is_read_as_vanilla_reads_it() {
    let canonical = |name| ObjectiveCriterion::parse(name).map(|criterion| criterion.to_string());
    for name in [
        "minecraft.mined:minecraft.stone",
        "minecraft.mined:stone",
        "mined:minecraft.stone",
        "mined:stone",
    ] {
        assert_eq!(
            canonical(name).as_deref(),
            Some("minecraft.mined:minecraft.stone"),
            "{name}"
        );
    }
    for name in ["custom:jump", "minecraft.custom:jump"] {
        assert_eq!(
            canonical(name).as_deref(),
            Some("minecraft.custom:minecraft.jump"),
            "{name}"
        );
    }
    assert_eq!(canonical("teamkill.red").as_deref(), Some("teamkill.red"));
    for name in [
        "minecraft.custom:minecraft.nothing",
        "mymod.mined:stone",
        "mined:mymod.absent",
        "teamkill.RED",
        "custom",
    ] {
        assert_eq!(canonical(name), None, "{name}");
    }
}

/// Vanilla reads the ids of a file as identifiers: `boss` is `minecraft:boss`.
#[tokio::test]
async fn an_id_without_a_namespace_is_a_minecraft_id() -> TestResult {
    let folder = tempfile::tempdir()?;
    let boss = NbtTag::Compound(compound(&[("Name", text("Boss"))]));
    write_data(
        &data_file(folder.path(), "minecraft", "custom_boss_events.dat"),
        compound(&[("boss", boss)]),
    )?;
    write_data(
        &data_file(folder.path(), "minecraft", "stopwatches.dat"),
        compound(&[(
            "stopwatches",
            NbtTag::Compound(compound(&[("watch", NbtTag::Long(5))])),
        )]),
    )?;
    let server = test_support::server(&folder).await?;
    assert_eq!(try_run(&server, "bossbar get minecraft:boss max"), Ok(100));
    run(&server, "stopwatch query minecraft:watch");
    server.shutdown().await;
    Ok(())
}

/// A Bedrock client gets the saved boss bars when it has loaded the world.
#[tokio::test]
async fn a_bedrock_client_gets_the_saved_boss_bars_when_it_joins() -> TestResult {
    let folder = tempfile::tempdir()?;
    let boss = compound(&[
        ("Name", text("Boss")),
        ("Visible", NbtTag::Byte(1)),
        (
            "Players",
            NbtTag::List(vec![NbtTag::IntArray(vec![0, 0, 0, 1])]),
        ),
    ]);
    write_data(
        &data_file(folder.path(), "minecraft", "custom_boss_events.dat"),
        compound(&[("mymod:boss", NbtTag::Compound(boss))]),
    )?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let client = test_client(&server).await?;
    let profile = GameProfile {
        id: uuid::Uuid::from_u128(1),
        name: "Steve".to_string(),
        properties: arc_swap::ArcSwap::default(),
        profile_actions: None,
    };
    let player = Arc::new(Player::new(
        Arc::new(ClientPlatform::Bedrock(client.clone())),
        profile,
        PlayerConfig::default(),
        &world,
        GameMode::Survival,
    ));
    assert!(server.admit_player(&world, &player));
    test_packets(&client).await;
    client.handle_set_local_player_as_initialized(
        &player,
        &SSetLocalPlayerAsInitialized {
            player_id: VarULong(0),
        },
    );
    let packets = test_packets(&client).await;
    let bars = packets
        .iter()
        .filter(|packet| {
            VarUInt::read(&mut packet.as_ref()).is_ok_and(|id| id.0 == CBossEvent::PACKET_ID as u32)
        })
        .count();
    // The bar and the registration of the player for it.
    assert_eq!(bars, 2);
    server.shutdown().await;
    Ok(())
}

/// An objective of a block of an absent mod is inactive, and works again when the mod registers
/// the block. The registry freezes once a process: nextest gives each test its own.
#[tokio::test]
async fn an_objective_of_a_mod_block_works_when_the_block_returns() -> TestResult {
    let folder = tempfile::tempdir()?;
    let objective = compound(&[
        ("Name", text("ore")),
        ("CriteriaName", text("minecraft.mined:mymod.ore")),
        ("DisplayName", text("Ore")),
    ]);
    let score = compound(&[
        ("Name", text("alice")),
        ("Objective", text("ore")),
        ("Score", NbtTag::Int(3)),
    ]);
    write_data(
        &data_file(folder.path(), "minecraft", "scoreboard.dat"),
        compound(&[
            (
                "Objectives",
                NbtTag::List(vec![NbtTag::Compound(objective)]),
            ),
            ("PlayerScores", NbtTag::List(vec![NbtTag::Compound(score)])),
            (
                "DisplaySlots",
                NbtTag::Compound(compound(&[("sidebar", text("ore"))])),
            ),
        ]),
    )?;
    // Without a server: its start freezes the registry.
    let (saved_data, _) = crate::server::saved_data::load(folder.path())?;
    let mut scoreboard = Scoreboard::default();
    saved_data.load_scoreboard(&mut scoreboard);
    assert!(scoreboard.get_objective("ore").is_none());
    assert!(scoreboard.holds_inactive_objective("ore"));

    pumpkin_data::dynamic::register_block(BlockDefinition {
        name: "mymod:ore".to_string(),
        display: pumpkin_data::Block::STONE.default_state.id,
        properties: Vec::new(),
        tags: Vec::new(),
    })
    .unwrap();
    pumpkin_data::dynamic::freeze().unwrap();
    let server = test_support::server(&folder).await?;
    {
        let scoreboard = server.scoreboard.lock().unwrap();
        assert!(scoreboard.get_objective("ore").is_some());
        assert_eq!(scoreboard.get_score_value("alice", "ore"), Some(3));
        assert_eq!(
            scoreboard.get_display_objective(ScoreboardDisplaySlot::Sidebar),
            Some("ore")
        );
    };
    server.shutdown().await;
    Ok(())
}

/// The classes of vanilla 1.20.1 wrote this file: data version 3465, JSON texts, `slot_<n>`.
#[tokio::test]
async fn a_scoreboard_that_vanilla_1_20_1_wrote_is_converted() -> TestResult {
    let folder = tempfile::tempdir()?;
    let path = data_file(folder.path(), "minecraft", "scoreboard.dat");
    std::fs::create_dir_all(path.parent().ok_or("no folder")?)?;
    let original: &[u8] = include_bytes!("fixtures/scoreboard_1_20_1.dat");
    std::fs::write(&path, original)?;
    let server = test_support::server(&folder).await?;
    {
        let scoreboard = server.scoreboard.lock().unwrap();
        let kills = scoreboard.get_objective("kills").ok_or("no kills")?;
        assert_eq!(kills.display_name.clone().get_text(), "Kills");
        let style = &kills.display_name.0.style;
        assert_eq!(style.bold, Some(true));
        assert!(style.click_event.is_some() && style.hover_event.is_some());
        assert!(scoreboard.get_objective("jumps").is_some());
        assert_eq!(scoreboard.get_score_value("alice", "kills"), Some(7));
        for (slot, objective) in [
            (ScoreboardDisplaySlot::Sidebar, "kills"),
            (ScoreboardDisplaySlot::BelowName, "lives"),
        ] {
            assert_eq!(scoreboard.get_display_objective(slot), Some(objective));
        }
        let team = scoreboard.get_team("red").ok_or("no team")?;
        assert_eq!(team.player_prefix, TextComponent::text("[R]"));
        assert_eq!(team.players, ["alice"]);
    };
    run(&server, "scoreboard players set alice kills 8");
    server.shutdown().await;
    let kept = path.with_file_name("scoreboard.dat_original");
    assert_eq!(std::fs::read(kept)?, original);
    assert_eq!(list(&read_data(&path)?, "Objectives").len(), 3);
    Ok(())
}

/// A failed write is not marked as written: the next save writes the same content.
#[cfg(unix)]
#[tokio::test]
async fn a_failed_write_is_tried_again() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    server.save_all().await?;
    let data = data_file(folder.path(), "minecraft", "scoreboard.dat");
    let parent = data.parent().ok_or("no folder")?;
    let set = |mode| std::fs::set_permissions(parent, std::fs::Permissions::from_mode(mode));
    run(&server, "scoreboard objectives add kills dummy");
    set(0o555)?;
    let failed = server.save_all().await;
    set(0o755)?;
    assert!(failed.is_err(), "the write did not fail");
    server.save_all().await?;
    assert!(data.exists());
    server.shutdown().await;
    Ok(())
}

/// Prints the time that the tick needs to copy the saved data for a save. Run it alone:
/// `nextest run -p pumpkin-core --lib --run-ignored only -E 'test(saved_data_autosave_cost)' --no-capture`
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, not a check"]
#[expect(clippy::print_stdout, reason = "the measurement is the output")]
async fn saved_data_autosave_cost() -> TestResult {
    const SEQUENCES: usize = 200;
    const SCORES: usize = 2000;
    const STORAGE: usize = 200;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let measure = |load: &str| {
        let mut times = [Duration::ZERO; 15];
        for time in &mut times {
            let start = std::time::Instant::now();
            drop(server.copy_saved_data());
            *time = start.elapsed();
        }
        times.sort_unstable();
        println!("{load}: median {:?}, max {:?}", times[7], times[14]);
    };
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let seed = world.level.seed.0 as i64;
    for index in 0..SEQUENCES {
        let id = Identifier::parse(&format!("minecraft:sequence_{index}"))?;
        server
            .random_sequences
            .lock()
            .unwrap()
            .get_or_create(&id, seed);
    }
    measure("sequences");
    run(&server, "scoreboard objectives add kills dummy");
    for index in 0..SCORES {
        run(
            &server,
            &format!("scoreboard players set holder{index} kills 1"),
        );
    }
    for index in 0..STORAGE {
        let command = format!("data modify storage mymod:s{index} value set value [1, 2, 3, 4]");
        run(&server, &command);
    }
    measure("sequences, scores and storage");
    server.shutdown().await;
    Ok(())
}

/// A client does not decode a hover event of an absent item. The files keep it.
#[tokio::test]
async fn a_saved_name_of_an_absent_item_stays_off_the_client() -> TestResult {
    let folder = tempfile::tempdir()?;
    let bad = pumpkin_nbt::snbt::parse_snbt(
        r#"{text:"x",hover_event:{action:"show_item",id:"gone:item",count:1}}"#,
    )
    .ok_or("snbt")?;
    let entry = |entries: &[(&str, NbtTag)]| NbtTag::Compound(compound(entries));
    let format = entry(&[("type", text("minecraft:fixed")), ("value", bad.clone())]);
    let mut scoreboard = NbtCompound::new();
    scoreboard.put_list(
        "Objectives",
        vec![entry(&[
            ("Name", text("kills")),
            ("DisplayName", bad.clone()),
        ])],
    );
    scoreboard.put_list(
        "PlayerScores",
        vec![entry(&[
            ("Name", text("alice")),
            ("Objective", text("kills")),
            ("display", bad.clone()),
            ("format", format.clone()),
        ])],
    );
    scoreboard.put_list(
        "Teams",
        vec![entry(&[
            ("Name", text("red")),
            ("DisplayName", bad.clone()),
            ("MemberNamePrefix", bad.clone()),
        ])],
    );
    let scores_path = data_file(folder.path(), "minecraft", "scoreboard.dat");
    write_data(&scores_path, scoreboard)?;
    let bars_path = data_file(folder.path(), "minecraft", "custom_boss_events.dat");
    let mut bars = NbtCompound::new();
    bars.put("mymod:boss", entry(&[("Name", bad.clone())]));
    write_data(&bars_path, bars)?;

    let server = test_support::server(&folder).await?;
    let sent = |name: &TextComponent| {
        name.to_nbt_tag_for_version(&pumpkin_util::version::JavaMinecraftVersion::V_26_4)
    };
    {
        let scoreboard = server.scoreboard.lock().unwrap();
        let objective = scoreboard.get_objective("kills").ok_or("no objective")?;
        assert_eq!(sent(&objective.display_name), text("x"));
        let score = scoreboard.get_score("alice", "kills").ok_or("no score")?;
        assert_eq!(score.display_name.as_ref().map(sent), Some(text("x")));
        let Some(NumberFormat::Fixed(value)) = &score.number_format else {
            return Err("no format".into());
        };
        assert_eq!(sent(value), text("x"));
        let team = scoreboard.get_team("red").ok_or("no team")?;
        assert_eq!(sent(&team.display_name), text("x"));
        assert_eq!(sent(&team.player_prefix), text("x"));
        let bossbars = server.bossbars.lock().unwrap();
        let boss = bossbars.get_bossbar("mymod:boss").ok_or("no bar")?;
        assert_eq!(sent(&boss.bossbar_data.title), text("x"));
    };
    // Each file is written again.
    run(&server, "scoreboard players set alice kills 2");
    run(&server, "team modify red color red");
    run(&server, "bossbar set mymod:boss value 1");
    server.shutdown().await;

    let data = read_data(&scores_path)?;
    let objectives = list(&data, "Objectives");
    assert_eq!(named(&objectives, "kills").get("DisplayName"), Some(&bad));
    let scores = list(&data, "PlayerScores");
    assert_eq!(named(&scores, "alice").get("display"), Some(&bad));
    assert_eq!(named(&scores, "alice").get("format"), Some(&format));
    let teams = list(&data, "Teams");
    assert_eq!(named(&teams, "red").get("DisplayName"), Some(&bad));
    assert_eq!(named(&teams, "red").get("MemberNamePrefix"), Some(&bad));
    let bars = read_data(&bars_path)?;
    let boss = bars.get_compound("mymod:boss").ok_or("no bar")?;
    assert_eq!(boss.get("Name"), Some(&bad));
    Ok(())
}
