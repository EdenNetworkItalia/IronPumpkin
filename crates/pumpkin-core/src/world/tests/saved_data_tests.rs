//! The saved data that `data/minecraft` holds.

use crate::entity::ai::test_support;
use crate::server::Server;
use crate::world::World;
use pumpkin_data::dimension::Dimension;
use pumpkin_util::identifier::Identifier;
use pumpkin_world::world_info::data_files::{minecraft_data_dir, read_random_sequences};
use std::sync::Arc;
use std::time::Duration;

type TestResult = Result<(), Box<dyn std::error::Error>>;

/// Runs the tick that starts an autosave. `false`: it did not return in ten seconds.
async fn autosave_tick(world: &Arc<World>) -> (bool, tokio::task::JoinHandle<()>) {
    let world = world.clone();
    let mut tick = tokio::task::spawn_blocking(move || {
        world.level_time.lock().unwrap().world_age = world.level.autosave_ticks as i64 - 1;
        world.tick_environment();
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

#[expect(clippy::print_stdout, reason = "the measurement is the output")]
async fn measure_autosave_tick(world: &Arc<World>, load: &str) {
    let mut times = [const { Vec::new() }; 2];
    for _ in 0..15 {
        let mut tick = |index: usize, world_age| {
            world.level_time.lock().unwrap().world_age = world_age;
            let start = std::time::Instant::now();
            world.tick_environment();
            times[index].push(start.elapsed());
        };
        tick(0, 0);
        tick(1, world.level.autosave_ticks as i64 - 1);
        world.level.wait_for_tasks().await;
    }
    println!("{load}:");
    for (name, times) in ["tick without a save", "tick with the autosave"]
        .iter()
        .zip(&mut times)
    {
        times.sort_unstable();
        println!("  {name}: median {:?}, max {:?}", times[7], times[14]);
    }
}

/// Prints the cost of the tick that starts an autosave. Run it alone:
/// `nextest run -p pumpkin-core --lib --run-ignored only -E 'test(saved_data_autosave_cost)' --no-capture`
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, not a check"]
async fn saved_data_autosave_cost() -> TestResult {
    const SEQUENCES: usize = 200;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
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
    measure_autosave_tick(&world, "sequences").await;
    server.shutdown().await;
    Ok(())
}
