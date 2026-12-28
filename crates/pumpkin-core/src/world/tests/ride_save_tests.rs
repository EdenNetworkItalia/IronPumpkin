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
use crate::world::snapshot::{Request, Wait};
use pumpkin_data::{Block, item::Item, item_stack::ItemStack};
use pumpkin_data::{dimension::Dimension, entity::EntityType};
use pumpkin_inventory::Inventory;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
use pumpkin_world::chunk::{ChunkData, ChunkLight, io::Dirtiable};
use pumpkin_world::cylindrical_chunk_iterator::Cylindrical;
use pumpkin_world::data::player_data::PlayerDataStorage;
use std::num::NonZero;
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::sync::oneshot;
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

mod snapshot_tests;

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
    server.save_all().await?;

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

    // The next session of the player has newer data.
    let storage = PlayerDataStorage::new(server.player_data_storage.data_path(), true);
    let next = Arc::new(crate::entity::player::Player::new(
        player.client.clone(),
        player.gameprofile.clone(),
        crate::net::PlayerConfig::default(),
        &world,
        pumpkin_util::GameMode::Survival,
    ));
    world.add_player(&next)?;
    next.inventory()
        .set_stack(0, ItemStack::new(7, &Item::DIRT));
    let is_newer = |data: &NbtCompound| {
        let slots = data.get_list("Inventory").unwrap_or_default();
        slots
            .iter()
            .any(|slot| slot.extract_compound().and_then(|s| s.get_int("count")) == Some(7))
    };
    world.save().await?;
    let (_, after) = storage.load_player_data(&id)?;
    let kept = is_newer(&after);
    server.shutdown().await;
    let (_, last) = storage.load_player_data(&id)?;
    let kept_after_shutdown = is_newer(&last);
    assert!(
        !ghost && kept && kept_after_shutdown,
        "player that left still rides: {ghost}, live boats {live}, file of the next session kept \
         by a world save: {kept}, by the shutdown: {kept_after_shutdown}"
    );
    Ok(())
}

/// A save of the world that meets the leave of the rider must not write the ride to the chunk
/// too. The `vehicle` lock of the boat holds the save while the leave starts.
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
    let (save, leave) = leave_during_a_save(&server, &world, &player, &boat);
    save.await??;
    leave.await?;
    let (_image, next_server, next) = after_a_crash(&folder).await?;
    let records = records_on_disk(&next, HERE, uuid).await;
    let file = next_server
        .player_data_storage
        .load_data(&player.gameprofile.id)?
        .ok_or("no player file")?;
    next_server.shutdown().await;
    server.shutdown().await;
    assert!(saved_ride(&file).is_some());
    assert_eq!(
        records, 0,
        "the chunk and the player file both hold the boat"
    );
    Ok(())
}

/// Starts a save, which waits at the `vehicle` lock of `pause`, and then the leave of the player.
fn leave_during_a_save(
    server: &Arc<Server>,
    world: &Arc<World>,
    player: &Arc<crate::entity::player::Player>,
    pause: &Arc<dyn EntityBase>,
) -> (
    tokio::task::JoinHandle<Result<(), String>>,
    tokio::task::JoinHandle<()>,
) {
    let handle = tokio::runtime::Handle::current();
    let wait = std::time::Duration::from_millis(500);
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let held = pause.get_entity().vehicle.lock().unwrap();
                let save = {
                    let world = world.clone();
                    handle.spawn(async move { world.save_live_entities().await })
                };
                std::thread::sleep(wait);
                let leave = {
                    let (player, server) = (player.clone(), server.clone());
                    handle.spawn(async move {
                        player.remove(true).await;
                        player.save_on_disconnect(&server).await;
                    })
                };
                std::thread::sleep(wait);
                drop(held);
                (save, leave)
            })
            .join()
            .unwrap()
    })
}

/// `ServerPlayer.loadAndSpawnParentVehicle` discards the vehicle and its passengers when the player
/// could not be seated. This server leaves them in the world, and the player file drops them.
#[tokio::test]
async fn an_unseated_ride_stays_in_the_world_with_its_passengers() -> TestResult {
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
    server.save_all().await?;
    let file = server
        .player_data_storage
        .load_data(&player.gameprofile.id)?
        .ok_or("no player file")?;
    server.shutdown().await;
    assert_eq!((boats, cows), (1, 1), "(boats, cows) in the world");
    assert!(saved_ride(&file).is_none());
    Ok(())
}

/// The disk takes no file of a player, so a save changes no file, and the ride stays live. At the leave
/// it waits with the state of the player, until the file writes.
#[tokio::test]
async fn a_failed_player_write_keeps_the_ride() -> TestResult {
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

    let refused = world.save().await;
    let while_riding = (live_copies(&world, uuid), records_of(&chunk, uuid));
    player.remove(true).await;
    player.save_on_disconnect(&server).await;
    let failed = server.save_all().await;
    let waits = (live_copies(&world, uuid), records_of(&chunk, uuid));
    std::fs::remove_file(&path)?;
    std::fs::create_dir(&path)?;
    let saved = server.save_all().await;
    let storage = PlayerDataStorage::new(&path, true);
    let (_, file) = storage.load_player_data(&player.gameprofile.id)?;
    server.shutdown().await;
    assert!(refused.is_err() && failed.is_err());
    assert_eq!((while_riding, waits), ((1, 0), (0, 0)));
    saved?;
    assert!(saved_ride(&file).is_some_and(|ride| holds(ride, uuid)));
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
    world.save().await?;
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

fn copy_files(from: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    std::fs::create_dir_all(to)?;
    for entry in std::fs::read_dir(from)? {
        let entry = entry?;
        let target = to.join(entry.file_name());
        if entry.file_type()?.is_dir() {
            copy_files(&entry.path(), &target)?;
        } else {
            std::fs::copy(entry.path(), target)?;
        }
    }
    Ok(())
}

/// The folder of a server with an empty Overworld. The usual generation around a loaded chunk adds
/// the chest minecarts of a mineshaft at a random seed, and they are live entities like any other.
fn empty_world_folder() -> std::io::Result<tempfile::TempDir> {
    let folder = tempfile::tempdir()?;
    let pack = concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../assets/tests/worldgen-datapacks/pumpkin-void"
    );
    copy_files(pack.as_ref(), &folder.path().join("datapacks/pumpkin-void"))?;
    Ok(folder)
}

/// Copies the files of a running server and starts a server on them, as after a crash.
pub(super) async fn after_a_crash(
    folder: &tempfile::TempDir,
) -> Result<(tempfile::TempDir, Arc<Server>, Arc<World>), Box<dyn std::error::Error>> {
    let image = tempfile::tempdir()?;
    copy_files(folder.path(), image.path())?;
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
    let server = world.server.upgrade().unwrap();
    server.run_autosave().await;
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
    load_test_chunks(&world, &[HERE, THERE]);
    world.level.wait_for_tasks().await;
    let cow = entity(&world, &EntityType::COW);
    let used = world.level.get_entity_chunk(HERE).await;
    let empty = world.level.get_entity_chunk(THERE).await;
    let mut dirty = Vec::new();
    let mut unread = crate::world::ironpumpkin::UnreadEntities::new(world.clone());
    for step in 0..3 {
        let mut record = NbtCompound::new();
        EntityBase::write_nbt(cow.as_ref(), &mut record);
        let records = if step == 0 { vec![record] } else { Vec::new() };
        let chunks = [(HERE, (true, records)), (THERE, (true, Vec::new()))];
        world
            .save_entities_by_chunk(chunks.into_iter().collect(), &mut unread, false)
            .await;
        dirty.push((used.is_dirty(), empty.is_dirty()));
        world.level.save_entity_chunks(&[HERE, THERE]).await?;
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
/// save takes into the player file leaves the region file of its chunk.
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
    server.save_all().await?;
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

/// A chunk with the size of real terrain: eight sections of many blocks, and its light.
fn terrain() -> Arc<ChunkData> {
    use pumpkin_world::chunk::format::LightContainer;

    let chunk = ChunkData::empty_sync(0, 0);
    let blocks = [
        &Block::STONE,
        &Block::DEEPSLATE,
        &Block::ANDESITE,
        &Block::GRANITE,
        &Block::DIORITE,
        &Block::COAL_ORE,
        &Block::IRON_ORE,
        &Block::DIRT,
        &Block::GRAVEL,
        &Block::WATER,
        &Block::AIR,
    ];
    let mut index = 0usize;
    for y in -64..64 {
        for (x, z) in (0..16).flat_map(|x| (0..16).map(move |z| (x, z))) {
            index = index.wrapping_mul(31).wrapping_add(7) % 1009;
            let state = blocks[index % blocks.len()].default_state.id;
            chunk.set_block_absolute_y(x, y, z, state);
        }
    }
    let mut light = chunk.light_engine.lock().unwrap();
    let ChunkLight {
        sky_light,
        block_light,
    } = &mut *light;
    for section in sky_light.iter_mut().chain(block_light.iter_mut()).take(16) {
        *section = LightContainer::Full(vec![7; 2048].into());
    }
    drop(light);
    chunk
}

/// Prints the pause of an autosave at the end of a tick. Run it alone in an optimized build:
/// `nextest run -p pumpkin-core --lib --run-ignored only -E 'test(autosave_cost)' --no-capture`
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, not a check"]
#[expect(clippy::print_stdout, reason = "the measurement is the output")]
#[expect(clippy::too_many_lines, reason = "one scenario")]
async fn autosave_cost_with_many_entities() -> TestResult {
    const SIDE: i32 = 16;
    const ENTITIES: usize = 5_000;
    const PLAYERS: usize = 50;
    const CHANGED: usize = 200;
    const ROUNDS: usize = 15;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    // The snapshot uses the simulation pool as at the end of a tick.
    let _serves = server.saves.start_serving(server.simulation_pool.clone());
    let chunks: Vec<_> = (0..SIDE * SIDE)
        .map(|i| Vector2::new(i % SIDE, i / SIDE))
        .collect();
    load_test_chunks(&world, &chunks);
    let terrain = terrain();
    for pos in &chunks {
        let mut chunk = terrain.copy_for_save();
        (chunk.x, chunk.z) = (pos.x, pos.y);
        world.level.loaded_chunks.insert(*pos, Arc::new(chunk));
    }
    world.level.wait_for_tasks().await;
    let center = |chunk: &Vector2<i32>| {
        let block = |chunk: i32| f64::from(chunk * 16) + 8.5;
        Vector3::new(block(chunk.x), 64.0, block(chunk.y))
    };
    let mut cows = Vec::new();
    for index in 0..ENTITIES {
        let cow = entity(&world, &EntityType::COW);
        let chunk = &chunks[index % chunks.len()];
        cow.get_entity().set_pos(center(chunk));
        assert!(world.spawn_entity(cow.clone()));
        cows.push(cow);
    }
    let join = || -> Result<_, Box<dyn std::error::Error>> {
        let (mut peers, mut players) = (Vec::new(), Vec::new());
        for (index, chunk) in chunks.iter().take(PLAYERS).enumerate() {
            let name = format!("Player{index}");
            let (player, peer) = test_support::java_sound_recipient(&server, &world, &name)?;
            player.get_entity().set_pos(center(chunk));
            for slot in 0..36 {
                let dirt = ItemStack::new(64, &Item::DIRT);
                player.inventory().set_stack(slot, dirt);
            }
            peers.push(peer);
            players.push(player);
        }
        Ok((peers, players))
    };
    let (mut _peers, mut players) = join()?;
    let mark = |count: usize| {
        for pos in &chunks[..count] {
            let chunk = world.level.loaded_chunks.get(pos).unwrap();
            chunk.mark_dirty(true);
        }
    };
    let pool = |f: &(dyn Fn() + Sync)| {
        let start = std::time::Instant::now();
        server.simulation_pool.install(f);
        start.elapsed()
    };
    let mut times = [const { Vec::new() }; 5];
    let save = async |request: Request| {
        let saves = server.saves.clone();
        let whole = std::time::Instant::now();
        let save = tokio::spawn(async move { saves.save(request, Wait::ForTick).await });
        while !server.saves.has_waiting_job() {
            tokio::task::yield_now().await;
        }
        let pause = pool(&|| server.saves.serve());
        assert!(save.await.unwrap().result().is_ok());
        (pause, whole.elapsed())
    };
    for round in 0..ROUNDS {
        // One of ten walks to another chunk, so its record moves.
        for (index, cow) in cows.iter().enumerate().skip(round % 10).step_by(10) {
            let chunk = &chunks[(index + round + 1) % chunks.len()];
            cow.get_entity().set_pos(center(chunk));
        }
        times[1].push(save(Request::of_server(&server)).await.0);
        mark(CHANGED);
        let (pause, whole) = save(Request::of_server(&server)).await;
        times[0].push(pause);
        times[2].push(whole);
        mark(CHANGED);
        times[3].push(pool(&|| drop(world.copy_terrain(true))));
        times[4].push(pool(&|| drop((world.copy_files(), server.copy_files()))));
    }
    println!(
        "{ENTITIES} entities, {PLAYERS} players, {CHANGED} changed chunks of {}, load {}",
        chunks.len(),
        std::fs::read_to_string("/proc/loadavg")
            .unwrap_or_default()
            .trim()
    );
    for (name, times) in [
        "pause of a save",
        "pause without a changed chunk",
        "whole save with the disk",
        "copy of the changed chunks alone",
        "copy of the other files alone",
    ]
    .iter()
    .zip(&mut times)
    {
        times.sort_unstable();
        let (min, median, max) = (times[0], times[ROUNDS / 2], times[ROUNDS - 1]);
        println!("  {name}: min {min:?}, median {median:?}, max {max:?}");
    }

    // All players leave in one tick, as when a proxy restarts.
    let level = &world.level;
    // As a player that stays.
    level.mark_chunks_as_newly_watched(&chunks);
    for (what, rides, unloads) in [
        ("others stay", false, false),
        ("others stay", false, false),
        ("each in a boat", true, false),
        ("nobody stays", false, true),
    ] {
        if unloads {
            let _ = level.mark_chunks_as_not_watched(&chunks);
        }
        for player in &players {
            let pos = player.get_entity().pos.load();
            let center = Vector2::new(pos.x as i32 >> 4, pos.z as i32 >> 4);
            let view = Cylindrical::new(center, NonZero::new(5).unwrap());
            player.watched_section.store(view);
            level.mark_chunks_as_newly_watched(&view.all_chunks_within().collect::<Vec<_>>());
            if rides {
                let boat = entity(&world, &EntityType::OAK_BOAT);
                boat.get_entity().set_pos(pos);
                assert!(world.spawn_entity(boat.clone()));
                let boarded = boat
                    .get_entity()
                    .add_passenger(boat.clone(), player.clone());
                assert!(boarded);
            }
        }
        let start = std::time::Instant::now();
        let leaves: Vec<_> = std::mem::take(&mut players)
            .into_iter()
            .map(|player| {
                let server = server.clone();
                tokio::spawn(async move {
                    player.remove(true).await;
                    player.save_on_disconnect(&server).await;
                    server.remove_player(&player);
                })
            })
            .collect();
        let mut pauses = Vec::new();
        while !leaves.iter().all(tokio::task::JoinHandle::is_finished) {
            tokio::time::sleep(Duration::from_millis(50)).await;
            if server.saves.has_waiting_job() {
                pauses.push(pool(&|| server.saves.serve()));
            }
        }
        for leave in leaves {
            leave.await?;
        }
        pauses.sort_unstable();
        println!(
            "  {PLAYERS} leaves in one tick, {what}: longest pause {:?}, {} ticks with a pass, all left after {:?}",
            pauses.last(),
            pauses.len(),
            start.elapsed()
        );
        println!(
            "    pause of the save after them: {:?}",
            save(Request::of_server(&server)).await.0
        );
        (_peers, players) = join()?;
    }
    server.shutdown().await;
    Ok(())
}

/// The copies of `uuid` in the records of the chunk, as a root or as a passenger.
fn copies_in(chunk: &pumpkin_world::level::SyncEntityChunk, uuid: Uuid) -> usize {
    fn count(nbt: &NbtCompound, uuid: Uuid) -> usize {
        let riders = nbt.get_list("Passengers").map_or(0, |riders| {
            riders
                .iter()
                .filter_map(|rider| rider.extract_compound())
                .map(|rider| count(rider, uuid))
                .sum()
        });
        riders + usize::from(nbt.get_uuid("UUID") == Some(uuid))
    }
    let data = chunk.data.lock().unwrap();
    data.iter().map(|record| count(record, uuid)).sum()
}

const HERE: Vector2<i32> = Vector2::new(0, 0);
const THERE: Vector2<i32> = Vector2::new(1, 0);

/// A server that started on a region file with one entity of `kind` in the chunk `HERE`, which is
/// live now.
async fn restarted_with(
    kind: &'static EntityType,
) -> Result<
    (
        tempfile::TempDir,
        Arc<Server>,
        Arc<World>,
        Arc<dyn EntityBase>,
    ),
    Box<dyn std::error::Error>,
> {
    let folder = empty_world_folder()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    assert!(world.is_flat());
    load_test_chunks(&world, &[HERE, THERE]);
    world.level.wait_for_tasks().await;
    let saved = entity(&world, kind);
    let uuid = saved.get_entity().entity_uuid;
    assert!(world.spawn_entity(saved));
    server.save_all().await?;
    server.shutdown().await;

    let (folder, server, world) = after_a_crash(&folder).await?;
    load_test_chunks(&world, &[HERE, THERE]);
    world.level.wait_for_tasks().await;
    let live = world
        .entities
        .load()
        .iter()
        .find(|entity| entity.get_entity().entity_uuid == uuid)
        .cloned()
        .ok_or("the saved entity is not live after the restart")?;
    Ok((folder, server, world, live))
}

/// Vanilla `EntityStorage.storeEntities` writes the empty chunk: `emptyChunks` does not hold a
/// chunk that `loadEntities` read with entities.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_entity_killed_after_a_restart_stays_dead() -> TestResult {
    let mut results = Vec::new();
    for mark in [false, true] {
        let (folder, server, world, cow) = restarted_with(&EntityType::COW).await?;
        let uuid = cow.get_entity().entity_uuid;
        world.remove_entity(cow.as_ref());
        autosave(&world).await;
        let (_image, crashed_server, crashed) = after_a_crash(&folder).await?;
        let after_autosave = records_on_disk(&crashed, HERE, uuid).await;
        crashed_server.shutdown().await;
        if mark {
            // The control: the save before the change always marked a live chunk.
            world.level.get_entity_chunk(HERE).await.mark_dirty(true);
        }
        server.shutdown().await;
        let (_image, next_server, next) = after_a_crash(&folder).await?;
        let after_stop = records_on_disk(&next, HERE, uuid).await;
        load_test_chunks(&next, &[HERE]);
        next.level.wait_for_tasks().await;
        let alive_again = live_copies(&next, uuid);
        next_server.shutdown().await;
        results.push((after_autosave, after_stop, alive_again));
    }
    assert_eq!(
        results,
        [(0, 0, 0), (0, 0, 0)],
        "(record after the autosave, record after a clean stop, live after the next start), \
         without and with a dirty mark before the stop"
    );
    Ok(())
}

/// The old chunk of an entity that moved is written, also when the entity came from the disk.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_entity_that_moves_after_a_restart_is_in_one_chunk() -> TestResult {
    let (folder, server, world, cow) = restarted_with(&EntityType::COW).await?;
    let uuid = cow.get_entity().entity_uuid;
    cow.get_entity().set_pos(Vector3::new(24.5, 64.0, 8.5));
    server.shutdown().await;
    let (_image, next_server, next) = after_a_crash(&folder).await?;
    let records = [
        records_on_disk(&next, HERE, uuid).await,
        records_on_disk(&next, THERE, uuid).await,
    ];
    next_server.shutdown().await;
    drop(world);
    assert_eq!(records, [0, 1], "old chunk, new chunk, after a clean stop");
    Ok(())
}

/// A vehicle that was in the region file at the start and leaves with its player.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ride_that_leaves_after_a_restart_has_one_saved_copy() -> TestResult {
    let (folder, server, world, boat) = restarted_with(&EntityType::OAK_BOAT).await?;
    let uuid = boat.get_entity().entity_uuid;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    player.get_entity().set_pos(POS);
    assert!(
        boat.get_entity()
            .add_passenger(boat.clone(), player.clone())
    );
    player.remove(true).await;
    player.save_on_disconnect(&server).await;
    server.remove_player(&player);
    let id = player.gameprofile.id;
    server.shutdown().await;
    let (_image, next_server, next) = after_a_crash(&folder).await?;
    let in_chunk = records_on_disk(&next, HERE, uuid).await;
    let file = next_server
        .player_data_storage
        .load_data(&id)?
        .ok_or("no player file")?;
    next_server.shutdown().await;
    assert_eq!(
        (in_chunk, saved_ride(&file).is_some()),
        (0, true),
        "(records in the chunk, ride in the player file) after a clean stop"
    );
    Ok(())
}

/// The snapshot runs while the world ticks: a passenger that leaves or enters its vehicle between
/// its own check and the write of the vehicle.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mount_or_dismount_during_a_save_writes_one_copy() -> TestResult {
    let mut copies = Vec::new();
    for mounted in [true, false] {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        load_test_chunks(&world, &[HERE]);
        world.level.wait_for_tasks().await;
        let cow = entity(&world, &EntityType::COW);
        let pause = entity(&world, &EntityType::PIG);
        let boat = entity(&world, &EntityType::OAK_BOAT);
        for entity in [&cow, &pause, &boat] {
            assert!(world.spawn_entity(entity.clone()));
        }
        if mounted {
            boat.get_entity()
                .add_passenger_silently(boat.clone(), cow.clone());
        }
        let uuid = cow.get_entity().entity_uuid;
        world.save_live_entities().await?;
        let chunk = world.level.get_entity_chunk(HERE).await;
        let before = copies_in(&chunk, uuid);

        let handle = tokio::runtime::Handle::current();
        let save = std::thread::scope(|scope| {
            scope
                .spawn(|| {
                    // The save waits at the pig, after the cow and before the boat.
                    let held = pause.get_entity().vehicle.lock().unwrap();
                    let save = {
                        let world = world.clone();
                        handle.spawn(async move { world.save_live_entities().await })
                    };
                    std::thread::sleep(std::time::Duration::from_millis(500));
                    if mounted {
                        boat.get_entity()
                            .remove_passenger_on_disconnect(cow.get_entity().entity_id);
                    } else {
                        boat.get_entity()
                            .add_passenger_silently(boat.clone(), cow.clone());
                    }
                    drop(held);
                    save
                })
                .join()
                .unwrap()
        });
        save.await??;
        copies.push((before, copies_in(&chunk, uuid)));
        server.shutdown().await;
    }
    assert_eq!(
        copies,
        [(1, 1), (1, 1)],
        "(saved copies before, after): the cow dismounts, the cow mounts"
    );
    Ok(())
}

/// An entity on a player that left stays in the world, so a save must hold it, also between the
/// removal mark of the player and the dismount.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_entity_on_a_player_that_leaves_is_saved() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    load_test_chunks(&world, &[HERE]);
    world.level.wait_for_tasks().await;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Carrier")?;
    player.get_entity().set_pos(POS);
    let cow = entity(&world, &EntityType::COW);
    let uuid = cow.get_entity().entity_uuid;
    assert!(world.spawn_entity(cow.clone()));
    assert!(
        player
            .get_entity()
            .add_passenger_forced(player.clone(), cow.clone())
    );
    world.save_live_entities().await?;
    let chunk = world.level.get_entity_chunk(HERE).await;
    let before = copies_in(&chunk, uuid);
    player
        .get_entity()
        .removal_reason
        .store(Some(crate::entity::RemovalReason::UnloadedWithPlayer));
    world.save_live_entities().await?;
    let marked = copies_in(&chunk, uuid);
    server.shutdown().await;
    assert_eq!(
        (before, marked),
        (1, 1),
        "saved copies before and with the mark"
    );
    Ok(())
}

/// An entity that a save found in a chunk that is not live, and that left the chunk later.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dormant_chunk_does_not_keep_an_entity_that_left() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    load_test_chunks(&world, &[HERE]);
    world.level.wait_for_tasks().await;
    let cow = entity(&world, &EntityType::COW);
    let uuid = cow.get_entity().entity_uuid;
    assert!(world.spawn_entity(cow.clone()));
    let mut seen = Vec::new();
    for step in 0..3 {
        match step {
            0 => cow.get_entity().set_pos(Vector3::new(24.5, 64.0, 8.5)),
            1 => cow.get_entity().set_pos(POS),
            _ => world.remove_entity(cow.as_ref()),
        }
        world.save_live_entities().await?;
        let (_image, crashed_server, crashed) = after_a_crash(&folder).await?;
        seen.push([
            records_on_disk(&crashed, HERE, uuid).await,
            records_on_disk(&crashed, THERE, uuid).await,
        ]);
        crashed_server.shutdown().await;
    }
    server.shutdown().await;
    assert_eq!(
        seen,
        [[0, 1], [1, 0], [0, 0]],
        "[live chunk, dormant chunk] with the cow in the dormant chunk, back, dead"
    );
    Ok(())
}

/// Prints what the leave of riders costs in a world with many entities. Run it alone, as
/// `autosave_cost_with_many_entities`.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, not a check"]
#[expect(clippy::print_stdout, reason = "the measurement is the output")]
async fn cost_of_leaving_riders() -> TestResult {
    const SIDE: i32 = 16;
    const ENTITIES: usize = 5_000;
    const PLAYERS: usize = 8;
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let chunks: Vec<_> = (0..SIDE * SIDE)
        .map(|i| Vector2::new(i % SIDE, i / SIDE))
        .collect();
    load_test_chunks(&world, &chunks);
    world.level.wait_for_tasks().await;
    for i in 0..ENTITIES {
        let chunk = chunks[i % chunks.len()];
        let cow = entity(&world, &EntityType::COW);
        cow.get_entity().set_pos(Vector3::new(
            f64::from(chunk.x * 16) + 8.5,
            64.0,
            f64::from(chunk.y * 16) + 8.5,
        ));
        assert!(world.spawn_entity(cow));
    }
    let phase = || {
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        (snapshot_tests::ticker(&server, &stop), stop)
    };
    let longest = |name: &str, (ticker, stop): (std::thread::JoinHandle<Vec<_>>, Arc<_>)| {
        std::sync::atomic::AtomicBool::store(&stop, true, std::sync::atomic::Ordering::Release);
        let mut pauses: Vec<std::time::Duration> = ticker.join().unwrap();
        pauses.sort_unstable_by(|a, b| b.cmp(a));
        pauses.truncate(6);
        println!("{name}: longest pauses at the end of a tick {pauses:?}");
    };
    let ticks = phase();
    let start = std::time::Instant::now();
    world.save_live_entities().await?;
    println!("first save of {ENTITIES} entities: {:?}", start.elapsed());
    let start = std::time::Instant::now();
    world.save_live_entities().await?;
    println!("one more save, same data: {:?}", start.elapsed());
    longest("two full saves", ticks);
    for riding in [false, true] {
        let mut players = Vec::new();
        for i in 0..PLAYERS {
            let (player, peer) =
                test_support::java_sound_recipient(&server, &world, &format!("P{riding}{i}"))?;
            if riding {
                board_boat(&world, &player);
            }
            players.push((player, peer));
        }
        let ticks = phase();
        let start = std::time::Instant::now();
        let leaves: Vec<_> = players
            .iter()
            .map(|(player, _)| {
                let (player, server) = (player.clone(), server.clone());
                tokio::spawn(async move {
                    player.remove(true).await;
                    player.save_on_disconnect(&server).await;
                    start.elapsed()
                })
            })
            .collect();
        let mut times = Vec::new();
        for leave in leaves {
            times.push(leave.await?);
        }
        times.sort_unstable();
        println!("{PLAYERS} leaves, riding {riding}: {times:?}");
        longest("leaves", ticks);
    }
    server.shutdown().await;
    Ok(())
}

/// The boat and the cow in it leave with the player while a save runs, which has visited the cow
/// and not yet the boat. The player file holds both, so the chunk must not hold one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ride_that_leaves_during_a_save_is_not_written_to_the_chunk() -> TestResult {
    let (folder, server, world, boat) = restarted_with(&EntityType::OAK_BOAT).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    player.get_entity().set_pos(POS);
    let cow = entity(&world, &EntityType::COW);
    let pause = entity(&world, &EntityType::PIG);
    assert!(world.spawn_entity(cow.clone()));
    assert!(world.spawn_entity(pause.clone()));
    // The save checks the cow, then the pause, then the boat.
    world.entities.rcu(|entities| {
        let mut entities = (**entities).clone();
        entities.retain(|entity| !Arc::ptr_eq(entity, &boat));
        entities.push(boat.clone());
        entities
    });
    boat.get_entity()
        .add_passenger_silently(boat.clone(), cow.clone());
    boat.get_entity()
        .add_passenger_silently(boat.clone(), player.clone());
    let uuid = boat.get_entity().entity_uuid;
    let uuids = [uuid, cow.get_entity().entity_uuid];

    let (save, leave) = leave_during_a_save(&server, &world, &player, &pause);
    save.await??;
    leave.await?;
    let chunk = world.level.get_entity_chunk(HERE).await;
    let in_chunk = uuids.map(|uuid| copies_in(&chunk, uuid));
    let (_image, next_server, next) = after_a_crash(&folder).await?;
    let on_disk = next.level.get_entity_chunk(HERE).await;
    let on_disk = uuids.map(|uuid| copies_in(&on_disk, uuid));
    let file = next_server
        .player_data_storage
        .load_data(&player.gameprofile.id)?
        .ok_or("no player file")?;
    next_server.shutdown().await;
    server.shutdown().await;
    let ride = saved_ride(&file).ok_or("no ride in the player file")?;
    assert_eq!(uuids.map(|uuid| holds(ride, uuid)), [true, true]);
    assert_eq!((in_chunk, on_disk), ([0, 0], [0, 0]), "[boat, cow]");
    Ok(())
}

/// A save that takes a ride writes the chunk that held it, also when only the file knows this chunk.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ride_change_writes_the_old_chunk_of_the_ride() -> TestResult {
    let (folder, server, world, boat) = restarted_with(&EntityType::OAK_BOAT).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let cow = entity(&world, &EntityType::COW);
    assert!(world.spawn_entity(cow.clone()));
    cow.get_entity().set_pos(Vector3::new(24.5, 64.0, 8.5));
    // The boat left its chunk before the player entered it.
    boat.get_entity().set_pos(Vector3::new(25.5, 64.0, 8.5));
    player.get_entity().set_pos(Vector3::new(40.5, 64.0, 8.5));
    boat.get_entity().set_pos(Vector3::new(40.5, 64.0, 8.5));
    assert!(
        boat.get_entity()
            .add_passenger(boat.clone(), player.clone())
    );
    let [boat, cow] = [&boat, &cow].map(|entity| entity.get_entity().entity_uuid);
    server.save_all().await?;
    let (_image, next_server, next) = after_a_crash(&folder).await?;
    let records = [
        records_on_disk(&next, HERE, boat).await,
        records_on_disk(&next, THERE, cow).await,
    ];
    next_server.shutdown().await;
    server.shutdown().await;
    assert_eq!(
        records,
        [0, 1],
        "[boat in its old chunk, cow in another chunk]"
    );
    Ok(())
}

/// The activation takes the records out of a chunk that still has to be written, as a chunk of an
/// older data version. A write before the next snapshot must not empty the file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dirty_chunk_that_goes_live_keeps_its_records_for_the_write() -> TestResult {
    let (folder, server, _world, cow) = restarted_with(&EntityType::COW).await?;
    let uuid = cow.get_entity().entity_uuid;
    let (folder, next_server, world) = {
        let next = after_a_crash(&folder).await?;
        server.shutdown().await;
        next
    };
    world.level.get_entity_chunk(HERE).await.mark_dirty(true);
    load_test_chunks(&world, &[HERE]);
    world.level.wait_for_tasks().await;
    let live = live_copies(&world, uuid);
    world.level.save_entity_chunks(&[HERE]).await?;
    let (_image, crashed_server, crashed) = after_a_crash(&folder).await?;
    let records = records_on_disk(&crashed, HERE, uuid).await;
    crashed_server.shutdown().await;
    next_server.shutdown().await;
    assert_eq!((live, records), (1, 1));
    Ok(())
}

/// A save records two cows in a chunk that is not live. The chunk goes live later: the cow that
/// died meanwhile stays dead, and the other one is there once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_activation_does_not_revive_an_entity_that_a_save_recorded() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    load_test_chunks(&world, &[HERE]);
    world.level.wait_for_tasks().await;
    let cows = [(); 2].map(|()| entity(&world, &EntityType::COW));
    for cow in &cows {
        assert!(world.spawn_entity(cow.clone()));
        cow.get_entity().set_pos(Vector3::new(24.5, 64.0, 8.5));
    }
    let uuids = [&cows[0], &cows[1]].map(|cow| cow.get_entity().entity_uuid);
    world.save_live_entities().await?;
    let chunk = world.level.get_entity_chunk(THERE).await;
    let recorded = uuids.map(|uuid| copies_in(&chunk, uuid));
    world.remove_entity(cows[0].as_ref());
    let went_live = world.activate_entity_chunk(&chunk).is_some();
    let live = uuids.map(|uuid| live_copies(&world, uuid));
    server.shutdown().await;
    let (_image, next_server, next) = after_a_crash(&folder).await?;
    let saved = [
        records_on_disk(&next, THERE, uuids[0]).await,
        records_on_disk(&next, THERE, uuids[1]).await,
    ];
    next_server.shutdown().await;
    assert!(went_live);
    assert_eq!((recorded, live, saved), ([1, 1], [0, 1], [0, 1]));
    Ok(())
}

fn files_in(folder: &std::path::Path) -> Vec<std::path::PathBuf> {
    let entries = std::fs::read_dir(folder).into_iter().flatten().flatten();
    let paths = entries.map(|entry| entry.path());
    paths
        .flat_map(|path| {
            if path.is_dir() {
                files_in(&path)
            } else {
                vec![path]
            }
        })
        .collect()
}

/// The place and the sectors of the chunk `HERE` in a region file, the first one of the header.
fn record(region: &[u8]) -> Option<(&[u8], &[u8])> {
    let place = region.get(..4)?;
    let sectors = u32::from_be_bytes(place.try_into().ok()?) as usize;
    let (start, count) = ((sectors >> 8) * 4096, (sectors & 0xFF) * 4096);
    Some((place, region.get(start..start + count)?))
}

/// What the damaged part of the stored chunk holds.
const DAMAGE: [u8; 32] = [0xA5; 32];

/// A stopped server with a cow in the chunk `HERE` whose stored entities do not read. Returns the
/// region file with its content.
async fn with_unreadable_entities()
-> Result<(tempfile::TempDir, std::path::PathBuf, Vec<u8>, Uuid), Box<dyn std::error::Error>> {
    let (folder, server, _world, cow) = restarted_with(&EntityType::COW).await?;
    let uuid = cow.get_entity().entity_uuid;
    server.shutdown().await;
    let mut files = files_in(folder.path()).into_iter();
    let path = files
        .find(|path| path.ends_with("entities/r.0.0.mca"))
        .ok_or("no region file of entities")?;
    let mut broken = std::fs::read(&path)?;
    // After the two header sectors: the length and the compression, then the data.
    broken[8192 + 5..8192 + 37].copy_from_slice(&DAMAGE);
    std::fs::write(&path, &broken)?;
    let stored = record(&broken).ok_or("the chunk is not in the file")?;
    assert_eq!(stored.1[5..37], DAMAGE, "the chunk is in another place");
    Ok((folder, path, broken, uuid))
}

/// The owner's fail-safe rule: data that does not read is not overwritten. The chunk is empty in
/// memory, and neither a save nor a stop writes that over the file.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_unreadable_entity_chunk_is_not_overwritten_by_an_empty_one() -> TestResult {
    let (folder, path, broken, uuid) = with_unreadable_entities().await?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    // An animal of the generation in the chunk would replace the record, after its copy.
    world.level_info.rcu(|info| {
        let mut info = (**info).clone();
        info.game_rules.spawn_mobs = false;
        info
    });
    load_test_chunks(&world, &[HERE]);
    world.level.wait_for_tasks().await;
    let live = live_copies(&world, uuid);
    server.save_all().await?;
    server.shutdown().await;
    assert_eq!(live, 0);
    let after = std::fs::read(&path)?;
    assert!(
        record(&after) == record(&broken),
        "the stored chunk changed"
    );
    Ok(())
}

/// A new entity comes into the same chunk, so the save writes the chunk. The bytes of the stored
/// entities stay in a copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_new_entity_in_an_unreadable_chunk_leaves_a_copy_of_the_stored_ones() -> TestResult {
    let (folder, path, broken, _uuid) = with_unreadable_entities().await?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    load_test_chunks(&world, &[HERE]);
    world.level.wait_for_tasks().await;
    let new = entity(&world, &EntityType::COW);
    let uuid = new.get_entity().entity_uuid;
    assert!(world.spawn_entity(new));
    server.save_all().await?;
    server.shutdown().await;
    let after = std::fs::read(&path)?;
    let mut copies = files_in(folder.path());
    copies.retain(|file| {
        let holds = |bytes: Vec<u8>| bytes.windows(DAMAGE.len()).any(|part| part == DAMAGE);
        *file != path && std::fs::read(file).is_ok_and(holds)
    });
    let (_image, next_server, next) = after_a_crash(&folder).await?;
    let saved = records_on_disk(&next, HERE, uuid).await;
    next_server.shutdown().await;
    assert!(record(&after) != record(&broken), "the chunk is written");
    assert_eq!((saved, copies.len()), (1, 1), "(new cow, copies)");
    Ok(())
}
