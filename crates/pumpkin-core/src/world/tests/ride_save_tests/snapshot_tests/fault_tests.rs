//! Handlers that save, mods that fail and a disk that fails, while the snapshot of a save is taken
//! or written.

use super::*;
use crate::block::entities::BlockEntity;
use crate::entity::Entity;
use crate::plugin::api::events::Payload;
use crate::plugin::api::events::player::tracking::PlayerEventStartTracking;
use crate::plugin::attachments::{ATTACHMENT_HOOKS, AttachmentHooks, Attachments};
use crate::world::raid::Raid;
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

fn break_entity(uuid: Option<Uuid>) {
    let _ = ATTACHMENT_HOOKS.set(&BrokenMod);
    *BROKEN.lock().unwrap_or_else(PoisonError::into_inner) = uuid;
}

struct BrokenMod;

impl AttachmentHooks for BrokenMod {
    fn write_entity(&self, entity: &Entity, _nbt: &mut NbtCompound) {
        let broken = *BROKEN.lock().unwrap_or_else(PoisonError::into_inner);
        assert!(broken != Some(entity.entity_uuid), "the mod is broken");
    }
    fn read_entity(&self, _: &Entity, _: &NbtCompound) {}
    fn write_block_entity(&self, _: &World, _: &Arc<dyn BlockEntity>, _: &mut NbtCompound) {}
    fn read_block_entity(&self, _: &World, _: &Arc<dyn BlockEntity>, _: &NbtCompound) {}
    fn readable_block_entity(&self, _: &dyn BlockEntity, _: &NbtCompound) -> Option<NbtCompound> {
        None
    }
    fn load_level(&self, _: &World) {}
    fn save_level(&self, _: &World) {}
    fn clone_player(&self, _: &Player, _: bool, _: bool) -> Attachments {
        Attachments::default()
    }
    fn copy_on_conversion(&self, _: &Entity, _: &Entity) {}
    fn sync_player(&self, _: &Arc<Player>) {}
    fn sync_level(&self, _: &World, _: &Arc<Player>) {}
    fn sync_entity(&self, _: &Entity, _: &Arc<Player>) {}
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
    ended.recv_timeout(Duration::from_secs(10)).is_ok()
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

/// The records of the other entities of the chunk are part of the snapshot of a leave. A mod that
/// panics for a cow there must not lose the boat.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ride_survives_a_mod_that_panics_during_the_leave() -> TestResult {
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
    let (id, uuid) = (player.gameprofile.id, boat.get_entity().entity_uuid);
    break_entity(Some(cow.get_entity().entity_uuid));
    leave(&server, &player).await;
    let live = live_copies(&world, uuid);
    // The mod works again.
    break_entity(None);
    autosave(&world).await;
    let copies = copies_after_a_crash(&folder, id, uuid).await?;
    server.shutdown().await;
    assert_eq!(live, 1);
    assert_eq!(copies.0 + copies.1, 1, "(file, chunk): {copies:?}");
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
