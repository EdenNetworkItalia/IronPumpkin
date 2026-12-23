//! Rides in the player files and in the entity chunks, and the autosave of live entities.

use super::{board_boat, live_copies, records_of};
use crate::entity::{EntityBase, ai::test_support, r#type::from_type};
use crate::server::Server;
use crate::world::World;
use pumpkin_data::{dimension::Dimension, entity::EntityType};
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
use pumpkin_world::chunk::{ChunkData, io::Dirtiable};
use std::sync::Arc;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const POS: Vector3<f64> = Vector3::new(8.5, 64.0, 8.5);

fn entity(world: &Arc<World>, kind: &'static EntityType) -> Arc<dyn EntityBase> {
    from_type(kind, POS, world, Uuid::new_v4())
}

/// Copies the files of a running server and starts a server on them, as after a crash.
async fn after_a_crash(
    folder: &tempfile::TempDir,
) -> Result<(tempfile::TempDir, Arc<Server>, Arc<World>), Box<dyn std::error::Error>> {
    fn copy(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
        std::fs::create_dir_all(to)?;
        for entry in std::fs::read_dir(from)? {
            let entry = entry?;
            let target = to.join(entry.file_name());
            if entry.file_type()?.is_dir() {
                copy(&entry.path(), &target)?;
            } else {
                std::fs::copy(entry.path(), target)?;
            }
        }
        Ok(())
    }
    let image = tempfile::tempdir()?;
    copy(folder.path(), image.path())?;
    let server = test_support::server(&image).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    Ok((image, server, world))
}

/// The records of `uuid` that the region file of the chunk at `pos` holds.
async fn records_on_disk(world: &Arc<World>, pos: Vector2<i32>, uuid: Uuid) -> usize {
    records_of(&world.level.get_entity_chunk(pos).await, uuid)
}

fn load_test_chunks(world: &Arc<World>, positions: &[Vector2<i32>]) {
    for &pos in positions {
        world
            .level
            .loaded_chunks
            .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
        world.set_chunk_forced_for_test(pos, true);
    }
    world.update_active_chunks();
}

/// Runs the tick of an autosave and waits for the save it starts.
async fn autosave(world: &Arc<World>) {
    world.level_time.lock().unwrap().world_age = world.level.autosave_ticks as i64 - 1;
    world.tick_environment();
    world.level.wait_for_tasks().await;
}

/// Vanilla `PersistentEntitySectionManager.autoSave` stores the entities of each loaded chunk, and
/// an entity that moved to another chunk has one record.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_autosave_writes_live_entities_to_the_region_files() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (here, there) = (Vector2::new(0, 0), Vector2::new(1, 0));
    load_test_chunks(&world, &[here, there]);
    world.level.wait_for_tasks().await;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let boat = board_boat(&world, &player).get_entity().entity_uuid;
    let [still, moving] = [(); 2].map(|()| entity(&world, &EntityType::COW));
    assert!(world.spawn_entity(still.clone()));
    assert!(world.spawn_entity(moving.clone()));
    let [still, moved] = [&still, &moving].map(|cow| cow.get_entity().entity_uuid);

    autosave(&world).await;
    let (_first_image, first_server, first) = after_a_crash(&folder).await?;
    let first_records = [
        records_on_disk(&first, here, still).await,
        records_on_disk(&first, here, moved).await,
        records_on_disk(&first, here, boat).await,
    ];
    first_server.shutdown().await;

    moving.get_entity().set_pos(Vector3::new(24.5, 64.0, 8.5));
    autosave(&world).await;
    let (_image, crashed_server, crashed) = after_a_crash(&folder).await?;
    let records = [
        records_on_disk(&crashed, here, still).await,
        records_on_disk(&crashed, here, moved).await,
        records_on_disk(&crashed, there, moved).await,
        records_on_disk(&crashed, here, boat).await,
    ];
    load_test_chunks(&crashed, &[here, there]);
    crashed.level.wait_for_tasks().await;
    let live = [still, moved].map(|uuid| live_copies(&crashed, uuid));
    crashed_server.shutdown().await;
    server.shutdown().await;
    assert_eq!(first_records, [1, 1, 0], "still, moved, boat");
    assert_eq!(
        records,
        [1, 0, 1, 0],
        "still, moved in the old chunk, moved in the new chunk, boat"
    );
    assert_eq!(live, [1, 1]);
    Ok(())
}

/// Vanilla `EntityStorage.storeEntities` does not write an empty chunk again at each autosave.
#[tokio::test]
async fn a_save_writes_an_empty_chunk_only_after_its_last_entity_left() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (used, empty) = (Vector2::new(0, 0), Vector2::new(1, 0));
    load_test_chunks(&world, &[used, empty]);
    world.level.wait_for_tasks().await;
    let cow = entity(&world, &EntityType::COW);
    assert!(world.spawn_entity(cow.clone()));
    let used = world.level.get_entity_chunk(used).await;
    let empty = world.level.get_entity_chunk(empty).await;
    let mut dirty = Vec::new();
    for step in 0..3 {
        if step == 1 {
            world.remove_entity(cow.as_ref());
        }
        world.snapshot_entities(true, &[]).await?;
        dirty.push((used.is_dirty(), empty.is_dirty()));
        world.level.save_dirty_entity_chunks(false).await?;
    }
    server.shutdown().await;
    assert_eq!(dirty, [(true, false), (true, false), (false, false)]);
    Ok(())
}

/// `/save-all` leaves the live entities in the region files.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn save_all_writes_live_entities_to_the_region_files() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = Vector2::new(0, 0);
    load_test_chunks(&world, &[pos]);
    world.level.wait_for_tasks().await;
    let cow = entity(&world, &EntityType::COW);
    let uuid = cow.get_entity().entity_uuid;
    assert!(world.spawn_entity(cow));

    server.save_all().await?;
    let (_image, crashed_server, crashed) = after_a_crash(&folder).await?;
    let records = records_on_disk(&crashed, pos, uuid).await;
    crashed_server.shutdown().await;
    server.shutdown().await;
    assert_eq!(records, 1);
    Ok(())
}

/// Prints the cost of an autosave. Run it alone:
/// `nextest run -p pumpkin-core --lib --run-ignored only -E 'test(autosave_cost)' --no-capture`
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, not a check"]
#[expect(clippy::print_stdout, reason = "the measurement is the output")]
async fn autosave_cost_with_many_entities() -> TestResult {
    const SIDE: i32 = 16;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks: Vec<_> = (0..SIDE * SIDE)
        .map(|i| Vector2::new(i % SIDE, i / SIDE))
        .collect();
    load_test_chunks(&world, &chunks);
    world.level.wait_for_tasks().await;
    let mut total = 0;
    for target in [1_000, 5_000, 10_000] {
        while total < target {
            let chunk = chunks[total % chunks.len()];
            let cow = entity(&world, &EntityType::COW);
            cow.get_entity().set_pos(Vector3::new(
                f64::from(chunk.x * 16) + 8.5,
                64.0,
                f64::from(chunk.y * 16) + 8.5,
            ));
            assert!(world.spawn_entity(cow));
            total += 1;
        }
        let mut times = [const { Vec::new() }; 5];
        for _ in 0..7 {
            let time = |f: &dyn Fn()| {
                let start = std::time::Instant::now();
                f();
                start.elapsed()
            };
            let tick = |world_age| {
                time(&|| {
                    world.level_time.lock().unwrap().world_age = world_age;
                    world.tick_environment();
                })
            };
            times[0].push(tick(0));
            let whole = std::time::Instant::now();
            times[1].push(tick(world.level.autosave_ticks as i64 - 1));
            world.level.wait_for_tasks().await;
            times[2].push(whole.elapsed());
            // The two parts of that tick: the start of the save, and a file that it writes.
            times[3].push(time(&|| {
                let world = world.clone();
                world
                    .clone()
                    .level
                    .spawn_task(async move { world.autosave().await });
            }));
            world.level.wait_for_tasks().await;
            times[4].push(time(&|| server.save_random_sequences().unwrap()));
        }
        println!(
            "{total} entities in {} chunks, load {}",
            chunks.len(),
            std::fs::read_to_string("/proc/loadavg")
                .unwrap_or_default()
                .trim()
        );
        for (name, times) in [
            "tick without a save",
            "tick with the autosave",
            "whole save, off the tick",
            "start of the entity save alone",
            "random_sequences.dat alone",
        ]
        .iter()
        .zip(&mut times)
        {
            times.sort_unstable();
            println!("  {name}: median {:?}, max {:?}", times[3], times[6]);
        }
    }
    server.shutdown().await;
    Ok(())
}
