//! Rides in the player files and in the entity chunks, and the autosave of live entities.

use super::{board_boat, force_test_chunk, live_copies, records_of, saved_ride};
use crate::entity::{EntityBase, NBTStorage, ai::test_support, r#type::from_type};
use crate::plugin::{
    BoxFuture, EventRwHandler,
    api::events::{
        EventPriority, entity::entity_spawn::EntitySpawnEvent,
        player::player_leave::PlayerLeaveEvent,
    },
};
use crate::server::Server;
use crate::world::World;
use pumpkin_data::{dimension::Dimension, entity::EntityType};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
use pumpkin_world::chunk::{ChunkData, io::Dirtiable};
use pumpkin_world::data::player_data::PlayerDataStorage;
use std::sync::{Arc, Mutex};
use tokio::sync::oneshot;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const POS: Vector3<f64> = Vector3::new(8.5, 64.0, 8.5);

fn entity(world: &Arc<World>, kind: &'static EntityType) -> Arc<dyn EntityBase> {
    from_type(kind, POS, world, Uuid::new_v4())
}

fn holds(nbt: &NbtCompound, uuid: Uuid) -> bool {
    nbt.get_uuid("UUID") == Some(uuid)
        || nbt.get_list("Passengers").is_some_and(|riders| {
            riders
                .iter()
                .filter_map(|rider| rider.extract_compound())
                .any(|rider| holds(rider, uuid))
        })
}

/// Player data with the ride `root` and the direct vehicle `attach`.
fn data_with_ride(
    player: &Arc<crate::entity::player::Player>,
    root: &Arc<dyn EntityBase>,
    attach: Uuid,
) -> NbtCompound {
    let mut data = NbtCompound::new();
    NBTStorage::write_nbt(player.as_ref(), &mut data);
    let mut ride = NbtCompound::new();
    EntityBase::write_nbt(root.as_ref(), &mut ride);
    let mut root_vehicle = NbtCompound::new();
    root_vehicle.put_uuid("Attach", attach);
    root_vehicle.put_compound("Entity", ride);
    data.put_compound("RootVehicle", root_vehicle);
    data
}

/// `PlayerList.remove` dismounts the player, then removes `vehicle.getPassengersAndSelf()`: an
/// entity that rides the player is no longer in that ride and stays in the level.
#[tokio::test]
async fn an_entity_on_the_leaving_rider_is_not_lost() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    force_test_chunk(&world);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    board_boat(&world, &player);
    let cow = entity(&world, &EntityType::COW);
    let uuid = cow.get_entity().entity_uuid;
    assert!(world.spawn_entity(cow.clone()));
    assert!(
        player
            .get_entity()
            .add_passenger_forced(player.clone(), cow.clone())
    );
    let chunk = world.level.get_entity_chunk(Vector2::new(0, 0)).await;

    player.remove(true).await;
    player.save_on_disconnect(&server).await;
    let live = live_copies(&world, uuid);
    let file = server
        .player_data_storage
        .load_data(&player.gameprofile.id)?
        .ok_or("no player file")?;
    let in_file = saved_ride(&file).is_some_and(|ride| holds(ride, uuid));
    world.save().await?;
    let records = records_of(&chunk, uuid);
    server.shutdown().await;
    assert!(
        live == 1 || in_file || records == 1,
        "the cow is lost: live {live}, in the player file {in_file}, chunk records {records}"
    );
    Ok(())
}

struct HeldLeave {
    entered: Mutex<Option<oneshot::Sender<()>>>,
    release: Mutex<Option<oneshot::Receiver<()>>>,
}

impl EventRwHandler<PlayerLeaveEvent> for HeldLeave {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        _event: &'a mut PlayerLeaveEvent,
    ) -> BoxFuture<'a, ()> {
        let entered = self.entered.lock().unwrap().take();
        let release = self.release.lock().unwrap().take();
        Box::pin(async move {
            if let Some(entered) = entered {
                let _ = entered.send(());
            }
            if let Some(release) = release {
                let _ = release.await;
            }
        })
    }
}

/// A Bedrock join runs on another task than the leave. A join that loads the ride while the leave
/// waits for a `PlayerLeaveEvent` handler must not seat the player that leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_join_that_ends_during_the_leave_seats_nobody() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    force_test_chunk(&world);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let id = player.gameprofile.id;
    let boat = entity(&world, &EntityType::OAK_BOAT);
    let uuid = boat.get_entity().entity_uuid;
    let data = data_with_ride(&player, &boat, uuid);
    NBTStorage::read_nbt_non_mut(player.as_ref(), &data);
    server
        .player_data_storage
        .extract_data_and_save_player(&player)?;

    let (entered_tx, entered_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    server
        .plugin_manager
        .register_blocking::<PlayerLeaveEvent, _>(
            Arc::new(HeldLeave {
                entered: Mutex::new(Some(entered_tx)),
                release: Mutex::new(Some(release_rx)),
            }),
            EventPriority::Normal,
            None,
        );
    let leave = {
        let player = player.clone();
        tokio::spawn(async move { player.remove(true).await })
    };
    entered_rx.await?;
    world.announce_player_join(&player, &server).await;
    let _ = release_tx.send(());
    leave.await?;
    player.save_on_disconnect(&server).await;

    let live = live_copies(&world, uuid);
    let ghost = player.get_entity().is_removed() && player.get_entity().has_vehicle();

    // The next session of the player saves newer data.
    let storage = PlayerDataStorage::new(server.player_data_storage.data_path(), true);
    let mut newer = NbtCompound::new();
    newer.put_int("NextSession", 1);
    storage.save_player_data(&id, newer)?;
    world.save().await?;
    let (_, after) = storage.load_player_data(&id)?;
    let kept = after.get_int("NextSession") == Some(1);
    server.shutdown().await;
    let (_, last) = storage.load_player_data(&id)?;
    let kept_after_shutdown = last.get_int("NextSession") == Some(1);
    assert!(
        !ghost && kept && kept_after_shutdown,
        "player that left still rides: {ghost}, live boats {live}, file of the next session kept \
         by a world save: {kept}, by the shutdown: {kept_after_shutdown}"
    );
    Ok(())
}

/// A save of the world that meets the leave of the rider must not write the ride to the chunk
/// too. The `vehicle` lock of the boat holds the save between its `is_removed` check and its
/// `is_saved_with_player` check, while the real `remove_ride` claims the boat and dismounts.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_that_races_the_leave_writes_one_copy() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    force_test_chunk(&world);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let boat = board_boat(&world, &player);
    let uuid = boat.get_entity().entity_uuid;
    let chunk = world.level.get_entity_chunk(Vector2::new(0, 0)).await;

    // `leave_vehicle_on_disconnect`: the file first, then the stored data, then `remove_ride`.
    assert!(server.player_data_storage.save_ride(&player, uuid));
    let data = data_with_ride(&player, &boat, uuid);
    NBTStorage::read_nbt_non_mut(player.as_ref(), &data);
    let handle = tokio::runtime::Handle::current();
    let pause = std::time::Duration::from_millis(500);
    let (save, leave) = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let held = boat.get_entity().vehicle.lock().unwrap();
                let save = {
                    let world = world.clone();
                    handle.spawn(async move { world.save().await })
                };
                std::thread::sleep(pause);
                let leave = {
                    let (world, boat, player) = (world.clone(), boat.clone(), player.clone());
                    handle.spawn_blocking(move || world.remove_ride(&boat, &player))
                };
                std::thread::sleep(pause);
                drop(held);
                (save, leave)
            })
            .join()
            .unwrap()
    });
    save.await??;
    assert!(leave.await?);
    let records = records_of(&chunk, uuid);
    let file = server
        .player_data_storage
        .load_data(&player.gameprofile.id)?
        .ok_or("no player file")?;
    let in_file = saved_ride(&file).is_some();
    server.shutdown().await;
    assert!(in_file);
    assert_eq!(
        records, 0,
        "the chunk and the player file both hold the boat"
    );
    Ok(())
}

/// `ServerPlayer.loadAndSpawnParentVehicle` discards the vehicle and its indirect passengers when
/// the player could not be seated.
#[tokio::test]
async fn an_unseated_ride_is_discarded_with_its_passengers() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    force_test_chunk(&world);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let boat = entity(&world, &EntityType::OAK_BOAT);
    let cow = entity(&world, &EntityType::COW);
    boat.get_entity()
        .add_passenger_silently(boat.clone(), cow.clone());
    let data = data_with_ride(&player, &boat, Uuid::new_v4());
    NBTStorage::read_nbt_non_mut(player.as_ref(), &data);
    world.announce_player_join(&player, &server).await;
    let boats = live_copies(&world, boat.get_entity().entity_uuid);
    let cows = live_copies(&world, cow.get_entity().entity_uuid);
    server.shutdown().await;
    assert_eq!((boats, cows), (0, 0), "(boats, cows) left in the world");
    Ok(())
}

/// A ride that the player file cannot hold stays in the world and in its chunk.
#[tokio::test]
async fn a_failed_player_write_keeps_the_ride_in_the_chunk() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    force_test_chunk(&world);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let boat = board_boat(&world, &player);
    let uuid = boat.get_entity().entity_uuid;
    let chunk = world.level.get_entity_chunk(Vector2::new(0, 0)).await;
    let path = server.player_data_storage.data_path().to_path_buf();
    std::fs::remove_dir_all(&path)?;
    std::fs::write(&path, b"")?;

    world.save().await?;
    let while_riding = records_of(&chunk, uuid);
    player.remove(true).await;
    player.save_on_disconnect(&server).await;
    let live = live_copies(&world, uuid);
    world.save().await?;
    let after = records_of(&chunk, uuid);
    server.shutdown().await;
    assert_eq!((while_riding, live, after), (1, 1, 1));
    Ok(())
}

/// The ride moves from the file of the first player to the file of the second one, and at each
/// step one place holds it.
#[tokio::test]
async fn a_shared_boat_moves_between_the_player_files() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    force_test_chunk(&world);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;
    let (first, _peer) = test_support::java_sound_recipient(&server, &world, "First")?;
    let (second, _peer2) = test_support::java_sound_recipient(&server, &world, "Second")?;
    let boat = board_boat(&world, &first);
    let uuid = boat.get_entity().entity_uuid;
    let chunk = world.level.get_entity_chunk(Vector2::new(0, 0)).await;
    let rides = |player: &Arc<crate::entity::player::Player>| {
        server
            .player_data_storage
            .load_data(&player.gameprofile.id)
            .ok()
            .flatten()
            .is_some_and(|data| saved_ride(&data).is_some())
    };
    world.save().await?;
    let alone = (rides(&first), rides(&second), records_of(&chunk, uuid));
    assert!(
        boat.get_entity()
            .add_passenger(boat.clone(), second.clone())
    );
    first.remove(true).await;
    first.save_on_disconnect(&server).await;
    let left = (rides(&first), rides(&second), live_copies(&world, uuid));
    second.remove(true).await;
    second.save_on_disconnect(&server).await;
    world.save().await?;
    let gone = (
        rides(&second),
        live_copies(&world, uuid),
        records_of(&chunk, uuid),
    );
    server.shutdown().await;
    assert_eq!(alone, (true, false, 0));
    assert_eq!(left, (false, true, 1));
    assert_eq!(gone, (true, 0, 0));
    Ok(())
}

/// After a crash the chunk and the player file can both hold the ride: one copy goes live.
#[tokio::test]
async fn a_ride_in_the_file_and_in_the_chunk_goes_live_once() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let boat = entity(&world, &EntityType::OAK_BOAT);
    let uuid = boat.get_entity().entity_uuid;
    let data = data_with_ride(&player, &boat, uuid);
    let chunk = world.level.get_entity_chunk(Vector2::new(0, 0)).await;
    let mut record = NbtCompound::new();
    EntityBase::write_nbt(boat.as_ref(), &mut record);
    chunk.data.lock().unwrap().push(record);

    NBTStorage::read_nbt_non_mut(player.as_ref(), &data);
    world.announce_player_join(&player, &server).await;
    force_test_chunk(&world);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;
    let live = live_copies(&world, uuid);
    let seated = player.get_entity().has_vehicle();
    world.save().await?;
    let records = records_of(&chunk, uuid);
    server.shutdown().await;
    assert_eq!((live, seated, records), (1, true, 0));
    Ok(())
}

/// A join that is still loading the ride when the player leaves: `leave` runs while the spawn
/// event of the boat fires, so the ride goes live after the leave ended.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leave_during_the_load_of_the_ride_keeps_it_in_the_file_only() -> TestResult {
    struct LeaveOnSpawn(Mutex<Option<Arc<crate::entity::player::Player>>>);
    impl EventRwHandler<EntitySpawnEvent> for LeaveOnSpawn {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            _event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            let player = self.0.lock().unwrap().take();
            Box::pin(async move {
                if let Some(player) = player {
                    player.remove(true).await;
                    player.save_on_disconnect(server).await;
                }
            })
        }
    }

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    force_test_chunk(&world);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let boat = entity(&world, &EntityType::OAK_BOAT);
    let uuid = boat.get_entity().entity_uuid;
    let data = data_with_ride(&player, &boat, uuid);
    NBTStorage::read_nbt_non_mut(player.as_ref(), &data);
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(
            Arc::new(LeaveOnSpawn(Mutex::new(Some(player.clone())))),
            EventPriority::Normal,
            None,
        );
    world.announce_player_join(&player, &server).await;

    let live = live_copies(&world, uuid);
    let seated = player.get_entity().has_vehicle();
    let file = server
        .player_data_storage
        .load_data(&player.gameprofile.id)?
        .ok_or("no player file")?;
    server.shutdown().await;
    assert!(player.get_entity().is_removed());
    assert!(saved_ride(&file).is_some(), "the file lost the ride");
    assert_eq!((live, seated), (0, false));
    Ok(())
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

/// Vanilla `MinecraftServer.saveEverything` saves the chunks right after the players. A ride that a
/// periodic player save takes into the player file leaves the region file of its chunk.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_save_that_takes_a_ride_removes_it_from_the_region_file() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = Vector2::new(0, 0);
    load_test_chunks(&world, &[pos]);
    world.level.wait_for_tasks().await;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let boat = entity(&world, &EntityType::OAK_BOAT);
    let uuid = boat.get_entity().entity_uuid;
    assert!(world.spawn_entity(boat.clone()));
    server.save_all().await?;
    let (_image, before_server, before) = after_a_crash(&folder).await?;
    let before_ride = records_on_disk(&before, pos, uuid).await;
    before_server.shutdown().await;

    assert!(
        boat.get_entity()
            .add_passenger(boat.clone(), player.clone())
    );
    if let Some(save) = server.player_data_storage.save_players(&server) {
        save.await?;
    }
    let (_image, crashed_server, crashed) = after_a_crash(&folder).await?;
    let records = records_on_disk(&crashed, pos, uuid).await;
    let file = crashed_server
        .player_data_storage
        .load_data(&player.gameprofile.id)?
        .ok_or("no player file")?;
    crashed_server.shutdown().await;
    server.shutdown().await;
    assert_eq!(before_ride, 1);
    assert!(saved_ride(&file).is_some());
    assert_eq!(
        records, 0,
        "the region file and the player file hold the boat"
    );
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
