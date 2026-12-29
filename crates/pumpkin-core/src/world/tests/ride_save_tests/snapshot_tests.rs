//! What changes a ride, a chunk or a world of an entity while a save runs, and the point of the
//! tick at which a save reads the world.

use super::*;
use crate::entity::RemovalReason;
use crate::entity::player::Player;
use crate::plugin::guest_call::{GuestCall, InGuestCall};
use crate::server::{PluginWait, waiting_handler};
use std::time::{Duration, Instant};

mod absent_block_tests;
mod duplication_tests;
mod fault_tests;
mod unread_copies_tests;

const PAUSE: Duration = Duration::from_millis(500);

async fn started(
    chunks: &[Vector2<i32>],
) -> Result<(tempfile::TempDir, Arc<Server>, Arc<World>), Box<dyn std::error::Error>> {
    let folder = empty_world_folder()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    assert!(world.is_flat());
    load_test_chunks(&world, chunks);
    world.level.wait_for_tasks().await;
    Ok((folder, server, world))
}

/// Starts `save`, which waits when it reaches the vehicle of `pause`, runs `during`, then lets the
/// save go on.
fn hold_at<T: Send + 'static>(
    pause: &Arc<dyn EntityBase>,
    save: impl Future<Output = T> + Send + 'static,
    during: impl FnOnce() + Send,
) -> tokio::task::JoinHandle<T> {
    let handle = tokio::runtime::Handle::current();
    std::thread::scope(|scope| {
        scope
            .spawn(move || {
                let _runtime = handle.enter();
                let held = pause.get_entity().vehicle.lock().unwrap();
                let save = handle.spawn(save);
                std::thread::sleep(PAUSE);
                during();
                drop(held);
                save
            })
            .join()
            .unwrap()
    })
}

/// Puts `last` at the end of the entity list, in this order: a save visits the list in order.
fn visit_last(world: &Arc<World>, last: &[&Arc<dyn EntityBase>]) {
    world.entities.rcu(|entities| {
        let mut entities = (**entities).clone();
        entities.retain(|entity| !last.iter().any(|other| Arc::ptr_eq(entity, other)));
        entities.extend(last.iter().map(|entity| (*entity).clone()));
        entities
    });
}

fn live_entity(world: &Arc<World>, uuid: Uuid) -> Option<Arc<dyn EntityBase>> {
    let entities = world.entities.load();
    entities
        .iter()
        .find(|entity| entity.get_entity().entity_uuid == uuid)
        .cloned()
}

fn save_live(world: &Arc<World>) -> impl Future<Output = Result<(), String>> + Send + 'static {
    let world = world.clone();
    async move { world.save_live_entities().await }
}

/// Requests a full save, which waits for the end of the tick and for the writer.
fn start_save(server: &Arc<Server>) -> tokio::task::JoinHandle<Result<(), String>> {
    let server = server.clone();
    tokio::spawn(async move {
        let request = Request::of_server(&server);
        server.saves.save(request, Wait::ForTick).await.result()
    })
}

/// Runs a tick after a leave or an unload, and the save that it starts for them.
async fn asked_save(server: &Arc<Server>) {
    server.tick_saves();
    assert!(server.saves.runs_background(), "nothing asked for a save");
    server.end_autosave().await;
}

type Counted<T> = Result<T, Box<dyn std::error::Error>>;

/// What `count` finds in the files after a crash now.
async fn crashed<T>(
    folder: &tempfile::TempDir,
    count: impl AsyncFnOnce(Arc<Server>, Arc<World>) -> Counted<T>,
) -> Counted<T> {
    let (_image, server, world) = after_a_crash(folder).await?;
    let counted = count(server.clone(), world).await;
    server.shutdown().await;
    counted
}

/// The same, and after a crash that follows the next save.
async fn around_a_save<T>(
    folder: &tempfile::TempDir,
    server: &Arc<Server>,
    count: impl AsyncFn(Arc<Server>, Arc<World>) -> Counted<T>,
) -> Counted<[T; 2]> {
    let before = crashed(folder, &count).await?;
    server.save_all().await?;
    Ok([before, crashed(folder, &count).await?])
}

/// The copies of the entity after a crash now: in the player file, in the chunk `HERE`.
async fn copies_after_a_crash(
    folder: &tempfile::TempDir,
    player: Uuid,
    uuid: Uuid,
) -> Result<(usize, usize), Box<dyn std::error::Error>> {
    let (_image, server, world) = after_a_crash(folder).await?;
    let in_chunk = copies_in(&world.level.get_entity_chunk(HERE).await, uuid);
    let file = server.player_data_storage.load_data(&player)?;
    let in_file = file
        .as_ref()
        .and_then(saved_ride)
        .is_some_and(|ride| holds(ride, uuid));
    server.shutdown().await;
    Ok((usize::from(in_file), in_chunk))
}

fn toggle(boat: &Arc<dyn EntityBase>, cow: &Arc<dyn EntityBase>, mounted: bool) {
    if mounted {
        boat.get_entity()
            .remove_passenger_on_disconnect(cow.get_entity().entity_id);
    } else {
        boat.get_entity()
            .add_passenger_silently(boat.clone(), cow.clone());
    }
}

/// A cow enters or leaves the boat of a player between its own visit and the visit of the boat.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cow_that_enters_or_leaves_a_player_ride_during_a_save_has_one_copy() -> TestResult {
    let mut seen = Vec::new();
    for mounted in [false, true] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
        let boat = board_boat(&world, &player);
        let cow = entity(&world, &EntityType::COW);
        let pause = entity(&world, &EntityType::PIG);
        assert!(world.spawn_entity(cow.clone()));
        assert!(world.spawn_entity(pause.clone()));
        if mounted {
            toggle(&boat, &cow, false);
            visit_last(&world, &[&boat, &pause, &cow]);
        } else {
            visit_last(&world, &[&cow, &pause, &boat]);
        }
        let save = hold_at(&pause, save_live(&world), || toggle(&boat, &cow, mounted));
        save.await??;
        let (id, uuid) = (player.gameprofile.id, cow.get_entity().entity_uuid);
        let after_save = copies_after_a_crash(&folder, id, uuid).await?;
        server.save_all().await?;
        let after_player_save = copies_after_a_crash(&folder, id, uuid).await?;
        server.shutdown().await;
        seen.push((mounted, after_save, after_player_save));
    }
    assert!(
        seen.iter()
            .all(|(_, save, player)| save.0 + save.1 == 1 && player.0 + player.1 == 1),
        "(mounted before, copies (file, chunk) after the save, after the next player save): {seen:?}"
    );
    Ok(())
}

/// A cow enters or leaves the boat of a player after the snapshot and before its write.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cow_that_enters_or_leaves_during_the_write_has_one_copy() -> TestResult {
    let mut seen = Vec::new();
    for mounted in [false, true] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
        let boat = board_boat(&world, &player);
        let cow = entity(&world, &EntityType::COW);
        assert!(world.spawn_entity(cow.clone()));
        if mounted {
            toggle(&boat, &cow, false);
        }
        let writes = server.saves.hold_writes().await;
        let save = tokio::spawn(save_live(&world));
        while !world.has_unwritten_snapshot() {
            tokio::task::yield_now().await;
        }
        server.saves.between_passes(|| toggle(&boat, &cow, mounted));
        drop(writes);
        save.await??;
        let id = player.gameprofile.id;
        let copies = copies_after_a_crash(&folder, id, cow.get_entity().entity_uuid).await?;
        server.shutdown().await;
        seen.push((mounted, copies));
    }
    assert_eq!(
        seen,
        [(false, (0, 1)), (true, (1, 0))],
        "(mounted at the snapshot, copies (file, chunk))"
    );
    Ok(())
}

/// A cow changes from one boat to another between the visits of both boats.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cow_that_changes_its_vehicle_during_a_save_has_one_copy() -> TestResult {
    let mut copies = Vec::new();
    for old_first in [true, false] {
        let (folder, server, world) = started(&[HERE]).await?;
        let cow = entity(&world, &EntityType::COW);
        let pause = entity(&world, &EntityType::PIG);
        let [old, new] = [(); 2].map(|()| entity(&world, &EntityType::OAK_BOAT));
        for entity in [&cow, &old, &pause, &new] {
            assert!(world.spawn_entity(entity.clone()));
        }
        toggle(&old, &cow, false);
        if old_first {
            visit_last(&world, &[&cow, &old, &pause, &new]);
        } else {
            visit_last(&world, &[&old, &new, &pause, &cow]);
        }
        let save = hold_at(&pause, save_live(&world), || toggle(&new, &cow, false));
        save.await??;
        let (_image, crashed_server, crashed) = after_a_crash(&folder).await?;
        let chunk = crashed.level.get_entity_chunk(HERE).await;
        copies.push(copies_in(&chunk, cow.get_entity().entity_uuid));
        crashed_server.shutdown().await;
        server.shutdown().await;
    }
    assert_eq!(
        copies,
        [1, 1],
        "copies: cow visited before, cow visited after"
    );
    Ok(())
}

/// A cow walks into the next chunk while a player save writes the chunk of its ride. The next
/// chunk is live and nothing saved it since it was loaded, or it is not live and holds an entity
/// that the last save found there. The other entity of the next chunk must stay on the disk.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_of_the_ride_chunks_keeps_the_entities_of_the_next_chunk() -> TestResult {
    let beyond = Vector3::new(24.5, 64.0, 8.5);
    let mut seen = Vec::new();
    // The cow walks during the read of the links, or before the save: its chunk goes along then.
    for (live, early) in [(true, false), (false, false), (true, true), (false, true)] {
        let (folder, server, world) = started(&[HERE, THERE]).await?;
        let kinds = [
            &EntityType::OAK_BOAT,
            &EntityType::PIG,
            &EntityType::COW,
            &EntityType::COW,
        ];
        let entities = kinds.map(|kind| entity(&world, kind));
        for entity in &entities {
            assert!(world.spawn_entity(entity.clone()));
        }
        entities[3].get_entity().set_pos(beyond);
        let uuids = [0, 1, 2, 3].map(|i: usize| entities[i].get_entity().entity_uuid);
        server.save_all().await?;
        server.shutdown().await;

        let (folder, server, world) = after_a_crash(&folder).await?;
        load_test_chunks(&world, &[HERE]);
        world.level.wait_for_tasks().await;
        let resident = if live {
            let chunk = world.level.get_entity_chunk(THERE).await;
            assert!(world.activate_entity_chunk(&chunk).is_some());
            assert!(chunk.data.lock().unwrap().is_empty());
            assert_eq!(live_copies(&world, uuids[3]), 1);
            uuids[3]
        } else {
            let resident = entity(&world, &EntityType::COW);
            assert!(world.spawn_entity(resident.clone()));
            resident.get_entity().set_pos(beyond);
            world.save_live_entities().await?;
            resident.get_entity().entity_uuid
        };
        let [boat, pause, walker] =
            [0, 1, 2].map(|i: usize| live_entity(&world, uuids[i]).unwrap());
        let on_disk = async || -> Result<[usize; 2], Box<dyn std::error::Error>> {
            let (_image, crashed_server, crashed) = after_a_crash(&folder).await?;
            let records = [
                records_on_disk(&crashed, THERE, resident).await,
                records_on_disk(&crashed, HERE, uuids[2]).await
                    + records_on_disk(&crashed, THERE, uuids[2]).await,
            ];
            crashed_server.shutdown().await;
            Ok(records)
        };
        let before = on_disk().await?;

        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
        player.get_entity().set_pos(POS);
        assert!(
            boat.get_entity()
                .add_passenger(boat.clone(), player.clone())
        );
        visit_last(&world, &[&boat, &pause, &walker]);
        if early {
            walker.get_entity().set_pos(beyond);
        }
        let save = {
            let server = server.clone();
            hold_at(
                &pause,
                async move { server.save_all().await.unwrap() },
                || walker.get_entity().set_pos(beyond),
            )
        };
        save.await?;
        let after = on_disk().await?;
        autosave(&world).await;
        let after_autosave = on_disk().await?;
        server.shutdown().await;
        seen.push(((live, early), before, after, after_autosave));
    }
    assert!(
        seen.iter()
            .all(|(_, before, after, last)| [before, after, last] == [&[1, 1]; 3]),
        "((next chunk live, cow walks before the save), records [resident, walker] before, after \
         the player save, after the next autosave): {seen:?}"
    );
    Ok(())
}

/// The player leaves its boat after a player save, and the world saves before the next one.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_boat_that_left_the_player_file_has_one_copy_after_an_autosave() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let boat = board_boat(&world, &player);
    let (id, uuid) = (player.gameprofile.id, boat.get_entity().entity_uuid);
    server.save_all().await?;
    let riding = copies_after_a_crash(&folder, id, uuid).await?;
    boat.get_entity()
        .remove_passenger_on_disconnect(player.entity_id());
    autosave(&world).await;
    let autosaved = copies_after_a_crash(&folder, id, uuid).await?;
    server.save_all().await?;
    let saved = copies_after_a_crash(&folder, id, uuid).await?;
    server.shutdown().await;
    assert_eq!(
        [riding, autosaved, saved],
        [(1, 0), (0, 1), (0, 1)],
        "(file, chunk): riding, dismounted and autosaved, after the next player save"
    );
    Ok(())
}

/// A cow goes to another world during a save, before or after the save visited it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cow_that_changes_the_world_during_a_save_has_one_copy() -> TestResult {
    let mut seen = Vec::new();
    for visited_before in [true, false] {
        let (folder, server, world) = started(&[HERE]).await?;
        let other = server.create_world("arena".to_owned(), Dimension::OVERWORLD);
        load_test_chunks(&other, &[HERE]);
        other.level.wait_for_tasks().await;
        let cow = entity(&world, &EntityType::COW);
        let pause = entity(&world, &EntityType::PIG);
        assert!(world.spawn_entity(cow.clone()));
        assert!(world.spawn_entity(pause.clone()));
        let uuid = cow.get_entity().entity_uuid;
        world.save_live_entities().await?;
        if visited_before {
            visit_last(&world, &[&cow, &pause]);
        } else {
            visit_last(&world, &[&pause, &cow]);
        }
        let copies = async || {
            let mut copies = 0;
            for world in [&world, &other] {
                copies += copies_in(&world.level.get_entity_chunk(HERE).await, uuid);
            }
            copies
        };
        let save = hold_at(&pause, save_live(&world), || {
            cow.teleport(POS, None, None, other.clone());
        });
        save.await??;
        let live = (live_copies(&world, uuid), live_copies(&other, uuid));
        let during = copies().await;
        // One autosave covers both worlds.
        autosave(&world).await;
        seen.push((live, during, copies().await));
        server.shutdown().await;
        drop(folder);
    }
    assert_eq!(
        seen,
        [((0, 1), 1, 1); 2],
        "(live copies in both worlds, saved copies, saved copies after the next autosave)"
    );
    Ok(())
}

/// `Entity::transfer_to_world` marks the entity in its old world before the new one has it.
#[tokio::test]
async fn a_cow_on_its_way_to_another_world_is_saved() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let cow = entity(&world, &EntityType::COW);
    let uuid = cow.get_entity().entity_uuid;
    assert!(world.spawn_entity(cow.clone()));
    let reason = &cow.get_entity().removal_reason;
    reason.store(Some(RemovalReason::ChangedDimension));
    world.save_live_entities().await?;
    let copies = copies_in(&world.level.get_entity_chunk(HERE).await, uuid);
    reason.store(None);
    server.shutdown().await;
    assert_eq!(copies, 1);
    Ok(())
}

/// A chunk that is not live and holds the record of a live entity leaves the cache after the
/// unload of the entity and a save, and the entity lives once when the chunk is full.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_dormant_chunk_with_a_saved_live_entity_is_evicted_and_loads_again() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let cow = entity(&world, &EntityType::COW);
    let uuid = cow.get_entity().entity_uuid;
    assert!(world.spawn_entity(cow.clone()));
    cow.get_entity().set_pos(Vector3::new(24.5, 64.0, 8.5));
    world.save_live_entities().await?;
    let cached = || world.level.get_entity_chunk_sync(&THERE).is_some();
    let after_save = cached();
    // Without the unload of the entity the chunk stays.
    world.level.clean_entity_chunks([THERE]);
    let kept = cached();
    let chunks = world.entity_chunks_to_clean();
    world.remove_entities_in_chunks(&chunks).await;
    world.level.clean_entity_chunks(&chunks);
    let waits = cached();
    server.save_all().await?;
    world.level.clean_entity_chunks(&chunks);
    let evicted = !cached();
    let unloaded = live_copies(&world, uuid);
    let chunk = world.level.get_entity_chunk(THERE).await;
    assert!(world.activate_entity_chunk(&chunk).is_some());
    let live = live_copies(&world, uuid);
    world.save_live_entities().await?;
    world.save_live_entities().await?;
    let (_image, crashed_server, crashed) = after_a_crash(&folder).await?;
    let records = records_on_disk(&crashed, THERE, uuid).await;
    crashed_server.shutdown().await;
    server.shutdown().await;
    assert_eq!((after_save, kept, waits, evicted), (true, true, true, true));
    assert_eq!((unloaded, live, records), (0, 1, 1));
    Ok(())
}

/// The leave takes the boat while an earlier save, which found it without its player, still waits
/// for the disk.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leave_behind_an_unwritten_save_has_one_copy() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let boat = board_boat(&world, &player);
    let (id, uuid) = (player.gameprofile.id, boat.get_entity().entity_uuid);
    server.save_all().await?;

    boat.get_entity()
        .remove_passenger_on_disconnect(player.entity_id());
    let writes = server.saves.hold_writes().await;
    let save = tokio::spawn(save_live(&world));
    while !world.has_unwritten_snapshot() {
        tokio::task::yield_now().await;
    }
    server.saves.between_passes(|| {
        boat.get_entity()
            .add_passenger_silently(boat.clone(), player.clone());
    });
    let leave = {
        let (player, server) = (player.clone(), server.clone());
        tokio::spawn(async move {
            player.remove(true).await;
            player.save_on_disconnect(&server).await;
        })
    };
    while live_copies(&world, uuid) != 0 {
        tokio::task::yield_now().await;
    }
    drop(writes);
    save.await??;
    leave.await?;
    let copies = copies_after_a_crash(&folder, id, uuid).await?;
    server.save_all().await?;
    let saved = copies_after_a_crash(&folder, id, uuid).await?;
    server.shutdown().await;
    assert_eq!([copies, saved], [(0, 1), (1, 0)], "(file, chunk)");
    Ok(())
}

/// The boat of a joining player is live while its cow still joins: the player file holds both.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_during_the_load_of_a_ride_has_one_copy() -> TestResult {
    struct SaveOnCow(Mutex<Option<Uuid>>);
    impl EventRwHandler<EntitySpawnEvent> for SaveOnCow {
        fn handle<'a>(
            &'a self,
            server: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            let boat = (event.entity_type == EntityType::COW.id.to_string())
                .then(|| self.0.lock().unwrap().take())
                .flatten();
            let world = event.world.clone();
            Box::pin(async move {
                if let Some(boat) = boat {
                    assert_eq!(live_copies(&world, boat), 1);
                    server.save_all().await.unwrap();
                }
            })
        }
    }
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let boat = entity(&world, &EntityType::OAK_BOAT);
    toggle(&boat, &entity(&world, &EntityType::COW), false);
    let (id, uuid) = (player.gameprofile.id, boat.get_entity().entity_uuid);
    let data = data_with_ride(&player, &boat, uuid);
    NBTStorage::read_nbt_non_mut(player.as_ref(), &data);
    let handler = Arc::new(SaveOnCow(Mutex::new(Some(uuid))));
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(handler.clone(), EventPriority::Normal, None);
    world.announce_player_join(&player, &server).await;
    let copies = copies_after_a_crash(&folder, id, uuid).await?;
    let seated = player.get_entity().has_vehicle();
    server.shutdown().await;
    assert!(handler.0.lock().unwrap().is_none(), "no save ran");
    assert_eq!((copies, seated), ((1, 0), true));
    Ok(())
}

/// The `linear` format holds writes back for up to 30 s. The write of a ride waits for the disk.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_save_writes_the_chunk_of_the_ride_to_the_disk_with_linear() -> TestResult {
    let folder = tempfile::tempdir()?;
    let start = async |folder: &tempfile::TempDir| {
        test_support::server_with(folder, |config| {
            config.world.chunk = pumpkin_config::chunk::ChunkConfig::Linear;
        })
        .await
    };
    let server = start(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    load_test_chunks(&world, &[HERE]);
    world.level.wait_for_tasks().await;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let boat = board_boat(&world, &player);
    let (id, uuid) = (player.gameprofile.id, boat.get_entity().entity_uuid);
    let mut seen = Vec::new();
    for riding in [true, false, true] {
        if !riding {
            boat.get_entity()
                .remove_passenger_on_disconnect(player.entity_id());
        } else if !player.get_entity().has_vehicle() {
            boat.get_entity()
                .add_passenger_silently(boat.clone(), player.clone());
        }
        server.save_all().await?;
        let image = tempfile::tempdir()?;
        copy_files(folder.path(), image.path())?;
        let crashed = start(&image).await?;
        let crashed_world = crashed.get_world_from_dimension(&Dimension::OVERWORLD);
        let file = crashed.player_data_storage.load_data(&id)?;
        let in_file = file.as_ref().and_then(saved_ride).is_some();
        seen.push((in_file, records_on_disk(&crashed_world, HERE, uuid).await));
        crashed.shutdown().await;
    }
    server.shutdown().await;
    assert_eq!(seen, [(true, 0), (false, 1), (true, 0)], "(file, chunk)");
    Ok(())
}

/// Runs `serve` like a ticker does, on its own thread, until the flag is set. Returns the time of
/// each one.
pub(super) fn ticker(
    server: &Arc<Server>,
    stop: &Arc<std::sync::atomic::AtomicBool>,
) -> std::thread::JoinHandle<Vec<Duration>> {
    ticker_of(server, stop, |server| {
        server.simulation_pool.install(|| server.saves.serve());
    })
}

/// [`ticker`] with another tick.
fn ticker_of(
    server: &Arc<Server>,
    stop: &Arc<std::sync::atomic::AtomicBool>,
    tick: fn(&Arc<Server>),
) -> std::thread::JoinHandle<Vec<Duration>> {
    let (server, stop) = (server.clone(), stop.clone());
    let (started, ready) = std::sync::mpsc::channel();
    let ticker = std::thread::spawn(move || {
        let serves = server.saves.start_serving(server.simulation_pool.clone());
        started.send(()).unwrap();
        let mut pauses = Vec::new();
        while !stop.load(std::sync::atomic::Ordering::Acquire) {
            std::thread::sleep(Duration::from_millis(20));
            let start = Instant::now();
            tick(&server);
            pauses.push(start.elapsed());
        }
        drop(serves);
        pauses
    });
    ready.recv().unwrap();
    ticker
}

async fn leave(server: &Arc<Server>, player: &Arc<Player>) {
    player.remove(true).await;
    player.save_on_disconnect(server).await;
    server.remove_player(player);
}

/// The jobs of a leave and of a save run at the end of `Server::tick`, on the simulation pool, also
/// while the game is frozen.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_jobs_of_a_running_ticker_run_at_the_end_of_a_tick() -> TestResult {
    for frozen in [false, true] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
        let boat = board_boat(&world, &player);
        let cow = entity(&world, &EntityType::COW);
        assert!(world.spawn_entity(cow.clone()));
        let uuids = [&boat, &cow].map(|entity| entity.get_entity().entity_uuid);
        let id = player.gameprofile.id;
        server.tick_rate_manager.set_frozen(&server, frozen);
        let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
        let ticker = ticker_of(&server, &stop, |server| {
            let _runtime = server.runtime.enter();
            // As the ticker: the freeze takes effect here.
            server.tick_rate_manager.tick();
            server.tick();
        });
        let ticks = world.get_world_age();
        let on_pool = server
            .saves
            .at_tick_point(|parallel| {
                let thread = std::thread::current();
                let name = thread.name().unwrap_or_default();
                parallel && name.starts_with("Simulation")
            })
            .await?;
        leave(&server, &player).await;
        server.save_all().await?;
        let copies = [
            copies_after_a_crash(&folder, id, uuids[0]).await?,
            copies_after_a_crash(&folder, id, uuids[1]).await?,
        ];
        let ticked = world.get_world_age() > ticks;
        stop.store(true, std::sync::atomic::Ordering::Release);
        assert!(!ticker.join().unwrap().is_empty());
        server.shutdown().await;
        assert!(on_pool, "frozen: {frozen}");
        assert_eq!(ticked, !frozen, "the world ticked, frozen: {frozen}");
        assert_eq!(copies, [(1, 0), (0, 1)], "(file, chunk): boat, cow");
    }
    Ok(())
}

/// Two links that a save reads at different times can form a circle: each vehicle rides the other.
#[tokio::test]
async fn two_boats_that_ride_each_other_have_one_copy_each() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let boats = [(); 2].map(|()| entity(&world, &EntityType::OAK_BOAT));
    let cow = entity(&world, &EntityType::COW);
    for entity in boats.iter().chain([&cow]) {
        assert!(world.spawn_entity(entity.clone()));
    }
    let ride = |rider: &Arc<dyn EntityBase>, vehicle: &Arc<dyn EntityBase>| {
        rider
            .get_entity()
            .set_vehicle(Some(Arc::downgrade(vehicle)));
    };
    ride(&boats[0], &boats[1]);
    ride(&boats[1], &boats[0]);
    ride(&cow, &boats[1]);
    world.save_live_entities().await?;
    let chunk = world.level.get_entity_chunk(HERE).await;
    let copies = [&boats[0], &boats[1], &cow]
        .map(|entity| copies_in(&chunk, entity.get_entity().entity_uuid));
    for entity in boats.iter().chain([&cow]) {
        entity.get_entity().set_vehicle(None);
    }
    server.shutdown().await;
    assert_eq!(copies, [1, 1, 1]);
    Ok(())
}

/// A player leaves during a tick that takes longer than 3 s, and the tick still moves a stack of it.
/// The leave has the state of the end of the tick. Until then the account cannot join again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leave_waits_for_a_late_tick() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let uuid = board_boat(&world, &player).get_entity().entity_uuid;
    let id = player.gameprofile.id;
    player
        .inventory()
        .set_stack(0, ItemStack::new(5, &Item::DIAMOND));
    player
        .inventory()
        .set_stack(1, ItemStack::new(5, &Item::EMERALD));
    server.save_all().await?;
    let online = server.online_profiles.claim(id).ok_or("no claim")?;
    let (end, ends) = std::sync::mpsc::channel::<()>();
    let (started, ready) = std::sync::mpsc::channel();
    let ticker = {
        let (server, player) = (server.clone(), player.clone());
        std::thread::spawn(move || {
            let _serves = server.saves.start_serving(server.simulation_pool.clone());
            let tick = server.saves.tick();
            started.send(()).unwrap();
            let _ = ends.recv();
            let taken = player.inventory().remove_stack(0).item_count;
            server.saves.serve();
            drop(tick);
            taken
        })
    };
    ready.recv()?;
    let leaving = {
        let (server, player) = (server.clone(), player.clone());
        tokio::spawn(async move {
            leave(&server, &player).await;
            drop(online);
        })
    };
    tokio::time::sleep(Duration::from_millis(3500)).await;
    let waits = !leaving.is_finished();
    let (client, profile) = (player.client.clone(), player.gameprofile.clone());
    let joined = server.add_player(client, profile, None).is_some();
    drop(end);
    leaving.await?;
    let taken = ticker.join().unwrap();
    // The state of the leave has it.
    let taken_later = player.inventory().remove_stack(1).item_count;
    server.save_all().await?;
    let copies = copies_after_a_crash(&folder, id, uuid).await?;
    let file = server
        .player_data_storage
        .load_data(&id)?
        .ok_or("no file")?;
    server.shutdown().await;
    assert_eq!(
        (waits, joined),
        (true, false),
        "(waits, joined) in the tick"
    );
    assert_eq!(copies, (1, 0), "(file, chunk)");
    let file = format!("{file:?}");
    assert!(!file.contains("diamond"), "{taken} taken");
    assert!(taken_later == 0 && file.contains("emerald"));
    Ok(())
}

/// A handler inside a tick ends the session of a player: the tick cannot wait for its own end. The
/// state of the player waits all the same, and the next save has it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leave_inside_a_tick_is_in_the_next_save() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Leaver")?;
    let id = player.gameprofile.id;
    server.save_all().await?;
    player.get_entity().set_pos(POS);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let _runtime = server.runtime.enter();
            let _serves = server.saves.start_serving(server.simulation_pool.clone());
            let tick = server.saves.tick();
            server.runtime.block_on(leave(&server, &player));
            assert!(!server.saves.has_waiting_job());
            server.saves.serve();
            drop(tick);
        });
    });
    server.save_all().await?;
    let copies = copies_after_a_crash(&folder, id, Uuid::nil()).await?;
    let file = server
        .player_data_storage
        .load_data(&id)?
        .ok_or("no file")?;
    server.shutdown().await;
    let x = file
        .get_list("Pos")
        .and_then(|pos| pos.first()?.extract_double());
    assert_eq!((copies, x), ((0, 0), Some(POS.x)));
    Ok(())
}

#[derive(Default)]
struct Guest {
    handler: Option<u64>,
    gave_way: std::sync::atomic::AtomicUsize,
}

impl GuestCall for Guest {
    fn defer(&self, _label: &str, _run: Box<dyn FnOnce() + Send>) {}

    fn plugin(&self) -> &'static str {
        "guest"
    }

    fn give_way(&self) {
        self.gave_way
            .fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    }

    fn handler(&self) -> Option<u64> {
        self.handler
    }
}

/// A command that waits for a plugin holds the next tick back. So a leave or an unload that this
/// plugin starts on another thread, as a Wasm guest does, does not wait for the end of a tick.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leave_of_a_plugin_during_a_command_does_not_wait_for_the_tick() -> TestResult {
    let (_folder, server, _world) = started(&[HERE]).await?;
    let left_waiting = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let _serves = server.saves.start_serving(server.simulation_pool.clone());
                std::thread::scope(|scope| {
                    scope.spawn(|| {
                        server.run_alone_blocking(|| {
                            let _wait = PluginWait::start();
                            let saves = server.saves.clone();
                            let guest = Arc::new(Guest {
                                handler: waiting_handler(),
                                ..Guest::default()
                            });
                            let save = Box::pin(async move { saves.at_tick_point(|_| ()).await });
                            let save = InGuestCall::new(guest, save);
                            server.runtime.block_on(server.runtime.spawn(save))
                        })
                    });
                });
                server.saves.has_waiting_job()
            })
            .join()
            .unwrap()
    });
    server.shutdown().await;
    assert!(!left_waiting, "the job waited for a tick");
    Ok(())
}

/// A world that closes does not tick, so its last snapshot is its last state. After a failed close it
/// ticks on.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_closing_world_does_not_tick() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let ages = tokio::task::spawn_blocking({
        let (server, world) = (server.clone(), world.clone());
        move || {
            let tick = || {
                let before = world.get_world_age();
                server.tick();
                world.get_world_age() - before
            };
            let open = tick();
            server.runtime.block_on(world.prepare_to_close());
            let closing = tick();
            world.stay_open();
            [open, closing, tick()]
        }
    })
    .await?;
    server.shutdown().await;
    assert_eq!(ages, [1, 0, 1], "ticks [open, closing, open again]");
    Ok(())
}

/// The handler of one plugin can move an item in two steps. So a leave or an unload that does not
/// come from this handler waits for the end of the tick. A guest lets the other guests run
/// meanwhile: the tick can wait for one of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leave_of_another_plugin_waits_while_the_tick_waits_for_a_handler() -> TestResult {
    let (_folder, server, _world) = started(&[HERE]).await?;
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ticker = ticker_of(&server, &stop, |server| {
        server.run_alone_blocking(|| server.saves.serve());
    });
    let leave = || {
        let saves = server.saves.clone();
        Box::pin(async move {
            let start = Instant::now();
            saves.at_tick_point(|_| ()).await.unwrap();
            start.elapsed()
        })
    };
    let guest = Arc::new(Guest::default());
    let (runs, command) = std::sync::mpsc::channel();
    let leaves = std::thread::scope(|scope| {
        scope.spawn(|| {
            server.run_alone_blocking(|| {
                runs.send(()).unwrap();
                std::thread::sleep(PAUSE);
                let _wait = PluginWait::start();
                std::thread::sleep(PAUSE);
            });
        });
        command.recv().unwrap();
        let of_guest = InGuestCall::new(guest.clone(), leave());
        [
            server.runtime.spawn(of_guest),
            server.runtime.spawn(leave()),
        ]
    });
    let mut times = Vec::new();
    for leave in leaves {
        times.push(leave.await?);
    }
    stop.store(true, std::sync::atomic::Ordering::Release);
    ticker.join().unwrap();
    server.shutdown().await;
    assert!(times.iter().all(|time| *time > PAUSE), "{times:?}");
    assert_eq!(guest.gave_way.load(std::sync::atomic::Ordering::Relaxed), 1);
    Ok(())
}

/// A tick that is later than the wait of a leave. A save never runs beside it: it waits in the queue,
/// and the end of the tick takes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_waits_for_a_late_tick() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let cow = entity(&world, &EntityType::COW);
    assert!(world.spawn_entity(cow.clone()));
    let (late, is_late) = tokio::sync::oneshot::channel();
    let ticker = {
        let server = server.clone();
        std::thread::spawn(move || {
            let serves = server.saves.start_serving(server.simulation_pool.clone());
            std::thread::sleep(Duration::from_millis(3500));
            late.send(()).unwrap();
            let start = Instant::now();
            while !server.saves.has_waiting_job() && start.elapsed() < Duration::from_secs(30) {
                std::thread::sleep(Duration::from_millis(1));
            }
            std::thread::sleep(PAUSE);
            let before = (server.saves.has_waiting_job(), server.saves.queued_writes());
            server.saves.serve();
            drop(serves);
            before
        })
    };
    is_late.await?;
    let saved = server.save_all().await;
    let before = ticker.join().unwrap();
    let copies = copies_after_a_crash(&folder, Uuid::nil(), cow.get_entity().entity_uuid).await?;
    server.shutdown().await;
    assert_eq!(
        before,
        (true, 0),
        "(waits, writes) before the end of the tick"
    );
    saved?;
    assert_eq!(copies, (0, 1), "(file, chunk)");
    Ok(())
}

/// A plugin handler that saves the server is part of the tick, so it cannot wait for its end: it gets
/// an error, and the save runs after the tick. What waits when the ticker stops runs then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_inside_the_tick_and_a_job_at_the_stop_of_the_ticker_run() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let cow = entity(&world, &EntityType::COW);
    assert!(world.spawn_entity(cow.clone()));
    let saves =
        |server: &Arc<Server>| (server.saves.has_waiting_job(), server.saves.queued_writes());
    let writes = server.saves.hold_writes().await;
    let (saved, inside, after, waited, job) = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let serves = server.saves.start_serving(server.simulation_pool.clone());
                let (saved, inside) = server.simulation_pool.install(|| {
                    let saved = server.runtime.block_on(server.save_all());
                    let inside = saves(&server);
                    server.saves.serve();
                    (saved, inside)
                });
                let after = saves(&server);
                let job = {
                    let saves = server.saves.clone();
                    server
                        .runtime
                        .spawn(async move { saves.at_tick_point(|_| ()).await })
                };
                std::thread::sleep(PAUSE);
                let waited = !job.is_finished();
                drop(serves);
                (saved, inside, after, waited, server.runtime.block_on(job))
            })
            .join()
            .unwrap()
    });
    drop(writes);
    server.save_all().await?;
    let copies = copies_after_a_crash(&folder, Uuid::nil(), cow.get_entity().entity_uuid).await?;
    server.shutdown().await;
    assert!(saved.is_err_and(|err| err.contains("end of the tick")));
    assert_eq!((inside, after), ((true, 0), (false, 1)), "(waits, writes)");
    assert!(waited, "the job did not wait for the tick");
    job??;
    assert_eq!(copies, (0, 1));
    Ok(())
}

/// Two saves wait for the disk. The file holds what the second one read.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn two_waiting_saves_of_a_player_are_written_in_their_order() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let boat = board_boat(&world, &player);
    let (id, uuid) = (player.gameprofile.id, boat.get_entity().entity_uuid);
    let writes = server.saves.hold_writes().await;
    let mut saves = Vec::new();
    for riding in [true, false] {
        if !riding {
            boat.get_entity()
                .remove_passenger_on_disconnect(player.entity_id());
        }
        saves.push(start_save(&server));
        wait_for_snapshots(&server, saves.len()).await;
    }
    drop(writes);
    for save in saves {
        save.await??;
    }
    let copies = copies_after_a_crash(&folder, id, uuid).await?;
    server.shutdown().await;
    assert_eq!(copies, (0, 1), "(file, chunk)");
    Ok(())
}

/// Three riders leave and nothing is written. The file of the last one does not write at the next
/// save, so its state goes to the second place with its boat. The save after that writes the file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn riders_that_leave_together_have_one_copy_each() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let cow = entity(&world, &EntityType::COW);
    assert!(world.spawn_entity(cow.clone()));
    let mut riders = Vec::new();
    for name in ["First", "Second", "Third"] {
        let (player, peer) = test_support::java_sound_recipient(&server, &world, name)?;
        let boat = board_boat(&world, &player).get_entity().entity_uuid;
        riders.push((player, boat, peer));
    }
    let blocked = riders[2].0.gameprofile.id;
    // A join reads the file, so the server knows its content.
    assert!(server.player_data_storage.load_data(&blocked)?.is_none());
    let path = server.player_data_storage.data_path();
    let in_the_way = [format!("{blocked}.dat"), format!("{blocked}.dat_old")];
    for name in &in_the_way {
        // No file replaces a directory with content.
        std::fs::create_dir_all(path.join(name).join("in_the_way"))?;
    }

    let writes = server.saves.hold_writes().await;
    let leaves: Vec<_> = riders
        .iter()
        .map(|(player, ..)| {
            let (player, server) = (player.clone(), server.clone());
            tokio::spawn(async move { leave(&server, &player).await })
        })
        .collect();
    for leave in leaves {
        leave.await?;
    }
    let queued = server.saves.queued_writes();
    drop(writes);
    let live: Vec<_> = riders
        .iter()
        .map(|(_, boat, _)| live_copies(&world, *boat))
        .collect();
    let copies = async || {
        crashed(&folder, async |server: Arc<Server>, world: Arc<World>| {
            let mut copies = Vec::new();
            for (player, boat, _) in &riders {
                let file = server.player_data_storage.load_data(&player.gameprofile.id);
                let in_file = file
                    .ok()
                    .flatten()
                    .is_some_and(|data| saved_ride(&data).is_some_and(|ride| holds(ride, *boat)));
                copies.push((in_file, records_on_disk(&world, HERE, *boat).await));
            }
            let cows = records_on_disk(&world, HERE, cow.get_entity().entity_uuid).await;
            Ok((copies, cows))
        })
        .await
    };
    let before = copies().await?;
    let failed = server.save_all().await;
    for name in &in_the_way {
        std::fs::remove_dir_all(path.join(name))?;
    }
    let first = copies().await?;
    server.save_all().await?;
    let second = copies().await?;
    server.shutdown().await;
    assert_eq!((queued, live), (0, vec![0; 3]), "writes, live boats");
    assert_eq!(before, (vec![(false, 0); 3], 0), "(file, chunk), cows");
    assert!(failed.is_err());
    let saved = (vec![(true, 0); 3], 1);
    assert_eq!((&first, &second), (&saved, &saved));
    Ok(())
}

/// Why the file of a player does not write.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
enum Fault {
    /// The code of a mod panics in the write of the player.
    Mod,
    /// A folder is in the place of the file. The second place is free.
    File,
    /// The disk takes no file of a player.
    Disk,
}

/// The boat of a player went to the next chunk and its mod cannot write the player. The next chunk
/// takes the boat, and keeps its own cow. When the file does not write, the second place has the boat.
/// When the disk takes no player at all, every file stays as it was.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_ride_that_no_player_file_holds_goes_to_the_chunk_where_it_is() -> TestResult {
    for fault in [Fault::Mod, Fault::File, Fault::Disk] {
        failed_player_file(fault, false).await?;
    }
    Ok(())
}

/// The same with an earlier save of the boat, from its first chunk, that still waits for the disk.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ride_that_two_waiting_saves_cannot_write_goes_to_the_chunk_where_it_is() -> TestResult {
    for fault in [Fault::Mod, Fault::File, Fault::Disk] {
        failed_player_file(fault, true).await?;
    }
    Ok(())
}

async fn failed_player_file(fault: Fault, earlier_save: bool) -> TestResult {
    let beyond = Vector3::new(24.5, 64.0, 8.5);
    let (folder, server, world) = started(&[HERE, THERE]).await?;
    let saved = [&EntityType::OAK_BOAT, &EntityType::COW].map(|kind| entity(&world, kind));
    for entity in &saved {
        assert!(world.spawn_entity(entity.clone()));
    }
    saved[1].get_entity().set_pos(beyond);
    let uuids = [0, 1].map(|i: usize| saved[i].get_entity().entity_uuid);
    server.save_all().await?;
    server.shutdown().await;

    let (folder, server, world) = after_a_crash(&folder).await?;
    load_test_chunks(&world, &[HERE]);
    world.level.wait_for_tasks().await;
    let next = world.level.get_entity_chunk(THERE).await;
    assert!(world.activate_entity_chunk(&next).is_some());
    let boat = live_entity(&world, uuids[0]).ok_or("no boat")?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    player.get_entity().set_pos(POS);
    assert!(
        boat.get_entity()
            .add_passenger(boat.clone(), player.clone())
    );
    let id = player.gameprofile.id;
    // A join reads the file, so the server knows its content.
    assert!(server.player_data_storage.load_data(&id)?.is_none());
    let path = server.player_data_storage.data_path().to_path_buf();
    let in_the_way = path.join(format!("{id}.dat"));
    match fault {
        Fault::Mod => fault_tests::break_entity(Some(id)),
        Fault::File => std::fs::create_dir_all(in_the_way.join("in_the_way"))?,
        Fault::Disk => {
            let _ = std::fs::remove_dir_all(&path);
            std::fs::write(&path, b"")?;
        }
    }
    let writes = server.saves.hold_writes().await;
    let mut saves = Vec::new();
    if earlier_save {
        saves.push(start_save(&server));
        wait_for_snapshots(&server, 1).await;
    }
    boat.get_entity().set_pos(beyond);
    saves.push(start_save(&server));
    wait_for_snapshots(&server, saves.len()).await;
    drop(writes);
    for save in saves {
        assert!(save.await?.is_err());
    }
    fault_tests::break_entity(None);
    if fault == Fault::File {
        std::fs::remove_dir_all(&in_the_way)?;
    }
    let (_image, crashed_server, crashed) = after_a_crash(&folder).await?;
    let mut records = Vec::new();
    for (chunk, uuid) in [(HERE, uuids[0]), (THERE, uuids[0]), (THERE, uuids[1])] {
        records.push(records_on_disk(&crashed, chunk, uuid).await);
    }
    let file = crashed_server
        .player_data_storage
        .load_data(&id)
        .ok()
        .flatten();
    let in_file =
        file.is_some_and(|data| saved_ride(&data).is_some_and(|ride| holds(ride, uuids[0])));
    crashed_server.shutdown().await;
    server.shutdown().await;
    let expected = match fault {
        Fault::Mod => (false, [0, 1, 1]),
        Fault::File => (true, [0, 0, 1]),
        Fault::Disk => (false, [1, 0, 1]),
    };
    assert_eq!(
        (in_file, records),
        (expected.0, expected.1.to_vec()),
        "{fault:?}: boat in the file, boat here, boat there, cow there"
    );
    Ok(())
}

/// The stored entities of a chunk do not load. The live ones that unload there stay in the world
/// until they do, and the chunk holds both then.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn entities_stay_live_while_the_stored_ones_of_their_chunk_do_not_load() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let beyond = Vector3::new(24.5, 64.0, 8.5);
    let (folder, server, world) = started(&[HERE]).await?;
    let stored = entity(&world, &EntityType::COW);
    assert!(world.spawn_entity(stored.clone()));
    stored.get_entity().set_pos(beyond);
    server.save_all().await?;
    server.shutdown().await;

    let (folder, server, world) = after_a_crash(&folder).await?;
    let region = world.level.level_folder.entities_folder.join("r.0.0.mca");
    let mode = std::fs::metadata(&region)?.permissions();
    std::fs::set_permissions(&region, std::fs::Permissions::from_mode(0o000))?;
    if std::fs::read(&region).is_ok() {
        // No mode stops root.
        return Ok(());
    }
    load_test_chunks(&world, &[HERE]);
    world.level.wait_for_tasks().await;
    let live = entity(&world, &EntityType::PIG);
    assert!(world.spawn_entity(live.clone()));
    live.get_entity().set_pos(beyond);
    let uuids = [&stored, &live].map(|entity| entity.get_entity().entity_uuid);
    let unload = async || {
        world.save_live_entities().await?;
        let chunks = world.entity_chunks_to_clean();
        world.remove_entities_in_chunks(&chunks).await;
        world.level.clean_entity_chunks(&chunks);
        world.level.wait_for_tasks().await;
        let waiting = world.refused_entity_saves().len();
        Ok::<_, String>((live_copies(&world, uuids[1]), waiting))
    };
    let refused = [unload().await?, unload().await?];
    std::fs::set_permissions(&region, mode)?;
    let unloaded = unload().await?;
    server.save_all().await?;
    let (_image, crashed_server, crashed) = after_a_crash(&folder).await?;
    let mut records = Vec::new();
    for uuid in uuids {
        records.push(records_on_disk(&crashed, THERE, uuid).await);
    }
    crashed_server.shutdown().await;
    server.shutdown().await;
    assert_eq!(refused, [(1, 1); 2], "(live, chunks that wait)");
    assert_eq!(unloaded, (0, 0));
    assert_eq!(records, [1, 1], "stored cow, live pig");
    Ok(())
}

/// Waits for this many snapshots in the queue of the held writer.
async fn wait_for_snapshots(server: &Arc<Server>, count: usize) {
    while server.saves.queued_writes() < count {
        tokio::task::yield_now().await;
    }
}

/// No player file takes a boat with two players. The unload of its chunk leaves it in the world,
/// and takes the cow. The next save writes both into the chunk.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_boat_with_two_players_stays_live_when_its_chunk_unloads() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (first, _first_peer) = test_support::java_sound_recipient(&server, &world, "First")?;
    let (second, _second_peer) = test_support::java_sound_recipient(&server, &world, "Second")?;
    let boat = board_boat(&world, &first);
    boat.get_entity()
        .add_passenger_silently(boat.clone(), second.clone());
    let cow = entity(&world, &EntityType::COW);
    assert!(world.spawn_entity(cow.clone()));
    let chunks = std::iter::once(HERE).collect();
    let unloaded = server.saves.unload(&world, chunks).await;
    let live = [&boat, &cow].map(|entity| live_copies(&world, entity.get_entity().entity_uuid));
    let chunk = world.level.get_entity_chunk(HERE).await;
    let uuids = [&boat, &cow].map(|entity| entity.get_entity().entity_uuid);
    let records = uuids.map(|uuid| copies_in(&chunk, uuid));
    server.save_all().await?;
    let (_image, crashed_server, crashed) = after_a_crash(&folder).await?;
    let mut on_disk = Vec::new();
    for uuid in uuids {
        on_disk.push(records_on_disk(&crashed, HERE, uuid).await);
    }
    crashed_server.shutdown().await;
    server.shutdown().await;
    assert_eq!((live, unloaded.len()), ([1, 0], 1), "boat, cow");
    assert_eq!((records, on_disk), ([0, 1], vec![1, 1]), "boat, cow");
    Ok(())
}
