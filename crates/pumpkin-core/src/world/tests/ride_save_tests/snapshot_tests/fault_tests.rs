//! Handlers that save, mods that fail and a disk that fails, while the snapshot of a save is taken
//! or written.

use super::*;
use crate::block::entities::BlockEntity;
use crate::entity::Entity;
use crate::plugin::api::events::Payload;
use crate::plugin::api::events::entity::entity_teleport::EntityTeleportEvent;
use crate::plugin::api::events::player::tracking::PlayerEventStartTracking;
use crate::plugin::attachments::{ATTACHMENT_HOOKS, AttachmentHooks, Attachments};
use crate::world::raid::Raid;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::java::client::play::CCustomPayload;
use pumpkin_util::difficulty::Difficulty;
use pumpkin_util::math::position::BlockPos;
use std::sync::PoisonError;
use std::sync::atomic::{AtomicUsize, Ordering::SeqCst};

/// Saves the server when the first event comes.
struct SaveOnEvent(AtomicUsize);

impl<E: Payload + 'static> EventRwHandler<E> for SaveOnEvent {
    fn handle<'a>(&'a self, server: &'a Arc<Server>, _event: &'a mut E) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.0.fetch_add(1, SeqCst) == 0 {
                server.save_all().await.unwrap();
            }
        })
    }
}

fn save_on<E: Payload + 'static>(server: &Arc<Server>) -> Arc<SaveOnEvent> {
    let handler = Arc::new(SaveOnEvent(AtomicUsize::new(0)));
    server
        .plugin_manager
        .register_blocking::<E, _>(handler.clone(), EventPriority::Normal, None);
    handler
}

/// A player that sees the chunk `HERE` of `world`.
fn viewer(
    server: &Arc<Server>,
    world: &Arc<World>,
) -> Result<(Arc<Player>, tokio::io::DuplexStream), Box<dyn std::error::Error>> {
    let (player, peer) = test_support::java_sound_recipient(server, world, "Viewer")?;
    player.get_entity().set_pos(POS);
    player
        .watched_section
        .store(pumpkin_world::cylindrical_chunk_iterator::Cylindrical::new(
            HERE,
            std::num::NonZeroU8::new(8).ok_or("no view distance")?,
        ));
    player
        .chunk_sender
        .lock()
        .unwrap()
        .mark_sent_out_of_band(HERE);
    Ok((player, peer))
}

/// The entity whose attachment a mod cannot write.
static BROKEN: Mutex<Option<Uuid>> = Mutex::new(None);

pub(super) type OnWrite = Box<dyn FnMut(&Entity) + Send>;

/// What a mod does while an entity is written.
static ON_WRITE: Mutex<Option<OnWrite>> = Mutex::new(None);

/// The address of the world whose attachments panic, and whether they do it in the tick.
static BROKEN_LEVEL: Mutex<Option<(usize, bool)>> = Mutex::new(None);

pub(super) fn on_write(action: Option<OnWrite>) {
    let _ = ATTACHMENT_HOOKS.set(&BrokenMod);
    *ON_WRITE.lock().unwrap() = action;
}

pub(super) fn break_entity(uuid: Option<Uuid>) {
    let _ = ATTACHMENT_HOOKS.set(&BrokenMod);
    *BROKEN.lock().unwrap_or_else(PoisonError::into_inner) = uuid;
}

struct BrokenMod;

impl AttachmentHooks for BrokenMod {
    fn write_entity(&self, entity: &Entity, _nbt: &mut NbtCompound) {
        let broken = *BROKEN.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(broken != Some(entity.entity_uuid), "the mod is broken");
        if let Some(action) = &mut *ON_WRITE.lock().unwrap() {
            action(entity);
        }
    }
    fn read_entity(&self, _: &Entity, _: &NbtCompound) {}
    fn write_block_entity(&self, _: &World, _: &Arc<dyn BlockEntity>, _: &mut NbtCompound) {}
    fn read_block_entity(&self, _: &World, _: &Arc<dyn BlockEntity>, _: &NbtCompound) {}
    fn readable_block_entity(&self, _: &dyn BlockEntity, _: &NbtCompound) -> Option<NbtCompound> {
        None
    }
    fn load_level(&self, _: &World) {}
    fn save_level(&self, world: &World) -> Option<crate::world::snapshot::SaveJob> {
        let broken = *BROKEN_LEVEL.lock().unwrap_or_else(PoisonError::into_inner);
        let (_, in_tick) = broken.filter(|(key, _)| *key == std::ptr::from_ref(world) as usize)?;
        assert!(!in_tick, "the mod is broken");
        Some(Box::new(|| panic!("the mod is broken")))
    }
    fn clone_player(&self, _: &Player, _: bool, _: bool) -> Attachments {
        Attachments::default()
    }
    fn copy_on_conversion(&self, _: &Entity, _: &Entity) {}
    fn sync_player(&self, _: &Arc<Player>) {}
    fn sync_level(&self, _: &World, _: &Arc<Player>) {}
    fn sync_entity(
        &self,
        _: &Entity,
        _: &Arc<Player>,
        queue: &mut dyn FnMut(Option<CCustomPayload<'_>>),
    ) {
        queue(None);
    }
    fn sync_chunks(&self, _: &World, _: &[Vector2<i32>], _: &Arc<Player>) {}
    fn flush_block_entities(&self, _: &World) {}
}

/// Runs `f` on its own thread and returns whether it ended in 10 s.
fn ends(f: impl FnOnce() + Send + 'static) -> bool {
    let (done, ended) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        f();
        let _ = done.send(());
    });
    // Some handlers start a second server on a copy, which takes over 10 s on a slow machine.
    ended.recv_timeout(Duration::from_secs(60)).is_ok()
}

/// The new world tells the players that see the entity, while the entity is in both lists.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_handler_that_saves_when_an_entity_comes_from_another_world_ends() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let other = server.create_world("arena".to_owned(), Dimension::OVERWORLD);
    load_test_chunks(&other, &[HERE]);
    other.level.wait_for_tasks().await;
    let cow = entity(&world, &EntityType::COW);
    assert!(world.spawn_entity(cow.clone()));
    let (_player, _peer) = viewer(&server, &other)?;
    let handler = save_on::<PlayerEventStartTracking>(&server);
    let ended = ends(move || {
        cow.teleport(POS, None, None, other);
    });
    assert!(handler.0.load(SeqCst) > 0, "no tracking event");
    assert!(ended, "the teleport hangs in the save of the handler");
    server.shutdown().await;
    Ok(())
}

/// The activation of a chunk holds the data lock of the chunk while its entities join.
async fn a_chunk_goes_live_with_a_handler<E: Payload + 'static>() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let cow = entity(&world, &EntityType::COW);
    assert!(world.spawn_entity(cow.clone()));
    server.save_all().await?;
    server.shutdown().await;
    let (_folder, server, world) = after_a_crash(&folder).await?;
    let (_player, _peer) = viewer(&server, &world)?;
    let handler = save_on::<E>(&server);
    let chunk = world.level.get_entity_chunk(HERE).await;
    let ended = {
        let world = world.clone();
        ends(move || {
            world.activate_entity_chunk(&chunk);
        })
    };
    assert!(handler.0.load(SeqCst) > 0, "no event");
    assert!(ended, "the activation hangs in the save of the handler");
    assert_eq!(live_copies(&world, cow.get_entity().entity_uuid), 1);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_handler_that_saves_when_a_chunk_goes_live_ends() -> TestResult {
    a_chunk_goes_live_with_a_handler::<PlayerEventStartTracking>().await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_handler_that_saves_when_a_saved_entity_is_built_ends() -> TestResult {
    use crate::plugin::api::events::level::EntityEventEntityConstructing;
    a_chunk_goes_live_with_a_handler::<EntityEventEntityConstructing>().await
}

/// The tick of the raids takes them out of the world and holds a lock that the save needs.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_handler_that_saves_when_a_raid_wave_spawns_ends() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let chunk = world.level.get_entity_chunk(HERE).await;
    world.activate_entity_chunk(&chunk);
    let mut raid = Raid::new(1, BlockPos::new(8, 64, 8), Difficulty::Normal);
    raid.raid_cooldown_ticks = 0;
    raid.wave_spawn_pos = Some(BlockPos::new(8, 64, 8));
    world.lock_raids().raid_map.insert(1, raid);
    let handler = save_on::<EntitySpawnEvent>(&server);
    let ended = {
        let world = world.clone();
        ends(move || world.tick_raids())
    };
    assert!(handler.0.load(SeqCst) > 0, "no wave");
    assert!(ended, "the raid hangs in the save of the handler");
    let spawned = world.entities.load().len();
    let (raiders, health, full, leader) = {
        let raids = world.lock_raids();
        let raid = raids.get(1).ok_or("the raid is gone")?;
        let raiders = raid.get_total_raiders_alive();
        let full = (raid.bossbar.health - 1.0).abs() < f32::EPSILON;
        (
            raiders,
            raid.total_health,
            full,
            raid.get_leader(1).is_some(),
        )
    };
    server.shutdown().await;
    assert!(raiders > 0 && raiders == spawned, "{raiders} of {spawned}");
    assert!(health > 0.0 && full && leader);
    Ok(())
}

/// A mod panics for the boat of a player that leaves, or for a cow in the chunk of the boat. The
/// boat, which the chunk held at the last save, is not lost.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ride_survives_a_mod_that_panics_during_the_leave() -> TestResult {
    let mut seen = Vec::new();
    for boat_breaks in [false, true] {
        let (folder, server, world) = started(&[HERE]).await?;
        let boat = entity(&world, &EntityType::OAK_BOAT);
        let cow = entity(&world, &EntityType::COW);
        assert!(world.spawn_entity(boat.clone()));
        assert!(world.spawn_entity(cow.clone()));
        world.save_live_entities().await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
        player.get_entity().set_pos(POS);
        assert!(
            boat.get_entity()
                .add_passenger(boat.clone(), player.clone())
        );
        let id = player.gameprofile.id;
        let [boat, cow] = [&boat, &cow].map(|entity| entity.get_entity().entity_uuid);
        break_entity(Some(if boat_breaks { boat } else { cow }));
        leave(&server, &player).await;
        world.save().await?;
        let live = live_copies(&world, boat);
        let after_leave = [
            copies_after_a_crash(&folder, id, boat).await?,
            copies_after_a_crash(&folder, id, cow).await?,
        ];
        // The mod works again.
        break_entity(None);
        autosave(&world).await;
        let after_autosave = [
            copies_after_a_crash(&folder, id, boat).await?,
            copies_after_a_crash(&folder, id, cow).await?,
        ];
        server.shutdown().await;
        seen.push((live, after_leave, after_autosave));
    }
    assert_eq!(
        seen,
        [
            (0, [(1, 0), (0, 1)], [(1, 0), (0, 1)]),
            (1, [(0, 1), (0, 1)], [(0, 1), (0, 1)])
        ],
        "live boats after the leave, then (file, chunk) of [boat, cow] after the leave and after \
         the next autosave: the cow breaks, the boat breaks"
    );
    Ok(())
}

/// The record of a cow that unloads is in the snapshot, so nothing else can remove the cow, as
/// vanilla `Entity.setRemoved` with `UNLOADED_TO_CHUNK` in the same step.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cow_that_dies_while_its_unload_waits_does_not_come_back() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let cow = entity(&world, &EntityType::COW);
    let uuid = cow.get_entity().entity_uuid;
    assert!(world.spawn_entity(cow.clone()));
    let writes = server.saves.hold_writes().await;
    let unload = {
        let (server, world) = (server.clone(), world.clone());
        tokio::spawn(async move {
            let chunks = std::iter::once(HERE).collect();
            server.saves.unload(&world, chunks).await.len()
        })
    };
    while live_copies(&world, uuid) != 0 {
        tokio::task::yield_now().await;
    }
    // A mob whose target it is, or a plugin that holds it.
    let removed = world.discard_entity(cow.as_ref());
    drop(writes);
    let unloaded = unload.await?;
    let records = copies_in(&world.level.get_entity_chunk(HERE).await, uuid);
    server.shutdown().await;
    assert_eq!((removed, records, unloaded), (false, 1, 1));
    Ok(())
}

/// `NeoForge` `EntityStorage.storeEntities` catches the error of one entity and stores the others.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_entity_that_a_mod_cannot_write_does_not_stop_the_save_of_the_others() -> TestResult {
    let (folder, server, world) = started(&[HERE, THERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Walker")?;
    let cow = entity(&world, &EntityType::COW);
    let pig = entity(&world, &EntityType::PIG);
    assert!(world.spawn_entity(cow.clone()));
    assert!(world.spawn_entity(pig.clone()));
    pig.get_entity().set_pos(Vector3::new(24.5, 64.0, 8.5));
    let uuid = pig.get_entity().entity_uuid;
    break_entity(Some(cow.get_entity().entity_uuid));
    let saved = server.save_all().await;
    let file = server
        .player_data_storage
        .data_path()
        .join(format!("{}.dat", player.gameprofile.id))
        .exists();
    server.shutdown().await;
    break_entity(None);
    let (_image, crashed_server, crashed) = after_a_crash(&folder).await?;
    let pigs = records_on_disk(&crashed, THERE, uuid).await;
    crashed_server.shutdown().await;
    assert!(
        file && pigs == 1,
        "player file written: {file}, pigs in the other chunk: {pigs}, /save-all: {saved:?}"
    );
    Ok(())
}

/// The world starts with a cow in its file, whose mod breaks. The save of the chunk, the walk of
/// the cow to the next chunk and the unload of both keep the last record and the live cow.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_entity_that_a_mod_cannot_write_keeps_its_last_record() -> TestResult {
    let (folder, server, world) = started(&[HERE, THERE]).await?;
    let cow = entity(&world, &EntityType::COW);
    let uuid = cow.get_entity().entity_uuid;
    assert!(world.spawn_entity(cow.clone()));
    server.save_all().await?;
    server.shutdown().await;

    let (folder, server, world) = after_a_crash(&folder).await?;
    load_test_chunks(&world, &[HERE, THERE]);
    let chunk = world.level.get_entity_chunk(HERE).await;
    world.activate_entity_chunk(&chunk);
    let next = world.level.get_entity_chunk(THERE).await;
    world.activate_entity_chunk(&next);
    let cow = live_entity(&world, uuid).ok_or("no cow")?;
    assert!(world.spawn_entity(entity(&world, &EntityType::PIG)));
    let on_disk = async || -> Result<[usize; 2], Box<dyn std::error::Error>> {
        let (_image, crashed_server, crashed) = after_a_crash(&folder).await?;
        let records = [
            records_on_disk(&crashed, HERE, uuid).await,
            records_on_disk(&crashed, THERE, uuid).await,
        ];
        crashed_server.shutdown().await;
        Ok(records)
    };
    let mut seen = Vec::new();
    break_entity(Some(uuid));
    world.save_live_entities().await?;
    seen.push((live_copies(&world, uuid), on_disk().await?));
    cow.get_entity().set_pos(Vector3::new(24.5, 64.0, 8.5));
    world.save_live_entities().await?;
    seen.push((live_copies(&world, uuid), on_disk().await?));
    let unload = async || {
        server
            .saves
            .unload(&world, [HERE, THERE].into_iter().collect())
            .await;
    };
    unload().await;
    world.save_live_entities().await?;
    seen.push((live_copies(&world, uuid), on_disk().await?));
    // The mod works again. The first pass notes it.
    break_entity(None);
    world.save_live_entities().await?;
    seen.push((live_copies(&world, uuid), on_disk().await?));
    unload().await;
    seen.push((live_copies(&world, uuid), on_disk().await?));
    server.shutdown().await;
    assert_eq!(
        seen,
        [
            (1, [1, 0]),
            (1, [0, 1]),
            (1, [0, 1]),
            (1, [0, 1]),
            (0, [0, 1])
        ],
        "(live, records [here, there]): broken, in the next chunk, unloaded, repaired, unloaded"
    );
    Ok(())
}

/// The boat of a player is in the player file when its mod breaks. The ride goes to the chunk with
/// its last record. The first autosave after the repair writes the boat again, and the save after it
/// moves the ride back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ride_that_a_mod_cannot_write_moves_to_the_chunk() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let boat = board_boat(&world, &player);
    let cow = entity(&world, &EntityType::COW);
    toggle(&boat, &cow, false);
    world.add_entity_silent(cow.clone());
    let id = player.gameprofile.id;
    let uuids = [&boat, &cow].map(|entity| entity.get_entity().entity_uuid);
    let mut seen = Vec::new();
    for (step, broken) in [None, Some(uuids[0]), Some(uuids[0]), None, None]
        .into_iter()
        .enumerate()
    {
        break_entity(broken);
        if step == 3 {
            autosave(&world).await;
        } else {
            server.save_all().await?;
        }
        seen.push([
            copies_after_a_crash(&folder, id, uuids[0]).await?,
            copies_after_a_crash(&folder, id, uuids[1]).await?,
        ]);
    }
    server.shutdown().await;
    assert_eq!(
        seen,
        [
            [(1, 0); 2],
            [(0, 1); 2],
            [(0, 1); 2],
            [(0, 1); 2],
            [(1, 0); 2]
        ],
        "(file, chunk) of [boat, cow]: works, broken twice, repaired twice"
    );
    Ok(())
}

/// The disk is full after a player left. The player file holds the boat of the last save, and a cow
/// went into the boat since. Both wait with the state of the player, and one later save has them.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_that_does_not_write_goes_into_the_next_save() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let boat = board_boat(&world, &player);
    let cow = entity(&world, &EntityType::COW);
    assert!(world.spawn_entity(cow.clone()));
    let id = player.gameprofile.id;
    let uuids = [&boat, &cow].map(|entity| entity.get_entity().entity_uuid);
    let copies = async || -> Result<[(usize, usize); 2], Box<dyn std::error::Error>> {
        Ok([
            copies_after_a_crash(&folder, id, uuids[0]).await?,
            copies_after_a_crash(&folder, id, uuids[1]).await?,
        ])
    };
    server.save_all().await?;
    let before = copies().await?;
    toggle(&boat, &cow, false);
    let path = server.player_data_storage.data_path().to_path_buf();
    let mode = std::fs::metadata(&path)?.permissions();
    std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o555))?;
    if std::fs::write(path.join("probe"), b"").is_ok() {
        // No mode stops root.
        return Ok(());
    }
    leave(&server, &player).await;
    let live = uuids.map(|uuid| live_copies(&world, uuid));
    let left = copies().await?;
    let failed = server.save_all().await;
    std::fs::set_permissions(&path, mode)?;
    // The disk has space again.
    autosave(&world).await;
    let after = copies().await?;
    server.shutdown().await;
    assert_eq!(
        [before, left],
        [[(1, 0), (0, 1)]; 2],
        "(file, chunk) of [boat, cow]"
    );
    assert_eq!(live, [0, 0], "live [boat, cow]");
    assert!(failed.is_err());
    assert_eq!(after, [(1, 0), (1, 0)], "(file, chunk) of [boat, cow]");
    Ok(())
}

/// Saves the server from another thread, as a Wasm guest: its calls run on the driver task of its
/// store.
struct SaveLikeWasm;

impl EventRwHandler<EntitySpawnEvent> for SaveLikeWasm {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _event: &'a mut EntitySpawnEvent,
    ) -> BoxFuture<'a, ()> {
        let server = server.clone();
        Box::pin(async move {
            let guest = Arc::new(Guest {
                handler: waiting_handler(),
                ..Guest::default()
            });
            // The tick waits for this handler, so the save runs later.
            let save = Box::pin(async move { server.save_all().await });
            let driver = tokio::spawn(InGuestCall::new(guest, save));
            assert!(driver.await.unwrap().is_err());
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_of_a_wasm_handler_inside_the_tick_does_not_stop_the_tick() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(
            Arc::new(SaveLikeWasm),
            EventPriority::Normal,
            None,
        );
    let cow = entity(&world, &EntityType::COW);
    let (time, waits_after) = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let serves = server.saves.start_serving(server.simulation_pool.clone());
                let start = Instant::now();
                server.simulation_pool.install(|| world.spawn_entity(cow));
                let time = start.elapsed();
                // A job after the handler waits for the end of the tick again.
                let job = {
                    let saves = server.saves.clone();
                    server
                        .runtime
                        .spawn(async move { saves.at_tick_point(|_| ()).await })
                };
                std::thread::sleep(PAUSE);
                let waits_after = !job.is_finished();
                drop(serves);
                (time, waits_after)
            })
            .join()
            .unwrap()
    });
    server.shutdown().await;
    assert!(
        time < Duration::from_secs(2),
        "the handler stopped the tick for {time:?}"
    );
    assert!(waits_after);
    Ok(())
}

/// The screen of a player closes while no ticker runs, as at the stop. A Wasm handler of it saves: the
/// save waits for the end of the close, and the close waits for the handler.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_of_a_wasm_handler_inside_a_step_ends() -> TestResult {
    let (_folder, server, _) = started(&[HERE]).await?;
    let closing = server.clone();
    let runtime = tokio::runtime::Handle::current();
    let start = Instant::now();
    let inside = tokio::task::spawn_blocking(move || {
        closing.saves.step(|| {
            let server = closing.clone();
            let guest = runtime.spawn(async move { server.save_all().await });
            runtime.block_on(guest)
        })
    });
    let inside = tokio::time::timeout(Duration::from_secs(20), inside).await???;
    let time = start.elapsed();
    let after = server.save_all().await;
    server.shutdown().await;
    assert!(inside.is_err());
    assert!(time < Duration::from_secs(5), "the close took {time:?}");
    after?;
    Ok(())
}

/// `Server::unload_world` leaves the world usable when the last save fails, as with entities that do
/// not load. The retries of these entities go on: for a reader that comes later, and for the full
/// chunk that waited for them before.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_world_whose_unload_fails_still_retries_its_refused_entities() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let (folder, server, world) = started(&[HERE, THERE]).await?;
    let stored = entity(&world, &EntityType::COW);
    let uuid = stored.get_entity().entity_uuid;
    assert!(world.spawn_entity(stored.clone()));
    stored.get_entity().set_pos(Vector3::new(24.5, 64.0, 8.5));
    server.save_all().await?;
    server.shutdown().await;

    let (_folder, server, world) = after_a_crash(&folder).await?;
    let region = world.level.level_folder.entities_folder.join("r.0.0.mca");
    let mode = std::fs::metadata(&region)?.permissions();
    std::fs::set_permissions(&region, std::fs::Permissions::from_mode(0o000))?;
    if std::fs::read(&region).is_ok() {
        // No mode stops root.
        return Ok(());
    }
    load_test_chunks(&world, &[HERE, THERE]);
    let live = entity(&world, &EntityType::PIG);
    assert!(world.spawn_entity(live.clone()));
    live.get_entity().set_pos(Vector3::new(24.5, 64.0, 8.5));
    let result = world.last_save().await.world(&world);
    let mut receiver = world.level.receive_entity_chunks(vec![THERE]);
    tokio::time::sleep(Duration::from_millis(300)).await;
    std::fs::set_permissions(&region, mode)?;
    let deadline = Instant::now() + Duration::from_secs(13);
    let read = tokio::time::timeout_at(deadline.into(), receiver.recv()).await;
    while live_copies(&world, uuid) == 0 && Instant::now() < deadline {
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    let copies = live_copies(&world, uuid);
    server.shutdown().await;
    assert!(result.is_err());
    assert!(matches!(read, Ok(Some(_))), "the later reader gets nothing");
    assert_eq!(copies, 1, "the entities of the full chunk stay dormant");
    Ok(())
}

/// The disk is slower than the timers: one save waits for it, and a player that leaves meanwhile
/// waits in memory.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn periodic_saves_behind_a_slow_disk_are_skipped() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    assert!(world.spawn_entity(entity(&world, &EntityType::COW)));
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let boat = board_boat(&world, &player);
    let (id, uuid) = (player.gameprofile.id, boat.get_entity().entity_uuid);
    let writes = server.saves.hold_writes().await;
    let tick = async || {
        server.autosave_at_next_tick();
        server.tick_saves();
        tokio::time::sleep(Duration::from_millis(100)).await;
    };
    for _ in 0..5 {
        tick().await;
    }
    let periodic = server.saves.queued_writes();
    leave(&server, &player).await;
    tick().await;
    let with_the_leave = server.saves.queued_writes();
    drop(writes);
    server.end_autosave().await;
    let copies = copies_after_a_crash(&folder, id, uuid).await?;
    // The timers save again.
    let writes = server.saves.hold_writes().await;
    tick().await;
    let later = server.saves.queued_writes();
    drop(writes);
    server.end_autosave().await;
    server.shutdown().await;
    assert_eq!((periodic, with_the_leave), (1, 1));
    assert_eq!((copies, later), ((1, 0), 1));
    Ok(())
}

/// A `PlayerJoinEvent` handler seats the player on a boat while the saved ride of the player still
/// waits for the end of the join. The player file takes the saved ride, so the boat of the handler
/// belongs to its chunk, also when the player leaves then.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_vehicle_that_a_join_handler_gives_is_saved() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let saved = entity(&world, &EntityType::OAK_BOAT);
    let data = data_with_ride(&player, &saved, saved.get_entity().entity_uuid);
    NBTStorage::read_nbt_non_mut(player.as_ref(), &data);
    let id = player.gameprofile.id;
    let given = board_boat(&world, &player);
    let uuids = [&given, &saved].map(|entity| entity.get_entity().entity_uuid);
    let mut seen = Vec::new();
    for leaves in [false, true] {
        if leaves {
            leave(&server, &player).await;
        }
        server.save_all().await?;
        seen.push([
            copies_after_a_crash(&folder, id, uuids[0]).await?,
            copies_after_a_crash(&folder, id, uuids[1]).await?,
        ]);
    }
    server.shutdown().await;
    assert_eq!(
        seen,
        [[(0, 1), (1, 0)]; 2],
        "(file, chunk) of [boat of the handler, saved boat]: online, left"
    );
    Ok(())
}

/// Where the entity is after a crash now: in the player file, and in the chunk `HERE` of the
/// overworld and of the arena.
async fn places_after_a_crash(
    folder: &tempfile::TempDir,
    player: Uuid,
    uuids: [Uuid; 2],
) -> Result<[[usize; 3]; 2], Box<dyn std::error::Error>> {
    let (_image, server, world) = after_a_crash(folder).await?;
    let arena = server.create_world("arena".to_owned(), Dimension::OVERWORLD);
    let file = server.player_data_storage.load_data(&player)?;
    let mut places = [[0; 3]; 2];
    for (uuid, place) in uuids.into_iter().zip(&mut places) {
        let ride = file.as_ref().and_then(saved_ride);
        *place = [
            usize::from(ride.is_some_and(|ride| holds(ride, uuid))),
            copies_in(&world.level.get_entity_chunk(HERE).await, uuid),
            copies_in(&arena.level.get_entity_chunk(HERE).await, uuid),
        ];
    }
    server.shutdown().await;
    Ok(places)
}

fn arena(server: &Arc<Server>) -> Arc<World> {
    let arena = server.create_world("arena".to_owned(), Dimension::OVERWORLD);
    load_test_chunks(&arena, &[HERE]);
    arena
}

/// A leave or an unload meets a ride whose root or passenger is on its way to another world, and the
/// change of the world waits for it, as on the same thread. It must not wait for the change, and each
/// entity stays once.
async fn a_removal_during_a_world_change(leaves: bool) -> TestResult {
    for root_moves in [false, true] {
        let (folder, server, world) = started(&[HERE]).await?;
        let other = arena(&server);
        other.level.wait_for_tasks().await;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
        let id = player.gameprofile.id;
        let boat = if leaves {
            board_boat(&world, &player)
        } else {
            let boat = entity(&world, &EntityType::OAK_BOAT);
            assert!(world.spawn_entity(boat.clone()));
            boat
        };
        let [cow, pig] = [&EntityType::COW, &EntityType::PIG].map(|kind| entity(&world, kind));
        assert!(world.spawn_entity(cow.clone()));
        assert!(world.spawn_entity(pig.clone()));
        toggle(&boat, &cow, false);
        let uuids = [&boat, &cow].map(|entity| entity.get_entity().entity_uuid);
        server.save_all().await?;
        let before = places_after_a_crash(&folder, id, uuids).await?;

        // `Entity::transfer_to_world` marks the entity first.
        let reason = &(if root_moves { &boat } else { &cow })
            .get_entity()
            .removal_reason;
        reason.store(Some(RemovalReason::ChangedDimension));
        let ended = {
            let (server, world, player) = (server.clone(), world.clone(), player.clone());
            ends(move || {
                server.runtime.block_on(async {
                    if leaves {
                        leave(&server, &player).await;
                    } else {
                        let chunks = std::iter::once(HERE).collect();
                        assert_eq!(
                            server.saves.unload(&world, chunks).await.len(),
                            1,
                            "the pig"
                        );
                    }
                });
            })
        };
        assert!(ended, "it waits for the change, root moves: {root_moves}");
        let live = uuids.map(|uuid| live_copies(&world, uuid));
        let unsaved = places_after_a_crash(&folder, id, uuids).await?;
        server.save_all().await?;
        let during = places_after_a_crash(&folder, id, uuids).await?;

        // The change goes on.
        reason.store(None);
        boat.teleport(POS, None, None, other.clone());
        let moved = uuids.map(|uuid| [live_copies(&world, uuid), live_copies(&other, uuid)]);
        // The chunk goes live again before the next save: its records are not live copies.
        let chunk = world.level.get_entity_chunk(HERE).await;
        world.activate_entity_chunk(&chunk);
        let again = uuids.map(|uuid| [live_copies(&world, uuid), live_copies(&other, uuid)]);
        server.save_all().await?;
        let after = places_after_a_crash(&folder, id, uuids).await?;
        let pigs = live_copies(&world, pig.get_entity().entity_uuid);
        server.shutdown().await;
        let what = format!("[boat, cow], root moves: {root_moves}");
        let saved = if leaves { [1, 0, 0] } else { [0, 1, 0] };
        assert_eq!(before, [saved; 2], "[file, chunk, arena] of {what}, before");
        assert_eq!(unsaved, before);
        assert_eq!(live, [1, 1], "live {what}");
        assert_eq!(
            during,
            [[0, 1, 0]; 2],
            "[file, chunk, arena] of {what}, during"
        );
        assert_eq!(moved, [[0, 1]; 2], "live [here, arena] of {what}");
        assert_eq!(
            again,
            [[0, 1]; 2],
            "live [here, arena] of {what}, chunk live again"
        );
        assert_eq!(
            after,
            [[0, 0, 1]; 2],
            "[file, chunk, arena] of {what}, after"
        );
        assert_eq!(pigs, 1);
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leave_during_the_world_change_of_its_ride_ends() -> TestResult {
    a_removal_during_a_world_change(true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unload_during_the_world_change_of_a_ride_ends() -> TestResult {
    a_removal_during_a_world_change(false).await
}

/// Kicks the player, or unloads the chunk, when the passenger of a boat follows it to another world.
struct RemoveOnTeleport {
    passenger: i32,
    kick: Option<Arc<Player>>,
    world: Arc<World>,
    folder: Arc<tempfile::TempDir>,
    player: Uuid,
    uuids: [Uuid; 2],
    during: Mutex<Option<[[usize; 3]; 2]>>,
}

impl EventRwHandler<EntityTeleportEvent> for RemoveOnTeleport {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut EntityTeleportEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if event.entity_id != self.passenger {
                return;
            }
            if let Some(player) = &self.kick {
                leave(server, player).await;
            } else {
                let chunks = std::iter::once(HERE).collect();
                server.saves.unload(&self.world, chunks).await;
            }
            server.save_all().await.unwrap();
            let places = places_after_a_crash(&self.folder, self.player, self.uuids).await;
            *self.during.lock().unwrap() = places.ok();
        })
    }
}

/// The same inside a real change of the world, from a handler of the event for the passenger: the
/// boat is marked, and has let go of its passengers.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_handler_that_kicks_or_unloads_during_a_world_change_makes_no_copy() -> TestResult {
    for kicks in [true, false] {
        let (folder, server, world) = started(&[HERE]).await?;
        let folder = Arc::new(folder);
        let other = arena(&server);
        other.level.wait_for_tasks().await;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
        let id = player.gameprofile.id;
        let boat = board_boat(&world, &player);
        if !kicks {
            boat.get_entity()
                .remove_passenger_on_disconnect(player.entity_id());
        }
        let cow = entity(&world, &EntityType::COW);
        assert!(world.spawn_entity(cow.clone()));
        toggle(&boat, &cow, false);
        let uuids = [&boat, &cow].map(|entity| entity.get_entity().entity_uuid);
        server.save_all().await?;
        let handler = Arc::new(RemoveOnTeleport {
            passenger: cow.get_entity().entity_id,
            kick: kicks.then(|| player.clone()),
            world: world.clone(),
            folder: folder.clone(),
            player: id,
            uuids,
            during: Mutex::new(None),
        });
        server
            .plugin_manager
            .register_blocking::<EntityTeleportEvent, _>(
                handler.clone(),
                EventPriority::Normal,
                None,
            );
        let ended = {
            let other = other.clone();
            ends(move || {
                boat.teleport(POS, None, None, other);
            })
        };
        assert!(ended, "the change of the world hangs, kicks: {kicks}");
        let live = uuids.map(|uuid| [live_copies(&world, uuid), live_copies(&other, uuid)]);
        server.save_all().await?;
        let after = places_after_a_crash(&folder, id, uuids).await?;
        let players = world.players.load().len() + other.players.load().len();
        server.shutdown().await;
        let what = format!("[boat, cow], kicks: {kicks}");
        let during = handler.during.lock().unwrap().take();
        assert_eq!(
            during,
            Some([[0, 1, 0]; 2]),
            "[file, chunk, arena] of {what}"
        );
        if kicks {
            assert_eq!(live, [[0, 1]; 2], "live [here, arena] of {what}");
            assert_eq!(after, [[0, 0, 1]; 2], "[file, chunk, arena] of {what}");
            assert_eq!(players, 0);
        } else {
            // The unload has the cow, so it cannot follow.
            assert_eq!(live, [[0, 1], [0, 0]], "live [here, arena] of {what}");
            assert_eq!(
                after,
                [[0, 0, 1], [0, 1, 0]],
                "[file, chunk, arena] of {what}"
            );
        }
    }
    Ok(())
}

/// Something removes one more cow in each read of a leave or of an unload. Both give up, and what is
/// left stays in the world and in the chunk.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_removal_that_never_gets_all_its_entities_takes_none() -> TestResult {
    for leaves in [true, false] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
        let id = player.gameprofile.id;
        let boat = board_boat(&world, &player);
        if !leaves {
            boat.get_entity()
                .remove_passenger_on_disconnect(player.entity_id());
        }
        let cows = [(); 6].map(|()| entity(&world, &EntityType::COW));
        for cow in &cows {
            assert!(world.spawn_entity(cow.clone()));
            toggle(&boat, cow, false);
        }
        let uuids = cows.each_ref().map(|cow| cow.get_entity().entity_uuid);
        let boat = boat.get_entity().entity_uuid;
        server.save_all().await?;

        let mut victims = cows[..3].to_vec();
        let removed = Arc::new(AtomicUsize::new(0));
        let (count, there) = (removed.clone(), world.clone());
        on_write(Some(Box::new(move |entity| {
            if entity.entity_uuid == boat
                && let Some(cow) = victims.pop()
            {
                assert!(there.discard_entity(cow.as_ref()));
                count.fetch_add(1, SeqCst);
            }
        })));
        let ended = {
            let (server, world, player) = (server.clone(), world.clone(), player.clone());
            ends(move || {
                server.runtime.block_on(async {
                    if leaves {
                        leave(&server, &player).await;
                    } else {
                        let chunks = std::iter::once(HERE).collect();
                        assert!(server.saves.unload(&world, chunks).await.is_empty());
                    }
                });
            })
        };
        assert!(ended);
        on_write(None);
        server.save_all().await?;
        let live = uuids.map(|uuid| live_copies(&world, uuid));
        let boats = live_copies(&world, boat);
        let mut copies = Vec::new();
        for uuid in uuids.into_iter().chain([boat]) {
            copies.push(copies_after_a_crash(&folder, id, uuid).await?);
        }
        server.shutdown().await;
        assert_eq!(removed.load(SeqCst), 3);
        assert_eq!((live, boats), ([0, 0, 0, 1, 1, 1], 1), "leaves: {leaves}");
        assert_eq!(
            copies,
            [(0, 0), (0, 0), (0, 0), (0, 1), (0, 1), (0, 1), (0, 1)],
            "(file, chunk) of the cows and the boat, leaves: {leaves}"
        );
    }
    Ok(())
}

/// An unload claims a cow, something else removed a pig, and a copy of the cow with its UUID went
/// live meanwhile. The unload ends the removal of the first cow too, and the chunk has one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_entity_that_a_live_copy_replaced_ends_its_removal() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let [cow, pig, boat] = [&EntityType::COW, &EntityType::PIG, &EntityType::OAK_BOAT]
        .map(|kind| entity(&world, kind));
    for entity in [&cow, &pig, &boat] {
        assert!(world.spawn_entity(entity.clone()));
    }
    let uuid = cow.get_entity().entity_uuid;
    let mut record = NbtCompound::new();
    cow.write_nbt(&mut record);
    let copy =
        crate::entity::r#type::load_entity_from_nbt(&record, POS, &world).ok_or("no copy")?;
    let trigger = boat.get_entity().entity_uuid;
    let mut change = Some((world.clone(), pig.clone(), copy.clone()));
    on_write(Some(Box::new(move |entity| {
        if entity.entity_uuid == trigger
            && let Some((world, pig, copy)) = change.take()
        {
            assert!(world.discard_entity(pig.as_ref()));
            world.entities.rcu(|entities| {
                let mut entities = (**entities).clone();
                entities.push(copy.clone());
                entities
            });
        }
    })));
    let unloaded = server
        .saves
        .unload(&world, std::iter::once(HERE).collect())
        .await;
    on_write(None);
    let removals = [&cow, &copy, &boat, &pig].map(|entity| {
        unloaded
            .iter()
            .filter(|other| Arc::ptr_eq(other, entity))
            .count()
    });
    let records = copies_in(&world.level.get_entity_chunk(HERE).await, uuid);
    let live = live_copies(&world, uuid);
    server.shutdown().await;
    assert_eq!(removals, [1, 1, 1, 0], "[cow, its copy, boat, pig]");
    assert_eq!((records, live), (1, 0));
    Ok(())
}

/// A part of a save that panics, in the tick or in the writer, is an error of this part. The other
/// parts are on the disk, `/save-all` reports it, and the next save works.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_part_that_panics_stops_no_other_part_and_no_later_save() -> TestResult {
    let _ = ATTACHMENT_HOOKS.set(&BrokenMod);
    for in_tick in [true, false] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
        let store = |value| {
            world.set_custom_data("plugin", "value", NbtTag::Int(value));
            player
                .inventory()
                .set_stack(0, ItemStack::new(value as u8, &Item::DIRT));
        };
        *BROKEN_LEVEL.lock().unwrap() = Some((std::ptr::from_ref(&*world) as usize, in_tick));
        store(1);
        // The autosave has no waiter, and the next save goes on.
        server.run_autosave().await;
        store(2);
        let failed = server.save_all().await;
        let (_image, after, vault) = after_a_crash(&folder).await?;
        let data = after
            .player_data_storage
            .load_data(&player.gameprofile.id)?;
        let saved = (
            vault.get_custom_data("plugin", "value"),
            data.as_ref()
                .and_then(|data| data.get_list("Inventory"))
                .and_then(|items| items.first())
                .and_then(NbtTag::extract_compound)
                .and_then(|item| item.get_int("count")),
        );
        after.shutdown().await;
        *BROKEN_LEVEL.lock().unwrap() = None;
        let later = server.save_all().await;
        server.shutdown().await;
        let error = failed.err().ok_or("the save reported no error")?;
        assert!(error.contains("panicked"), "{error}");
        assert_eq!(
            saved,
            (Some(NbtTag::Int(2)), Some(2)),
            "in the tick: {in_tick}"
        );
        later?;
    }
    Ok(())
}

/// The code of a mod runs inside the snapshot, and in the unload of a chunk. A save that it waits for
/// would never start, so it gets an error at once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mod_that_saves_inside_a_save_gets_an_error() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    assert!(world.spawn_entity(entity(&world, &EntityType::COW)));
    let stop = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let ticker = ticker(&server, &stop);
    let results = Arc::new(Mutex::new(Vec::new()));
    let (seen, saver, runtime) = (results.clone(), server.clone(), server.runtime.clone());
    on_write(Some(Box::new(move |_| {
        let _runtime = runtime.enter();
        let saved = futures::executor::block_on(saver.save_all());
        seen.lock().unwrap().push(saved);
    })));
    let save = tokio::time::timeout(Duration::from_secs(20), server.save_all()).await;
    on_write(None);
    stop.store(true, SeqCst);
    ticker.join().unwrap();
    server.shutdown().await;
    save??;
    let results = results.lock().unwrap();
    assert!(
        !results.is_empty() && results.iter().all(Result::is_err),
        "{results:?}"
    );
    Ok(())
}
