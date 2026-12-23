mod late_peaceful_tests;
mod tnt_bench;

#[tokio::test]
async fn gateway_result_only_completes_the_original_use() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::{
        block::entities::end_gateway::EndGatewayBlockEntity,
        entity::{EntityBase, ai::test_support, r#type::from_type},
        world::portal::PortalType,
    };
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_world::chunk::ChunkData;
    use std::sync::atomic::Ordering;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let entry = BlockPos::new(2, 64, 2);
    let exit = entry.add(6, 0, 0);
    world
        .level
        .loaded_chunks
        .insert(entry.chunk_position(), ChunkData::empty_sync(0, 0));
    let gateway = Arc::new(EndGatewayBlockEntity::new(entry));
    gateway.set_exit_position(exit, true);
    world.add_block_entity(gateway);
    let cow = from_type(&EntityType::COW, entry.to_f64(), &world, Uuid::new_v4());
    assert!(world.add_entity_silent(cow.clone()));
    let entity = cow.get_entity();
    let enter = |caller: &dyn EntityBase| {
        let entity = caller.get_entity();
        entity.portal_cooldown.store(0, Ordering::Relaxed);
        assert!(entity.try_use_portal(caller, world.clone(), entry, PortalType::EndGateway));
        entity.base_tick(caller);
    };
    let wait_for_exit = async || {
        tokio::time::timeout(std::time::Duration::from_secs(5), async {
            while world.pending_portal_teleports.is_empty() {
                tokio::task::yield_now().await;
            }
        })
        .await
    };
    enter(cow.as_ref());
    wait_for_exit().await?;
    entity.base_tick(cow.as_ref());
    world.drain_pending_portal_teleports();
    assert_eq!(entity.pos.load(), exit.to_f64());

    cow.teleport(entry.to_f64(), None, None, world.clone());
    enter(cow.as_ref());
    wait_for_exit().await?;
    let other = entry.add(0, 0, 5).to_f64();
    cow.teleport(other, None, None, world.clone());
    world.drain_pending_portal_teleports();
    assert_eq!(entity.pos.load(), other);

    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Gateway")?;
    player.get_entity().set_pos(entry.to_f64());
    enter(player.as_ref());
    wait_for_exit().await?;
    player.request_teleport(other, 0.0, 0.0);
    world.drain_pending_portal_teleports();
    assert_eq!(player.position(), other);

    // An old pearl result must not release a newer use of the same gateway.
    let pearl = from_type(
        &EntityType::ENDER_PEARL,
        entry.to_f64(),
        &world,
        Uuid::new_v4(),
    );
    assert!(world.add_entity_silent(pearl.clone()));
    enter(pearl.as_ref());
    wait_for_exit().await?;
    let stale = world.pending_portal_teleports.pop().ok_or("missing exit")?;
    enter(pearl.as_ref());
    wait_for_exit().await?;
    let latest = world
        .pending_portal_teleports
        .pop()
        .ok_or("missing second exit")?;
    world.pending_portal_teleports.push(stale);
    world.drain_pending_portal_teleports();
    assert_eq!(pearl.get_entity().pos.load(), entry.to_f64());
    world.pending_portal_teleports.push(latest);
    world.drain_pending_portal_teleports();
    assert_eq!(pearl.get_entity().pos.load(), exit.to_f64());
    Ok(())
}

#[test]
fn will_tick_this_tick_sees_only_ticks_not_run_yet() {
    // Vanilla `willTickThisTick`: ticks of this tick that haven't run, not the ones that
    // already did.
    let tick = |x| pumpkin_world::tick::OrderedTick {
        trigger_tick: 1,
        priority: pumpkin_world::tick::TickPriority::Normal,
        sub_tick_order: 0,
        position: BlockPos::new(x, 0, 0),
        value: &Block::REPEATER,
    };
    let pos = |x| BlockPos::new(x, 0, 0);
    let repeater = Block::REPEATER.id;
    let mut buffer = vec![tick(1), tick(2), tick(3)];
    let mut this_tick = super::BlockTicksThisTick::default();
    this_tick.start(&mut buffer);
    assert!(this_tick.contains(pos(1), repeater));
    assert_eq!(this_tick.next().map(|t| t.0), Some(pos(1)));
    assert!(!this_tick.contains(pos(1), repeater));
    assert!(this_tick.contains(pos(2), repeater));
    assert!(!this_tick.contains(pos(2), Block::OBSERVER.id));
    assert_eq!(this_tick.next().map(|t| t.0), Some(pos(2)));
    assert!(!this_tick.contains(pos(2), repeater));
    assert!(this_tick.contains(pos(3), repeater));
    this_tick.finish(&mut buffer);
    assert!(!this_tick.contains(pos(3), repeater));
    assert_eq!(buffer.len(), 3);
}

use pumpkin_data::{
    Block,
    block_properties::{ChestLikeProperties, ChestType, HorizontalFacing},
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_world::chunk::io::Dirtiable;
use uuid::Uuid;

use super::{
    NaturalSpawnChunkCache, bedrock_block_breaking_rate, bedrock_chest_block_actor,
    merge_entity_records, spawn_candidate_chunks, spawn_list_for_tick,
};

type ActivationPause = Box<dyn FnOnce() + Send>;

static ACTIVATION_PAUSES: std::sync::Mutex<Vec<(usize, ActivationPause)>> =
    std::sync::Mutex::new(Vec::new());

/// Runs the pause a test registered for `chunk`, before its entities go live.
pub(super) fn activation_window(chunk: &pumpkin_world::level::SyncEntityChunk) {
    let key = std::sync::Arc::as_ptr(chunk) as usize;
    let pause = {
        let mut pauses = ACTIVATION_PAUSES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pauses
            .iter()
            .position(|(chunk, _)| *chunk == key)
            .map(|index| pauses.swap_remove(index).1)
    };
    if let Some(pause) = pause {
        pause();
    }
}

static ACTIVE_CHUNKS_PAUSES: std::sync::Mutex<Vec<(usize, ActivationPause)>> =
    std::sync::Mutex::new(Vec::new());

/// Runs the pause a test registered for `world`, in `update_active_chunks` between the
/// release of `chunk_loading` and the update of the full chunk watchers.
pub(super) fn active_chunks_window(world: &std::sync::Arc<super::World>) {
    let key = std::sync::Arc::as_ptr(world) as usize;
    let pause = {
        let mut pauses = ACTIVE_CHUNKS_PAUSES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pauses
            .iter()
            .position(|(world, _)| *world == key)
            .map(|index| pauses.swap_remove(index).1)
    };
    if let Some(pause) = pause {
        pause();
    }
}

static ACTIVATION_LOCK_PAUSES: std::sync::Mutex<Vec<(usize, ActivationPause)>> =
    std::sync::Mutex::new(Vec::new());

/// Runs the pause a test registered for `chunk`, before an activation takes its data lock.
pub(super) fn activation_lock_window(chunk: &pumpkin_world::level::SyncEntityChunk) {
    let key = std::sync::Arc::as_ptr(chunk) as usize;
    let pause = {
        let mut pauses = ACTIVATION_LOCK_PAUSES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pauses
            .iter()
            .position(|(chunk, _)| *chunk == key)
            .map(|index| pauses.swap_remove(index).1)
    };
    if let Some(pause) = pause {
        pause();
    }
}

/// Signals that a task entered its pause, then waits for the release.
type AsyncPause = (
    tokio::sync::oneshot::Sender<()>,
    tokio::sync::oneshot::Receiver<()>,
);

static SAVE_PAUSES: std::sync::Mutex<Vec<(usize, AsyncPause)>> = std::sync::Mutex::new(Vec::new());

/// Runs the pause a test registered for `chunk`, between the save's get of the chunk and
/// its data lock.
pub(super) async fn save_window(chunk: &pumpkin_world::level::SyncEntityChunk) {
    let key = std::sync::Arc::as_ptr(chunk) as usize;
    let pause = {
        let mut pauses = SAVE_PAUSES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pauses
            .iter()
            .position(|(chunk, _)| *chunk == key)
            .map(|index| pauses.swap_remove(index).1)
    };
    if let Some((entered, release)) = pause {
        let _ = entered.send(());
        let _ = release.await;
    }
}

/// Caches an entity chunk at `pos` whose saved records, on disk too, hold one cow.
async fn cached_chunk_with_saved_cow(
    world: &std::sync::Arc<super::World>,
    pos: Vector2<i32>,
) -> pumpkin_world::level::SyncEntityChunk {
    use crate::entity::{Entity, EntityBase, passive::cow::CowEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    let chunk = world.level.get_entity_chunk(pos).await;
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.5, 64.0, 0.5),
        &EntityType::COW,
    ));
    let mut record = NbtCompound::new();
    cow.write_nbt(&mut record);
    chunk.data.lock().unwrap().push(record);
    chunk.mark_dirty(true);
    world
        .level
        .write_entity_chunks(vec![(pos, chunk.clone())])
        .await;
    assert!(!chunk.is_dirty());
    chunk
}

#[tokio::test]
async fn entity_chunk_cleanup_waits_for_an_activation_in_progress()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    let chunk = cached_chunk_with_saved_cow(&world, pos).await;

    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (resume_tx, resume_rx) = std::sync::mpsc::channel::<()>();
    ACTIVATION_PAUSES.lock().unwrap().push((
        Arc::as_ptr(&chunk) as usize,
        Box::new(move || {
            let _ = entered_tx.send(());
            let _ = resume_rx.recv();
        }),
    ));
    let activation = {
        let (world, chunk) = (world.clone(), chunk.clone());
        tokio::task::spawn_blocking(move || world.activate_entity_chunk(&chunk).map(|e| e.len()))
    };
    entered_rx.await?;

    // The cleanup task holds a clone of the chunk until it has decided on it.
    let held = Arc::strong_count(&chunk);
    world.level.clean_entity_chunks([pos]);
    while Arc::strong_count(&chunk) > held {
        tokio::task::yield_now().await;
    }
    resume_tx.send(())?;
    assert_eq!(activation.await?, Some(1));

    // The cow dies while live; the unload must not bring it back from the old records.
    let cow = world
        .entities
        .load()
        .first()
        .cloned()
        .ok_or("cow not live")?;
    world.remove_entity(cow.as_ref());
    world.remove_entities_in_chunks([pos]).await;
    world.level.shutdown().await;

    let reopened = test_world(&folder);
    let saved = reopened.level.get_entity_chunk(pos).await;
    let records = saved.data.lock().unwrap().len();
    reopened.level.shutdown().await;
    assert_eq!(records, 0);
    Ok(())
}

#[tokio::test]
async fn activation_leaves_an_evicted_entity_chunk_to_its_records()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    let chunk = cached_chunk_with_saved_cow(&world, pos).await;

    world.level.clean_entity_chunks([pos]);
    while world.level.get_entity_chunk_sync(&pos).is_some() {
        tokio::task::yield_now().await;
    }
    assert!(world.activate_entity_chunk(&chunk).is_none());
    assert_eq!(chunk.data.lock().unwrap().len(), 1);
    assert!(world.entities.load().is_empty());
    world.level.shutdown().await;
    Ok(())
}

/// A save that gets a clean, dormant entity chunk and loses it to the cleanup before it
/// locks the chunk's data writes its records into the reloaded chunk, not the evicted one.
/// Vanilla `EntityStorage.storeEntities` writes the chunk's entities to the storage whether
/// the section is still cached or not.
#[tokio::test]
async fn entity_save_merges_into_the_reloaded_chunk_after_an_eviction()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use crate::entity::{Entity, EntityBase, passive::cow::CowEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    let chunk = cached_chunk_with_saved_cow(&world, pos).await;
    let moved: Arc<dyn EntityBase> = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(1.5, 64.0, 1.5),
        &EntityType::COW,
    ));

    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    SAVE_PAUSES
        .lock()
        .unwrap()
        .push((Arc::as_ptr(&chunk) as usize, (entered_tx, release_rx)));
    let save = {
        let world = world.clone();
        tokio::spawn(async move {
            world
                .save_entities_by_chunk(&[moved], std::iter::empty(), false)
                .await;
        })
    };
    entered_rx.await?;

    world.level.clean_entity_chunks([pos]);
    while world.level.get_entity_chunk_sync(&pos).is_some() {
        tokio::task::yield_now().await;
    }
    assert!(chunk.evicted.load(std::sync::atomic::Ordering::Relaxed));
    release_tx.send(()).map_err(|()| "save gone")?;
    save.await?;
    world.level.shutdown().await;

    let reopened = test_world(&folder);
    let saved = reopened.level.get_entity_chunk(pos).await;
    let records = saved.data.lock().unwrap().len();
    reopened.level.shutdown().await;
    assert_eq!(records, 2);
    Ok(())
}

use crate::{
    plugin::{BoxFuture, EventRwHandler, server::packet::PacketSentEvent},
    server::Server,
};
use pumpkin_data::{packet::clientbound::play::SOUND, sound::Sound};
use pumpkin_protocol::ser::NetworkReadExt;
use std::sync::{Arc, Mutex};

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn java_login_skips_a_departed_player_from_its_snapshot()
-> Result<(), Box<dyn std::error::Error>> {
    use super::World;
    use crate::entity::ai::test_support;
    use pumpkin_data::{dimension::Dimension, packet::CURRENT_MC_VERSION};
    use pumpkin_protocol::{
        java::{
            client::play::{CKeepAlive, CPlayerInfoUpdate, CRemovePlayerInfo},
            packet_decoder::TCPNetworkDecoder,
        },
        packet::MultiVersionJavaPacket,
    };

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (departing, _departing_peer) =
        test_support::java_sound_recipient(&server, &world, "Departing")?;
    let (remaining, _remaining_peer) =
        test_support::java_sound_recipient(&server, &world, "Remaining")?;
    let (joining, peer) = test_support::java_sound_recipient(&server, &world, "Joining")?;
    let client = joining.client.java().ok_or("missing Java client")?;
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));

    let snapshot = [departing.clone(), remaining.clone()];
    assert!(world.remove_player(&departing, true).await.is_some());
    World::enqueue_java_player_list_snapshot(&server, client, &snapshot, false);
    let marker = 1234;
    assert!(client.try_send_packet(&CKeepAlive::new(marker)));
    let packets =
        test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, marker)
            .await?;

    let remove_id = CRemovePlayerInfo::to_id(CURRENT_MC_VERSION);
    let add_id = CPlayerInfoUpdate::to_id(CURRENT_MC_VERSION);
    let mut list_packets = packets
        .iter()
        .filter(|packet| packet.id == remove_id || packet.id == add_id);
    let removal = list_packets.next().ok_or("missing removal")?;
    assert_eq!(removal.id, remove_id);
    let mut removal = removal.payload.as_ref();
    assert_eq!(removal.get_var_int()?.0, 1);
    assert_eq!(removal.get_uuid()?, departing.gameprofile.id);
    let addition = list_packets.next().ok_or("missing login snapshot")?;
    assert_eq!(addition.id, add_id);
    let mut addition = addition.payload.as_ref();
    let _flags = addition.get_u8()?;
    assert_eq!(addition.get_var_int()?.0, 1);
    assert_eq!(addition.get_uuid()?, remaining.gameprofile.id);
    assert!(list_packets.next().is_none());
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn tab_list_cleanup_keeps_a_reconnected_players_entry()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support;
    use pumpkin_data::{dimension::Dimension, packet::CURRENT_MC_VERSION};
    use pumpkin_protocol::{
        java::{
            client::play::{CKeepAlive, CRemovePlayerInfo},
            packet_decoder::TCPNetworkDecoder,
        },
        packet::MultiVersionJavaPacket,
    };
    use pumpkin_util::{GameMode, math::vector3::Vector3};

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (viewer, peer) = test_support::java_sound_recipient(&server, &world, "Viewer")?;
    let java = viewer.client.java().ok_or("missing Java client")?;
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));

    let spawn_player = || {
        server.spawn_simulated_player_with_persistence(
            &world,
            "Reconnect",
            Vector3::new(0.0, 64.0, 0.0),
            GameMode::Survival,
            true,
        )
    };
    let previous = spawn_player().await?;
    assert!(
        world
            .remove_player(previous.player(), false)
            .await
            .is_some()
    );
    let successor = spawn_player().await?;
    assert_eq!(
        previous.player().gameprofile.id,
        successor.player().gameprofile.id
    );
    world.broadcast_player_list_removal(previous.player());

    let marker = 2468;
    assert!(java.try_send_packet(&CKeepAlive::new(marker)));
    let packets =
        test_support::read_java_packets_through_marker(&mut decoder, CURRENT_MC_VERSION, marker)
            .await?;
    let remove_id = CRemovePlayerInfo::to_id(CURRENT_MC_VERSION);
    assert!(!packets.iter().any(|packet| packet.id == remove_id));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn bedrock_login_skips_a_departed_player_from_its_snapshot()
-> Result<(), Box<dyn std::error::Error>> {
    use super::{CPlayerList, World};
    use crate::{
        entity::{ai::test_support, player::Player},
        net::{
            ClientPlatform, GameProfile, PlayerConfig,
            bedrock::nethernet::{test_client, test_packets},
        },
    };
    use pumpkin_data::dimension::Dimension;
    use pumpkin_protocol::{codec::var_uint::VarUInt, packet::Packet, serial::PacketRead};
    use pumpkin_util::GameMode;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let mut players = Vec::new();
    for name in ["Departing", "Joining"] {
        let client = test_client(&server).await?;
        let player = Arc::new(Player::new(
            Arc::new(ClientPlatform::Bedrock(client.clone())),
            GameProfile {
                id: Uuid::new_v4(),
                name: name.into(),
                properties: arc_swap::ArcSwap::default(),
                profile_actions: None,
            },
            PlayerConfig::default(),
            &world,
            GameMode::Survival,
        ));
        assert!(server.admit_player(&world, &player));
        players.push((client, player));
    }
    let [(_, departing), (client, _)] = players.as_slice() else {
        return Err("expected two Bedrock players".into());
    };
    server.initialize_scoreboard(departing);

    let id = departing.gameprofile.id;
    let list_actions = |packets: Vec<bytes::Bytes>| {
        packets
            .into_iter()
            .filter_map(|packet| {
                let mut payload = packet.as_ref();
                if VarUInt::read(&mut payload).ok()?.0 as i32 != CPlayerList::PACKET_ID {
                    return None;
                }
                let _count = VarUInt::read(&mut payload).ok()?;
                let (action, entry) = CPlayerList::read_entry_key(&mut payload)?;
                (entry == id).then_some(action)
            })
            .collect::<Vec<_>>()
    };

    let snapshot = departing.bedrock_player_list();
    World::enqueue_bedrock_player_list_entry(&server, client, departing, &snapshot);
    assert_eq!(
        list_actions(test_packets(client).await),
        [CPlayerList::ACTION_ADD]
    );

    departing.set_tab_list_listed(false);
    World::enqueue_bedrock_player_list_entry(&server, client, departing, &snapshot);
    let hidden = departing.bedrock_tab_list_update();
    assert_eq!(
        list_actions(test_packets(client).await),
        [CPlayerList::ACTION_REMOVE]
    );
    departing.set_tab_list_listed(true);
    World::enqueue_bedrock_player_list_entry(&server, client, departing, &hidden);
    assert_eq!(
        list_actions(test_packets(client).await),
        [CPlayerList::ACTION_ADD]
    );

    assert!(world.remove_player(departing, true).await.is_some());
    World::enqueue_bedrock_player_list_entry(&server, client, departing, &snapshot);
    assert_eq!(
        list_actions(test_packets(client).await),
        [CPlayerList::ACTION_REMOVE]
    );
    Ok(())
}

#[derive(Default)]
struct TogglePitches(Mutex<Vec<u32>>);

impl EventRwHandler<PacketSentEvent> for TogglePitches {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {
            let mut payload = event.payload.as_ref();
            if event.packet_id == SOUND.0
                && let Ok(id) = payload.get_var_int()
                && [
                    Sound::BlockWoodenDoorOpen,
                    Sound::BlockWoodenTrapdoorOpen,
                    Sound::BlockFenceGateOpen,
                ]
                .iter()
                .any(|sound| id.0 == i32::from(*sound as u16) + 1)
                && payload.get_var_int().is_ok()
                // Three i32 position fields and one f32 volume precede the pitch.
                && let Some(pitch) = payload.get(16..20)
                && let Ok(bytes) = <[u8; 4]>::try_from(pitch)
            {
                self.0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(u32::from_be_bytes(bytes));
            }
        })
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn wind_burst_block_toggles_draw_from_the_world_random()
-> Result<(), Box<dyn std::error::Error>> {
    use super::{BlockFlags, BlockInteraction, Explosion, LegacyRand, RandomImpl};
    use crate::{
        entity::{EntityBase, ai::test_support},
        plugin::EventPriority,
    };
    use pumpkin_data::dimension::Dimension;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, mut peer) = test_support::java_sound_recipient(&server, &world, "WindSoundTest")?;
    player
        .get_entity()
        .set_pos(pumpkin_util::math::vector3::Vector3::new(8.5, 64.0, 8.5));
    let pitches = Arc::new(TogglePitches::default());
    server
        .plugin_manager
        .register_blocking(pitches.clone(), EventPriority::Normal, None);
    let mut expected = LegacyRand::from_seed(19);
    *world
        .random
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner) = LegacyRand::from_seed(19);
    let next_draw = || {
        world
            .random
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .next_f32()
            .to_bits()
    };
    let position = BlockPos::new(0, 64, 0);
    world.level.loaded_chunks.insert(
        position.chunk_position(),
        pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
    );
    let trigger = Explosion::new(
        3.0,
        position.to_centered_f64(),
        BlockInteraction::TriggerBlock,
    );
    let keep = Explosion::new(3.0, position.to_centered_f64(), BlockInteraction::Keep);

    for block in [
        &Block::OAK_DOOR,
        &Block::OAK_TRAPDOOR,
        &Block::OAK_FENCE_GATE,
    ] {
        let initial = block.default_state.id;
        world.set_block_state(&position, initial, BlockFlags::empty());
        world
            .block_registry
            .explode(block, &world, &position, &keep);
        assert_eq!(world.get_block_state_id(&position), initial);
        assert_eq!(next_draw(), expected.next_f32().to_bits());

        world
            .block_registry
            .explode(block, &world, &position, &trigger);
        assert_ne!(world.get_block_state_id(&position), initial);
        test_support::wait_for_java_packets(&player, &mut peer).await?;
        let pitch = expected.next_f32() * 0.1 + 0.9;
        assert_eq!(
            std::mem::take(
                &mut *pitches
                    .0
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            ),
            [pitch.to_bits()],
        );
        assert_eq!(next_draw(), expected.next_f32().to_bits());
    }
    server.stop();
    server.shutdown().await;
    Ok(())
}

fn force_test_chunk(world: &super::World) {
    let chunk = Vector2::new(0, 0);
    world.level.loaded_chunks.insert(
        chunk,
        pumpkin_world::chunk::ChunkData::empty_sync(chunk.x, chunk.y),
    );
    world.set_chunk_forced_for_test(chunk, true);
}

/// Two overlapping `update_active_chunks` calls apply their full chunk changes in the order
/// they took their level changes: a later update waits for the full chunk watchers of an
/// earlier one, so the chunk ends as its last level says.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn overlapping_active_chunk_updates_apply_their_full_chunk_changes_in_order()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    force_test_chunk(&world);

    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (resume_tx, resume_rx) = std::sync::mpsc::channel::<()>();
    ACTIVE_CHUNKS_PAUSES.lock().unwrap().push((
        Arc::as_ptr(&world) as usize,
        Box::new(move || {
            let _ = entered_tx.send(());
            let _ = resume_rx.recv();
        }),
    ));
    let earlier = {
        let world = world.clone();
        tokio::task::spawn_blocking(move || world.update_active_chunks())
    };
    // The earlier update holds the change that made the chunk full.
    entered_rx.await?;
    // A tree without the hold passes the timeout below under load: check the hold itself.
    let held = matches!(
        world.full_entity_chunks.try_lock(),
        Err(std::sync::TryLockError::WouldBlock)
    );
    world.set_chunk_forced_for_test(pos, false);
    let (done_tx, mut done_rx) = tokio::sync::oneshot::channel();
    let later = {
        let world = world.clone();
        tokio::task::spawn_blocking(move || {
            world.update_active_chunks();
            let _ = done_tx.send(());
        })
    };
    // With the earlier update paused, the later one can only end by applying its change
    // first. The timeout bounds the wait; it decides nothing on a correct tree.
    let overtook = tokio::time::timeout(std::time::Duration::from_millis(500), &mut done_rx)
        .await
        .is_ok();
    resume_tx.send(())?;
    earlier.await?;
    later.await?;

    let full = world.is_entity_chunk_full(pos);
    world.level.shutdown().await;
    assert!(
        held,
        "the earlier update released the full chunks before its watchers changed"
    );
    assert!(
        !overtook,
        "the later update applied its changes before the earlier one"
    );
    assert!(
        !full,
        "the chunk left FULL, but its entity chunk is watched as full"
    );
    Ok(())
}

#[tokio::test]
async fn breeze_wind_charge_bursts_only_above_the_flight_limit()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{ai::test_support, r#type::from_type};
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let limit = Vector3::new(8.5, f64::from(world.get_top_y() + 30), 8.5);
    let spawn = || {
        from_type(
            &EntityType::BREEZE_WIND_CHARGE,
            limit,
            &world,
            Uuid::new_v4(),
        )
    };
    let unloaded = spawn();
    unloaded.tick(unloaded.as_ref(), &server);
    assert!(unloaded.get_entity().is_removed());

    force_test_chunk(&world);
    let charge = spawn();
    charge
        .get_entity()
        .set_velocity(Vector3::new(0.0, 1.0, 0.0));
    charge.tick(charge.as_ref(), &server);
    assert!(!charge.get_entity().is_removed());

    // A second move would put the cow outside the burst radius.
    charge
        .get_entity()
        .set_velocity(Vector3::new(0.0, 8.0, 0.0));
    let target = from_type(
        &EntityType::COW,
        limit.add_raw(2.0, 1.0, 0.0),
        &world,
        Uuid::new_v4(),
    );
    world.add_entity_silent(target.clone());
    charge.tick(charge.as_ref(), &server);
    assert!(charge.get_entity().is_removed());
    assert!(target.get_entity().velocity.load().x > 0.0);
    server.stop();
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn mounted_wither_ticks_in_peaceful_only_if_its_vehicle_goes_first()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{
        Entity, EntityBase, ai::test_support, boss::wither::WitherEntity, r#type::from_type,
    };
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::{Difficulty, math::vector3::Vector3};
    use std::{sync::Arc, sync::atomic::Ordering::Relaxed};

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    force_test_chunk(&world);
    let position = Vector3::new(8.5, 194.0, 8.5);

    for vehicle_first in [true, false] {
        world.set_difficulty(Difficulty::Normal);
        let boat = from_type(&EntityType::OAK_BOAT, position, &world, Uuid::new_v4());
        let wither = WitherEntity::new(Entity::new(world.clone(), position, &EntityType::WITHER));
        wither.set_invulnerable_ticks(1);
        let passenger: Arc<dyn EntityBase> = wither.clone();
        let entrants = if vehicle_first {
            [&boat, &passenger]
        } else {
            [&passenger, &boat]
        };
        for entrant in entrants {
            assert!(world.spawn_entity(entrant.clone()));
        }
        assert!(
            boat.get_entity()
                .add_passenger_forced(boat.clone(), passenger)
        );

        world.set_difficulty(Difficulty::Peaceful);
        server.tick();

        let base = wither.get_entity();
        assert_eq!(
            wither.get_invulnerable_ticks(),
            i32::from(!vehicle_first),
            "the Wither should finish charging only when its vehicle ticks first"
        );
        assert_eq!(
            base.tick_count.load(Relaxed),
            if vehicle_first { 2 } else { 1 }
        );
        assert!(world.get_entity_by_id(base.entity_id).is_none());
        world.remove_entity(boat.as_ref());
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn passenger_of_a_player_ticks_once_with_or_without_a_root_vehicle()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{EntityBase, ai::test_support, r#type::from_type};
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::math::vector3::Vector3;
    use std::{sync::Arc, sync::atomic::Ordering::Relaxed};

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    force_test_chunk(&world);
    let position = Vector3::new(8.5, 194.0, 8.5);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Notch")?;
    player.get_entity().set_pos(position);
    let player_vehicle: Arc<dyn EntityBase> = player.clone();
    let passenger = from_type(&EntityType::MARKER, position, &world, Uuid::new_v4());
    assert!(world.spawn_entity(passenger.clone()));
    assert!(
        player
            .get_entity()
            .add_passenger(player_vehicle.clone(), passenger.clone())
    );

    server.tick();
    assert_eq!(passenger.get_entity().tick_count.load(Relaxed), 1);

    let boat = from_type(&EntityType::OAK_BOAT, position, &world, Uuid::new_v4());
    assert!(world.spawn_entity(boat.clone()));
    assert!(
        boat.get_entity()
            .add_passenger(boat.clone(), player_vehicle)
    );
    server.tick();
    assert_eq!(passenger.get_entity().tick_count.load(Relaxed), 2);

    server.shutdown().await;
    Ok(())
}

fn record(uuid: Option<Uuid>, id: &str) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", id.to_string());
    if let Some(uuid) = uuid {
        nbt.put_uuid("UUID", uuid);
    }
    nbt
}

fn ids(data: &[NbtCompound]) -> Vec<&str> {
    data.iter()
        .filter_map(|record| record.get_string("id"))
        .collect()
}

#[tokio::test]
async fn free_creaking_damage_listener_changes_the_island_plan()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, EntityBase, mob::creaking::CreakingEntity};
    use crate::plugin::{
        BoxFuture, EventRwHandler, PluginManager,
        api::events::{
            EventPriority, block::block_physics::BlockPhysicsEvent,
            entity::entity_damage::EntityDamageEvent,
        },
    };
    use pumpkin_config::world::EntityIslandsConfig;
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    use std::sync::Arc;

    struct Listener;
    impl EventRwHandler<BlockPhysicsEvent> for Listener {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<crate::server::Server>,
            _event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(std::future::ready(()))
        }
    }
    impl EventRwHandler<EntityDamageEvent> for Listener {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<crate::server::Server>,
            _event: &'a mut EntityDamageEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(std::future::ready(()))
        }
    }

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let entities = (0..16)
        .map(|index| {
            let entity = Entity::new(
                world.clone(),
                Vector3::new(f64::from(index) * 256.0, 64.0, 0.0),
                if index == 0 {
                    &EntityType::CREAKING
                } else {
                    &EntityType::PIG
                },
            );
            if index == 0 {
                CreakingEntity::new(entity) as Arc<dyn EntityBase>
            } else {
                Arc::new(entity) as Arc<dyn EntityBase>
            }
        })
        .collect::<Vec<_>>();
    let tickable: Vec<_> = entities.iter().collect();
    let config = EntityIslandsConfig::default();
    let unrelated = PluginManager::new(Vec::new());
    unrelated.register_blocking::<BlockPhysicsEvent, _>(
        Arc::new(Listener),
        EventPriority::Normal,
        None,
    );
    let plan = world
        .plan_entity_islands(&unrelated, &config, &entities, &tickable, &[])
        .ok_or("separated free Creaking fixture must plan in parallel")?;
    assert!(plan.islands.len() > 1);
    let relevant = PluginManager::new(Vec::new());
    relevant.register_blocking::<EntityDamageEvent, _>(
        Arc::new(Listener),
        EventPriority::Normal,
        None,
    );
    assert!(
        world
            .plan_entity_islands(&relevant, &config, &entities, &tickable, &[])
            .is_none()
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn idle_linked_creaking_connects_attackers_to_remote_heart_readers()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, EntityBase, mob::creaking::CreakingEntity};
    use crate::plugin::PluginManager;
    use pumpkin_config::world::EntityIslandsConfig;
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let position = Vector3::new(0.5, 64.0, 0.5);
    let creaking = CreakingEntity::new(Entity::new(world.clone(), position, &EntityType::CREAKING));
    let mut entities = (0..16)
        .map(|index| {
            let x = match index {
                0 => position.x,
                1 => 50.5,
                _ => f64::from(index) * 256.0,
            };
            Arc::new(Entity::new(
                world.clone(),
                Vector3::new(x, position.y, position.z),
                &EntityType::PIG,
            )) as Arc<dyn EntityBase>
        })
        .collect::<Vec<_>>();
    entities.push(creaking.clone());
    // An idle protector can still be hit by the first ticking entity.
    let tickable: Vec<_> = entities[..16].iter().collect();
    let config = EntityIslandsConfig {
        unaudited_reach: 0.0,
        ..EntityIslandsConfig::default()
    };
    let plugins = PluginManager::new(Vec::new());
    let joined = || -> Result<bool, &'static str> {
        let plan = world
            .plan_entity_islands(&plugins, &config, &entities, &tickable, &[])
            .ok_or("fixture should have parallel islands")?;
        Ok(plan
            .islands
            .iter()
            .any(|island| island.contains(&0) && island.contains(&1)))
    };
    assert!(!joined()?);
    creaking.set_transient(BlockPos::new(30, 64, 0));
    assert!(joined()?);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn comparator_callback_updates_and_saves_a_second_chest_in_the_same_flush()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::{BlockEntity, chest::ChestBlockEntity};
    use crate::plugin::api::events::{EventPriority, block::block_physics::BlockPhysicsEvent};
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    struct FillChest {
        trigger: BlockPos,
        target: Arc<ChestBlockEntity>,
    }

    impl EventRwHandler<BlockPhysicsEvent> for FillChest {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            if event.block_pos == self.trigger {
                self.target.set_stack(0, ItemStack::new(5, &Item::DIAMOND));
                event.cancelled = true;
            }
            Box::pin(std::future::ready(()))
        }
    }

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing overworld")?;
    let chunk_pos = Vector2::new(0, 0);
    let chunk = ChunkData::empty_sync(0, 0);
    world.level.loaded_chunks.insert(chunk_pos, chunk.clone());
    let [first, second] = [3, 10].map(|x| Arc::new(ChestBlockEntity::new(BlockPos::new(x, 64, 3))));
    let trigger = first.position.add(1, 0, 0);
    let flags = BlockFlags::UPDATE_KNOWN_SHAPE | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK;
    for chest in [&first, &second] {
        world.set_block_state(&chest.position, Block::CHEST.default_state.id, flags);
        world.add_block_entity(chest.clone());
    }
    world.set_block_state(&trigger, Block::COMPARATOR.default_state.id, flags);
    server.plugin_manager.register_blocking(
        Arc::new(FillChest {
            trigger,
            target: second.clone(),
        }),
        EventPriority::Normal,
        None,
    );
    first.mark_dirty();
    world.flush_block_entities(vec![first, second.clone()]);

    assert_eq!(second.get_stack(0).item_count, 5);
    let saved = chunk
        .pending_block_entities
        .lock()
        .unwrap()
        .get(&second.position)
        .cloned()
        .ok_or("missing saved chest")?;
    let restored = ChestBlockEntity::from_nbt(&saved, second.position);
    assert_eq!(
        (
            second.is_comparator_dirty(),
            restored.get_stack(0).item_count
        ),
        (false, 5)
    );
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn delayed_chest_removal_preserves_the_replacement_inventory()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::{BlockEntity, chest::ChestBlockEntity};
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    let chunk = ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), chunk.clone());
    let copper = Block::COPPER_CHEST.default_state.id;
    let flags = BlockFlags::NOTIFY_ALL;
    world.set_block_state(&pos, Block::CHEST.default_state.id, flags);
    let change = world
        .write_block_state_if(&pos, copper, |_| true)
        .ok_or("missing chunk")?;

    // A second placement completes before the first write runs its removal callbacks.
    world.set_block_state(&pos, Block::AIR.default_state.id, flags);
    world.set_block_state(&pos, copper, flags);
    let replacement = Arc::new(ChestBlockEntity::new(pos));
    replacement.set_stack(0, ItemStack::new(5, &Item::DIAMOND));
    world.add_block_entity(replacement);
    world.on_block_state_set(&pos, change, copper, flags);

    let live = world
        .get_live_block_entity(&pos)
        .ok_or("missing replacement")?;
    assert_eq!(
        live.get_inventory()
            .ok_or("missing inventory")?
            .get_stack(0)
            .item_count,
        5
    );
    let saved = chunk
        .pending_block_entities
        .lock()
        .unwrap()
        .get(&pos)
        .cloned()
        .ok_or("missing saved chest")?;
    assert_eq!(
        ChestBlockEntity::from_nbt(&saved, pos)
            .get_stack(0)
            .item_count,
        5
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn delayed_removal_does_not_retire_a_new_heart() -> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::creaking_heart::CreakingHeartBlockEntity;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let position = BlockPos::new(8, 64, 8);
    let chunk_pos = position.chunk_position();
    let chunk = ChunkData::empty_sync(chunk_pos.x, chunk_pos.y);
    world.level.loaded_chunks.insert(chunk_pos, chunk);
    let heart = Block::CREAKING_HEART.default_state.id;
    let chest = Block::CHEST.default_state.id;
    world.set_block_state(&position, heart, BlockFlags::NOTIFY_ALL);
    let original = world
        .get_block_entity(&position)
        .ok_or("missing original heart")?;
    let replaced = world
        .write_block_state_if(&position, chest, |_| true)
        .ok_or("missing fixture chunk")?;
    assert_eq!(replaced.previous, heart);
    assert!(!world.block_entities.contains_key(&chunk_pos));
    assert_eq!(
        world.set_block_state(&position, heart, BlockFlags::NOTIFY_ALL),
        chest
    );
    let newest = world
        .get_block_entity(&position)
        .ok_or("missing new heart")?;
    world.on_block_state_set(&position, replaced, chest, BlockFlags::NOTIFY_ALL);
    let newest = newest
        .as_any()
        .downcast_ref::<CreakingHeartBlockEntity>()
        .ok_or("wrong new type")?;
    assert!(newest.destroy_protector(&world, None, None, None));
    let original = original
        .as_any()
        .downcast_ref::<CreakingHeartBlockEntity>()
        .ok_or("wrong original type")?;
    assert!(!original.destroy_protector(&world, None, None, None));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn generated_wet_veins_keep_order_across_a_missing_neighbor()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::{chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk = ChunkData::empty_sync(0, 0);
    let edge = BlockPos::new(5, 64, 8);
    let inner = BlockPos::new(7, 64, 8);
    let order = [edge, inner, edge];
    for pos in [edge, inner] {
        chunk.set_block_absolute_y(pos.0.x as usize, 64, 8, Block::WATER.default_state.id);
    }
    chunk.custom_data.lock().unwrap().put(
        VeinRules::PENDING_VEINS,
        NbtTag::LongArray(order.map(|pos| pos.as_long()).to_vec()),
    );
    world
        .level
        .loaded_chunks
        .insert(edge.chunk_position(), chunk.clone());
    let visited = std::cell::RefCell::new(Vec::new());
    world.finish_chunk_veins(&chunk, |pos| visited.borrow_mut().push(pos));
    assert!(visited.borrow().is_empty());

    world
        .level
        .loaded_chunks
        .insert(Vector2::new(-1, 0), ChunkData::empty_sync(-1, 0));
    world.finish_chunk_veins(&chunk, |pos| visited.borrow_mut().push(pos));
    assert_eq!(visited.into_inner(), order);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn generated_wet_vein_retries_an_owner_reserved_as_a_neighbor()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::WaterLikeProperties;
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::{chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules};
    use rustc_hash::FxHashSet;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let source = Block::WATER.default_state.id;
    let first = BlockPos::new(8, 64, 0);
    let second = BlockPos::new(8, 64, -16);
    let owner = ChunkData::empty_sync(0, 0);
    let north = ChunkData::empty_sync(0, -1);
    let outlet = ChunkData::empty_sync(0, -2);
    for (chunk, pos) in [(&owner, first), (&north, second)] {
        world
            .level
            .loaded_chunks
            .insert(pos.chunk_position(), chunk.clone());
        chunk.set_block_absolute_y(8, 64, 0, source);
        chunk.custom_data.lock().unwrap().put(
            VeinRules::PENDING_VEINS,
            NbtTag::LongArray(vec![pos.as_long()]),
        );
    }
    let loaded = Vector2::new(0, -2);
    world.finish_chunk_veins(&owner, |_| {
        // The last neighbor arrives while the first flow has north reserved.
        world.level.loaded_chunks.insert(loaded, outlet.clone());
        world.finish_sculk_veins(&FxHashSet::from_iter([loaded]));
        assert_eq!(
            world.get_block_state_id(&second.down()),
            Block::AIR.default_state.id
        );
    });
    world.finish_sculk_veins(&FxHashSet::default());
    let falling = WaterLikeProperties { level: 8 }.to_state_id(&Block::WATER);
    assert_eq!(world.get_block_state_id(&second.down()), falling);
    assert!(
        north
            .custom_data
            .lock()
            .unwrap()
            .get_long_array(VeinRules::PENDING_VEINS)
            .is_none()
    );
    assert!(world.wet_vein_retries.is_empty());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn generated_wet_vein_rechecks_discharged_water_after_reload()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::{
        BubbleColumnLikeProperties, SculkSensorLikeProperties, SculkShriekerLikeProperties,
        WaterLikeProperties,
    };
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::{chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules};
    use rustc_hash::FxHashSet;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk = ChunkData::empty_sync(0, 0);
    let owner = Vector2::new(0, 0);
    let mut sensor = SculkSensorLikeProperties::default(&Block::SCULK_SENSOR);
    sensor.waterlogged = true;
    let sensor = sensor.to_state_id(&Block::SCULK_SENSOR);
    let mut shrieker = SculkShriekerLikeProperties::default(&Block::SCULK_SHRIEKER);
    shrieker.waterlogged = true;
    shrieker.can_summon = true;
    let shrieker = shrieker.to_state_id(&Block::SCULK_SHRIEKER);
    let source = Block::WATER.default_state.id;
    let east = WaterLikeProperties { level: 1 }.to_state_id(&Block::WATER);
    let bubble = BubbleColumnLikeProperties { drag: true }.to_state_id(&Block::BUBBLE_COLUMN);
    let magma = Block::MAGMA_BLOCK.default_state.id;
    let stone = Block::STONE.default_state.id;
    let sculk = Block::SCULK.default_state.id;
    // One save before the first fluid tick. Enclosed growths cannot get a
    // neighbor update from an outlet, so only shape processing schedules water.
    let cases = [
        (64, sensor, sculk, sensor, east),
        (68, shrieker, sculk, shrieker, east),
        (72, source, magma, bubble, east),
        (76, source, stone, source, east),
        (80, sensor, sculk, sensor, stone),
        (84, shrieker, sculk, shrieker, stone),
    ];
    let mut marks = Vec::new();
    for (y, initial, floor, _, outlet) in cases {
        chunk.set_block_absolute_y(8, y, 8, initial);
        chunk.set_block_absolute_y(8, y - 1, 8, floor);
        for (x, z) in [(7, 8), (8, 7), (8, 9)] {
            chunk.set_block_absolute_y(x, y, z, sculk);
        }
        if outlet == stone {
            chunk.set_block_absolute_y(9, y, 8, stone);
            chunk.set_block_absolute_y(8, y + 1, 8, stone);
        }
        marks.push(BlockPos::new(8, y, 8).as_long());
    }
    chunk
        .custom_data
        .lock()
        .unwrap()
        .put(VeinRules::PENDING_VEINS, NbtTag::LongArray(marks));
    let saved = chunk.internal_to_pump_bytes()?;
    let resumed = Arc::new(ChunkData::internal_from_bytes(&saved, owner)?);
    world.level.loaded_chunks.insert(owner, resumed.clone());
    world.finish_sculk_veins(&FxHashSet::from_iter([owner]));
    for (y, _, _, expected, outlet) in cases {
        let pos = BlockPos::new(8, y, 8);
        assert_eq!(world.get_block_state_id(&pos), expected);
        assert_eq!(world.get_block_state_id(&pos.east()), outlet);
        if outlet == stone {
            assert!(world.is_fluid_tick_scheduled(&pos, &pumpkin_data::fluid::Fluid::WATER));
        }
    }
    world.finish_chunk_veins(&resumed, |_| panic!("already processed after loading"));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn generated_wet_vein_resumes_after_neighbor_unload_without_ticking_twice()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::GlowLichenLikeProperties;
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::{chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules};
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 0);
    let owner = pos.chunk_position();
    let neighbor = pos.north().chunk_position();
    let north = ChunkData::empty_sync(0, -1);
    north.set_block_absolute_y(8, 64, 15, Block::STONE.default_state.id);
    for (encode, retain, discharged) in [
        |chunk: &ChunkData| Ok(chunk.internal_to_bytes()),
        ChunkData::internal_to_pump_bytes as fn(&ChunkData) -> _,
    ]
    .into_iter()
    .flat_map(|encode| {
        [
            (encode, true, false),
            (encode, false, false),
            (encode, false, true),
        ]
    }) {
        world.level.loaded_chunks.insert(neighbor, north.clone());
        let chunk = ChunkData::empty_sync(0, 0);
        let mut wet = GlowLichenLikeProperties::default(&Block::SCULK_VEIN);
        wet.north = retain;
        wet.down = true;
        wet.waterlogged = true;
        let initial = if discharged {
            Block::WATER.default_state.id
        } else {
            wet.to_state_id(&Block::SCULK_VEIN)
        };
        chunk.set_block_absolute_y(8, 64, 0, initial);
        chunk.custom_data.lock().unwrap().put(
            VeinRules::PENDING_VEINS,
            NbtTag::LongArray(vec![pos.as_long()]),
        );
        world.level.loaded_chunks.insert(owner, chunk.clone());
        world.finish_chunk_veins(&chunk, |target| {
            let water = &pumpkin_data::fluid::Fluid::WATER;
            world
                .block_registry
                .get_pumpkin_fluid(water.id)
                .unwrap()
                .on_scheduled_tick(&world, water, &target);
            world.level.loaded_chunks.remove(&neighbor);
        });
        wet.down = false;
        let supported = if retain {
            wet.to_state_id(&Block::SCULK_VEIN)
        } else {
            Block::WATER.default_state.id
        };
        assert_eq!(world.get_block_state_id(&pos), supported);
        assert_eq!(world.get_block(&pos.down()), &Block::WATER);
        let saved = encode(&chunk)?;
        world.level.loaded_chunks.remove(&owner);
        world.level.loaded_chunks.insert(neighbor, north.clone());
        let resumed = Arc::new(ChunkData::internal_from_bytes(&saved, owner)?);
        world.level.loaded_chunks.insert(owner, resumed.clone());
        world.finish_chunk_veins(&resumed, |_| {
            panic!("flow already completed before unloading")
        });
        assert_eq!(
            world.get_block_state_id(&pos),
            if retain || discharged {
                supported
            } else {
                Block::AIR.default_state.id
            }
        );
        assert!(
            resumed
                .custom_data
                .lock()
                .unwrap()
                .get_long_array(VeinRules::PENDING_VEINS)
                .is_none()
        );
        if !retain {
            continue;
        }
        resumed.custom_data.lock().unwrap().put(
            VeinRules::PENDING_VEINS,
            NbtTag::LongArray(vec![pos.as_long()]),
        );
        world.finish_chunk_veins(&resumed, |_| {
            resumed.set_block_absolute_y(8, 64, 0, Block::STONE.default_state.id);
        });
        assert_eq!(world.get_block(&pos), &Block::STONE);
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn generated_wet_vein_handles_partial_face_removal_and_discharge()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::{GlowLichenLikeProperties, WaterLikeProperties};
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::{chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules};
    use rustc_hash::FxHashSet;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk = ChunkData::empty_sync(0, 0);
    let pos = BlockPos::new(8, 64, 8);
    let owner = pos.chunk_position();
    world.level.loaded_chunks.insert(owner, chunk.clone());
    let mut wet = GlowLichenLikeProperties::default(&Block::SCULK_VEIN);
    wet.waterlogged = true;
    wet.north = true;
    wet.down = true;
    let air = Block::AIR.default_state.id;
    let source = Block::WATER.default_state.id;
    let falling = WaterLikeProperties { level: 8 }.to_state_id(&Block::WATER);
    for (initial, expected) in [(wet.to_state_id(&Block::SCULK_VEIN), air), (source, source)] {
        chunk.set_block_absolute_y(8, 64, 8, initial);
        chunk.set_block_absolute_y(8, 63, 8, air);
        chunk.custom_data.lock().unwrap().put(
            VeinRules::PENDING_VEINS,
            NbtTag::LongArray(vec![pos.as_long()]),
        );
        world.finish_sculk_veins(&FxHashSet::from_iter([owner]));
        assert_eq!(world.get_block_state_id(&pos.down()), falling);
        assert_eq!(world.get_block_state_id(&pos), expected);
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn generated_wet_vein_defers_only_its_owner_unload() -> Result<(), Box<dyn std::error::Error>>
{
    use pumpkin_data::block_properties::{GlowLichenLikeProperties, WaterLikeProperties};
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::generation::feature::features::sculk::vein::VeinRules;
    use std::{sync::atomic::Ordering, time::Duration};

    let folder = tempfile::tempdir()?;
    let pos = BlockPos::new(3960, 160, 2472);
    let owner = pos.chunk_position();
    let other = Vector2::new(owner.x + 1, owner.y);
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing overworld")?;
    set_test_ticket(&world, owner, true);
    set_test_ticket(&world, other, true);
    let chunk = world.level.get_or_fetch_chunk(owner, Arc::clone).await;
    world.level.get_or_fetch_chunk(other, |_| ()).await;
    let mut wet = GlowLichenLikeProperties::default(&Block::SCULK_VEIN);
    wet.down = true;
    wet.waterlogged = true;
    chunk.set_block_absolute_y(8, 160, 8, wet.to_state_id(&Block::SCULK_VEIN));
    chunk.set_block_absolute_y(8, 159, 8, Block::AIR.default_state.id);
    chunk.custom_data.lock().unwrap().put(
        VeinRules::PENDING_VEINS,
        NbtTag::LongArray(vec![pos.as_long()]),
    );
    chunk.mark_dirty(true);

    // Pause after the fluid changes the world, before the final shape write.
    let (flowed, mut barrier) = tokio::sync::mpsc::unbounded_channel();
    let (resume, paused) = std::sync::mpsc::channel();
    let worker = world.clone();
    let flow = tokio::task::spawn_blocking(move || {
        worker.finish_chunk_veins(&chunk, |target| {
            let water = &pumpkin_data::fluid::Fluid::WATER;
            worker
                .block_registry
                .get_pumpkin_fluid(water.id)
                .unwrap()
                .on_scheduled_tick(&worker, water, &target);
            flowed.send(()).unwrap();
            paused.recv_timeout(Duration::from_secs(10)).unwrap();
        });
    });
    tokio::time::timeout(Duration::from_secs(5), barrier.recv())
        .await?
        .ok_or("missing water update")?;
    set_test_ticket(&world, owner, false);
    set_test_ticket(&world, other, false);
    world.level.should_unload.store(true, Ordering::Relaxed);
    world.level.level_channel.notify();
    wait_until(Duration::from_secs(5), || {
        !world.level.is_chunk_loaded(&other)
    })
    .await?;
    assert!(world.level.is_chunk_loaded(&owner));
    resume.send(())?;
    flow.await?;
    wait_until(Duration::from_secs(5), || {
        !world.level.is_chunk_loaded(&owner)
    })
    .await?;
    server.shutdown().await;

    let reopened = crate::entity::ai::test_support::server(&folder).await?;
    let next = reopened
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing reopened overworld")?;
    set_test_ticket(&next, owner, true);
    let resumed = next.level.get_or_fetch_chunk(owner, Arc::clone).await;
    assert!(
        resumed
            .custom_data
            .lock()
            .unwrap()
            .get_long_array(VeinRules::PENDING_VEINS)
            .is_none()
    );
    assert_eq!(next.get_block_state_id(&pos), Block::AIR.default_state.id);
    assert_eq!(
        next.get_block_state_id(&pos.down()),
        WaterLikeProperties { level: 8 }.to_state_id(&Block::WATER)
    );
    reopened.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn generated_wet_vein_releases_neighbors_after_reservation_conflict()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::{chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(0, 64, 0);
    let owner = ChunkData::empty_sync(0, 0);
    let north = ChunkData::empty_sync(0, -1);
    let west = ChunkData::empty_sync(-1, 0);
    let corner = ChunkData::empty_sync(-1, -1);
    for chunk in [&owner, &corner, &west, &north] {
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(chunk.x, chunk.z), chunk.clone());
    }
    owner.set_block_absolute_y(0, 64, 0, Block::WATER.default_state.id);
    owner.custom_data.lock().unwrap().put(
        VeinRules::PENDING_VEINS,
        NbtTag::LongArray(vec![pos.as_long()]),
    );
    let conflict = world.level.reserve_vein_owner(&north).unwrap();
    world.finish_chunk_veins(&owner, |_| panic!("flow started without its neighbors"));
    assert!(world.level.reserve_vein_owner(&west).is_some());
    assert!(world.level.reserve_vein_owner(&corner).is_some());
    drop(conflict);

    let called = std::cell::Cell::new(false);
    world.finish_chunk_veins(&owner, |_| {
        assert!(world.level.reserve_vein_owner(&north).is_none());
        assert!(!called.replace(true));
    });
    assert!(called.get());
    assert!(world.level.reserve_vein_owner(&north).is_some());
    assert!(world.level.reserve_vein_owner(&owner).is_some());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn generated_wet_vein_ticks_before_shape_update_after_neighbor_load()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::{GlowLichenLikeProperties, WaterLikeProperties};
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::{chunk::ChunkData, generation::feature::features::sculk::vein::VeinRules};
    use rustc_hash::FxHashSet;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 0);
    let owner = pos.chunk_position();
    let neighbor = pos.north().chunk_position();
    for hole in [true, false] {
        for retain in [true, false] {
            let chunk = ChunkData::empty_sync(0, 0);
            let mut vein = GlowLichenLikeProperties::default(&Block::SCULK_VEIN);
            vein.waterlogged = true;
            vein.down = hole || retain;
            vein.north = !hole || retain;
            let initial = vein.to_state_id(&Block::SCULK_VEIN);
            chunk.set_block_absolute_y(8, 64, 0, initial);
            let stone = Block::STONE.default_state.id;
            let air = Block::AIR.default_state.id;
            chunk.set_block_absolute_y(7, 64, 0, stone);
            chunk.set_block_absolute_y(8, 64, 1, stone);
            if !hole {
                chunk.set_block_absolute_y(8, 63, 0, stone);
                chunk.set_block_absolute_y(9, 63, 0, stone);
            }
            chunk.custom_data.lock().unwrap().put(
                VeinRules::PENDING_VEINS,
                NbtTag::LongArray(vec![pos.as_long()]),
            );
            world.level.loaded_chunks.insert(owner, chunk.clone());
            world.finish_sculk_veins(&FxHashSet::from_iter([owner]));
            assert_eq!(world.get_block_state_id(&pos), initial);
            assert_eq!(world.get_block_state_id(&pos.east()), air);

            let saved = chunk.internal_to_bytes();
            let resumed = Arc::new(ChunkData::internal_from_bytes(&saved, owner)?);
            world.level.loaded_chunks.insert(owner, resumed.clone());
            let north = ChunkData::empty_sync(0, -1);
            if hole {
                north.set_block_absolute_y(8, 64, 15, stone);
            } else {
                north.set_block_absolute_y(8, 63, 15, stone);
            }
            world.level.loaded_chunks.insert(neighbor, north);
            let outlet = if hole { pos.down() } else { pos.east() };
            world.set_block_light_level(&outlet, 12);
            assert_eq!(world.get_block_light_level(&outlet), Some(12));
            // The fork ticks a chunk only at its loading level: the forced ticket gives it.
            world.set_chunk_forced_for_test(neighbor, true);
            world.update_active_chunks();

            let water = WaterLikeProperties {
                level: if hole { 8 } else { 1 },
            }
            .to_state_id(&Block::WATER);
            vein.down = !hole;
            vein.north = hole;
            assert_eq!(
                world.get_block_state_id(&pos),
                if retain {
                    vein.to_state_id(&Block::SCULK_VEIN)
                } else {
                    air
                }
            );
            assert_eq!(
                world.get_block_state_id(&pos.down()),
                if hole { water } else { stone }
            );
            assert_eq!(
                world.get_block_state_id(&pos.north()),
                if hole { stone } else { water }
            );
            assert_eq!(
                world.get_block_state_id(&pos.east()),
                if hole { air } else { water }
            );
            world.level.light_engine.drain_queued(&world.level);
            assert_eq!(world.get_block_light_level(&outlet), Some(0));
            assert!(
                resumed
                    .custom_data
                    .lock()
                    .unwrap()
                    .get_long_array(VeinRules::PENDING_VEINS)
                    .is_none()
            );
            resumed.set_block_absolute_y(8, 64, 0, initial);
            world.finish_sculk_veins(&FxHashSet::from_iter([owner]));
            assert_eq!(world.get_block_state_id(&pos), initial);
            world.set_chunk_forced_for_test(neighbor, false);
            world.update_active_chunks();
            world.level.loaded_chunks.remove(&neighbor);
            world.level.loaded_chunks.remove(&owner);
        }
    }
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn heart_replacement_keeps_the_updated_furnace_state()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::FurnaceLikeProperties;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    let chunk = ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), chunk.clone());
    world.set_block_state(
        &pos,
        Block::CREAKING_HEART.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let detached = world.get_block_entity(&pos).ok_or("missing heart")?;
    let furnace = Block::FURNACE.default_state.id;
    let change = world
        .write_block_state_if(&pos, furnace, |_| true)
        .ok_or("missing chunk")?;
    let mut props = FurnaceLikeProperties::from_state_id(furnace);
    props.lit = true;
    let lit = props.to_state_id(&Block::FURNACE);
    world.set_block_state(&pos, lit, BlockFlags::NOTIFY_ALL);
    world.on_block_state_set(&pos, change, furnace, BlockFlags::NOTIFY_ALL);
    assert_eq!(world.get_block_state_id(&pos), lit);
    let placed = world.get_live_block_entity(&pos).ok_or("missing furnace")?;
    assert_eq!(placed.resource_location(), "minecraft:furnace");

    // A late migration snapshot must not restore the removed heart.
    world.update_block_entity(&detached);
    assert!(
        chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&pos)
            .is_none_or(|nbt| nbt.get_string("id") == Some(placed.resource_location()))
    );
    // A listener that placed a whole new furnace already initialized its inventory.
    world.set_block_state(
        &pos,
        Block::CREAKING_HEART.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let change = world
        .write_block_state_if(&pos, furnace, |_| true)
        .ok_or("missing chunk")?;
    world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
    world.set_block_state(&pos, lit, BlockFlags::NOTIFY_ALL);
    let nested = world
        .get_live_block_entity(&pos)
        .ok_or("missing nested furnace")?;
    world.on_block_state_set(&pos, change, furnace, BlockFlags::NOTIFY_ALL);
    assert!(
        world
            .get_live_block_entity(&pos)
            .is_some_and(|live| std::sync::Arc::ptr_eq(&live, &nested))
    );
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn summon_updates_support_only_after_the_last_write_succeeds()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let arm = BlockPos::new(7, 65, 8);
    let other = BlockPos::new(9, 65, 8);
    world
        .level
        .loaded_chunks
        .insert(arm.chunk_position(), ChunkData::empty_sync(0, 0));
    let iron = Block::IRON_BLOCK.default_state.id;
    let torch = Block::TORCH.default_state.id;
    world.set_block_state(&arm, iron, BlockFlags::NOTIFY_ALL);
    world.set_block_state(&arm.up(), torch, BlockFlags::NOTIFY_ALL);
    let cells = [(arm, iron), (other, iron)];
    assert!(!world.clear_summon_blocks(&cells));
    assert_eq!(world.get_block_state_id(&arm), iron);
    assert_eq!(world.get_block_state_id(&arm.up()), torch);

    world.set_block_state(&other, iron, BlockFlags::NOTIFY_ALL);
    assert!(world.clear_summon_blocks(&cells));
    assert!(world.get_block_state(&arm.up()).is_air());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn heart_removal_updates_support_after_a_silent_replacement()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    let above = BlockPos::new(8, 65, 8);
    world
        .level
        .loaded_chunks
        .insert(pos.chunk_position(), ChunkData::empty_sync(0, 0));
    world.set_block_state(
        &pos,
        Block::CREAKING_HEART.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    world.set_block_state(
        &above,
        Block::TORCH.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    let air = Block::AIR.default_state.id;
    let change = world
        .write_block_state_if(&pos, air, |_| true)
        .ok_or("missing chunk")?;
    world.set_block_state(
        &pos,
        Block::CAVE_AIR.default_state.id,
        BlockFlags::UPDATE_KNOWN_SHAPE,
    );
    assert_eq!(world.get_block(&above), &Block::TORCH);
    world.on_block_state_set(&pos, change, air, BlockFlags::NOTIFY_ALL);
    assert_eq!(world.get_block(&pos), &Block::CAVE_AIR);
    assert!(world.get_block_state(&above).is_air());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn suspended_creaking_releases_pending_home_ticket() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::entity::{
        Entity, EntityBase,
        mob::{Mob, creaking::CreakingEntity},
    };
    use pumpkin_data::entity::EntityType;
    use pumpkin_world::chunk::ChunkData;
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(0, 64, 0);
    let chunk = pos.chunk_position();
    let home = BlockPos::new(32, 64, 0);
    world
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(0, 0));
    world.level.mark_chunks_as_newly_watched(&[chunk]);
    let protector = CreakingEntity::new(Entity::new(
        world.clone(),
        pos.to_centered_f64(),
        &EntityType::CREAKING,
    ));
    protector.set_transient(home);
    let entities: [Arc<dyn EntityBase>; 1] = [protector.clone()];
    let mut active = rustc_hash::FxHashSet::default();
    active.insert(chunk);
    assert_eq!(world.tickable_entities(&entities, &active).len(), 1);
    assert!(!protector.prepare_mob_tick());
    assert!(world.level.is_chunk_retained(&home.chunk_position()));

    active.clear();
    let other_folder = tempfile::tempdir()?;
    let other = crate::entity::ai::test_support::world(&other_folder);
    assert!(other.tickable_entities(&entities, &active).is_empty());
    assert!(world.level.is_chunk_retained(&home.chunk_position()));
    other.level.shutdown().await;
    assert!(world.tickable_entities(&entities, &active).is_empty());
    assert!(world.level.is_chunk_retained(&chunk));
    assert!(!world.level.is_chunk_retained(&home.chunk_position()));

    active.insert(chunk);
    assert_eq!(world.tickable_entities(&entities, &active).len(), 1);
    assert!(!protector.prepare_mob_tick());
    assert!(world.level.is_chunk_retained(&home.chunk_position()));
    protector.release_chunk_tickets();
    world.level.shutdown().await;
    Ok(())
}

async fn wait_for_entities(
    world: &super::World,
    chunk: Vector2<i32>,
) -> Result<(), tokio::time::error::Elapsed> {
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while !world.level.live_entity_chunk_positions().contains(&chunk) {
            tokio::task::yield_now().await;
        }
    })
    .await
}

#[tokio::test]
async fn pistons_finish_in_the_block_ticking_ring() -> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::{FacingExt, block_properties::StickyPistonLikeProperties};
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    // Vanilla `shouldTickBlocksAt` reaches one chunk past entity ticking, for block events
    // and block entities.
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let active: Arc<rustc_hash::FxHashSet<_>> =
        Arc::new(std::iter::once(Vector2::new(0, 0)).collect());
    let block_ticking: Arc<rustc_hash::FxHashSet<_>> = Arc::new(
        (-1..=1)
            .flat_map(|x| (-1..=1).map(move |z| Vector2::new(x, z)))
            .collect(),
    );
    *world.active_chunks.write().map_err(|_| "active chunks")? = active.clone();
    *world
        .block_ticking_chunks
        .write()
        .map_err(|_| "block ticking chunks")? = block_ticking.clone();
    let state = Block::PISTON.default_state.id;
    let facing = StickyPistonLikeProperties::from_state_id(state)
        .facing
        .to_block_direction();
    let (ring, beyond) = (BlockPos::new(24, 64, 8), BlockPos::new(40, 64, 8));
    for pos in [ring, beyond] {
        let chunk = pos.chunk_position();
        world
            .level
            .insert_loaded_chunk(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
        world.set_block_state(&pos, state, BlockFlags::empty());
        let power = pos.offset(facing.opposite().to_offset());
        world.set_block_state(
            &power,
            Block::REDSTONE_BLOCK.default_state.id,
            BlockFlags::empty(),
        );
        world.add_synced_block_event(pos, &Block::PISTON, 0, facing.to_index());
    }
    world.flush_synced_block_events();
    let waiting: Vec<_> = world
        .synced_block_event_queue
        .lock()
        .map_err(|_| "block events")?
        .iter()
        .map(|event| event.pos)
        .collect();
    assert_eq!(waiting, [beyond]);

    let head = ring.offset(facing.to_offset());
    assert_eq!(world.get_block(&head), &Block::MOVING_PISTON);
    assert!(world.block_entities_to_tick(&block_ticking).is_empty());
    crate::entity::ai::test_support::load_entities(&world, head.chunk_position());
    assert!(world.block_entities_to_tick(&block_ticking).is_empty());
    world.level.get_tick_data(
        &mut pumpkin_world::level::TickData::default(),
        &active,
        &block_ticking,
        0,
    );
    for _ in 0..3 {
        let ticking = world.block_entities_to_tick(&block_ticking);
        world.moving_blocks.tick(&world, ticking.iter().collect());
    }
    assert_eq!(world.get_block(&head), &Block::PISTON_HEAD);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn saved_moving_blocks_resume_in_the_block_ticking_ring()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_world::chunk::ChunkData;

    // Vanilla creates the block entities of every loaded chunk, also in the ring.
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    world.set_chunk_forced_for_test(Vector2::new(0, 0), true);
    world.update_active_chunks();

    let pos = BlockPos::new(24, 64, 8);
    let chunk = ChunkData::empty_sync(1, 0);
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", crate::world::PistonBlockEntity::ID.to_string());
    nbt.put_int("x", pos.0.x);
    nbt.put_int("y", pos.0.y);
    nbt.put_int("z", pos.0.z);
    chunk
        .pending_block_entities
        .lock()
        .map_err(|_| "block entities")?
        .insert(pos, nbt);
    world.level.insert_loaded_chunk(pos.chunk_position(), chunk);
    world
        .level
        .set_block_state(&pos, Block::MOVING_PISTON.default_state.id);
    world.update_active_chunks();

    let active = world
        .active_chunks
        .read()
        .map_err(|_| "active chunks")?
        .clone();
    let block_ticking = world
        .block_ticking_chunks
        .read()
        .map_err(|_| "block ticking chunks")?
        .clone();
    assert!(!active.contains(&pos.chunk_position()));
    assert!(block_ticking.contains(&pos.chunk_position()));
    assert!(world.block_entities_to_tick(&block_ticking).is_empty());
    wait_for_entities(&world, pos.chunk_position()).await?;
    assert!(world.block_entities_to_tick(&block_ticking).is_empty());
    world.level.get_tick_data(
        &mut pumpkin_world::level::TickData::default(),
        &active,
        &block_ticking,
        0,
    );
    let ticking = world.block_entities_to_tick(&block_ticking);
    assert_eq!(ticking.len(), 1);
    assert_eq!(ticking[0].get_position(), pos);
    for _ in 0..3 {
        let ticking = world.block_entities_to_tick(&block_ticking);
        world.moving_blocks.tick(&world, ticking.iter().collect());
    }
    assert_ne!(world.get_block(&pos), &Block::MOVING_PISTON);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn moving_block_keeps_its_entity_when_the_chunk_unloads()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::world::PistonBlockEntity;
    use pumpkin_data::BlockDirection;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let pos = BlockPos::new(8, 64, 8);
    let chunk_pos = pos.chunk_position();
    let chunk = ChunkData::empty_sync(chunk_pos.x, chunk_pos.y);
    let stone = Block::STONE.default_state;
    let is_saved = || {
        chunk
            .pending_block_entities
            .lock()
            .is_ok_and(|saved| saved.contains_key(&pos))
    };

    world.level.insert_loaded_chunk(chunk_pos, chunk.clone());
    world
        .level
        .set_block_state(&pos, Block::MOVING_PISTON.default_state.id);
    let moving = PistonBlockEntity::new(pos, stone, BlockDirection::Up, true, false);
    moving.current_progress.store(1.0);
    world.add_block_entity(Arc::new(moving));

    // The chunk unloads while the final state is worked out.
    assert!(
        !world.finish_moving_block(&pos, BlockFlags::NOTIFY_ALL, || {
            world.level.loaded_chunks.remove(&chunk_pos);
            stone.id
        })
    );
    world.sync_block_entities_to_chunk(&chunk, true);
    assert!(is_saved(), "the saved moving block lost its entity");

    world.level.insert_loaded_chunk(chunk_pos, chunk.clone());
    world.restore_moving_blocks(chunk_pos);
    for _ in 0..3 {
        let live = world.get_live_block_entity(&pos);
        world.moving_blocks.tick(&world, live.iter().collect());
    }
    assert_eq!(world.get_block(&pos), &Block::STONE);
    assert!(!is_saved());
    assert!(world.get_live_block_entity(&pos).is_none());
    assert!(world.moving_blocks.is_empty());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn scheduled_ticks_load_entities_outside_player_view()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world;
    use pumpkin_world::{chunk::ChunkData, tick::TickPriority, world::BlockFlags};

    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    let pos = BlockPos::new(97, 64, 1);
    let chunk = pos.chunk_position();
    world
        .level
        .insert_loaded_chunk(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
    world.set_chunk_forced_for_test(chunk, true);
    world.update_active_chunks();
    world.set_block_state(&pos, Block::OBSERVER.default_state.id, BlockFlags::empty());
    world.schedule_block_tick(&Block::OBSERVER, pos, 1, TickPriority::Normal);
    world.tick_chunks();
    assert!(world.is_block_tick_scheduled(&pos, &Block::OBSERVER));

    wait_for_entities(&world, chunk).await?;
    world.tick_chunks();
    let state = world.get_block_state_id(&pos);
    assert!(pumpkin_data::block_properties::ObserverLikeProperties::from_state_id(state).powered);
    // In the block ticking ring the chunk is still full, so its entities stay live.
    world.set_chunk_forced_for_test(chunk.add_raw(1, 0), true);
    world.set_chunk_forced_for_test(chunk, false);
    world.update_active_chunks();
    world.remove_entities_in_chunks([chunk]).await;
    assert!(world.level.live_entity_chunk_positions().contains(&chunk));
    world.set_chunk_forced_for_test(chunk.add_raw(1, 0), false);
    world.update_active_chunks();
    assert!(world.entity_chunks_to_clean().contains(&chunk));
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn chunks_stay_loaded_while_scheduled_ticks_run() -> Result<(), Box<dyn std::error::Error>> {
    use crate::plugin::api::events::{EventPriority, block::block_physics::BlockPhysicsEvent};
    use pumpkin_world::{chunk::ChunkData, tick::TickPriority, world::BlockFlags};

    /// Records from inside the observer tick whether the scheduler may unload chunks.
    struct Probe(Arc<Mutex<Vec<bool>>>);

    impl EventRwHandler<BlockPhysicsEvent> for Probe {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut BlockPhysicsEvent,
        ) -> BoxFuture<'a, ()> {
            self.0
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .push(event.world.level.unloads_held());
            Box::pin(std::future::ready(()))
        }
    }

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing overworld")?;
    let pos = BlockPos::new(1, 64, 1);
    let chunk = pos.chunk_position();
    world
        .level
        .insert_loaded_chunk(chunk, ChunkData::empty_sync(chunk.x, chunk.y));
    world.set_chunk_forced_for_test(chunk, true);
    world.update_active_chunks();
    world
        .level
        .load_entity_chunk(chunk)
        .await
        .ok_or("entity chunk")?;
    world.set_block_state(&pos, Block::OBSERVER.default_state.id, BlockFlags::empty());
    let held = Arc::new(Mutex::new(Vec::new()));
    server.plugin_manager.register_blocking(
        Arc::new(Probe(held.clone())),
        EventPriority::Normal,
        None,
    );

    world.schedule_block_tick(&Block::OBSERVER, pos, 1, TickPriority::Normal);
    let recorded = || {
        held.lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone()
    };
    // Block ticks wait until the entity chunk is ready.
    tokio::time::timeout(std::time::Duration::from_secs(10), async {
        while recorded().is_empty() {
            world.tick_chunks();
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    })
    .await?;
    let held = recorded();
    assert!(
        held.iter().all(|&held| held),
        "unloads were allowed mid-dispatch"
    );
    assert!(!world.level.unloads_held());
    server.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn observer_pulse_survives_a_save_and_reload_mid_tick()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::{load_entities, world as test_world};
    use crate::world::World;
    use pumpkin_data::block_properties::{Facing, ObserverLikeProperties};
    use pumpkin_world::{
        chunk::{ChunkData, format::anvil::SingleChunkDataSerializer},
        world::BlockFlags,
    };

    let pos = Vector2::new(0, 0);
    let target = BlockPos::new(1, 64, 1);
    let observer = BlockPos::new(1, 64, 2);
    let force = |world: &Arc<World>| {
        world.set_chunk_forced_for_test(pos, true);
        world.update_active_chunks();
        load_entities(world, pos);
    };

    let saved = {
        let folder = tempfile::tempdir()?;
        let world = test_world(&folder);
        let chunk = ChunkData::empty_sync(0, 0);
        world.level.loaded_chunks.insert(pos, chunk.clone());
        force(&world);
        let mut props = ObserverLikeProperties::default(&Block::OBSERVER);
        props.facing = Facing::North;
        world.set_block_state(&target, Block::STONE.default_state.id, BlockFlags::empty());
        world.set_block_state(
            &observer,
            props.to_state_id(&Block::OBSERVER),
            BlockFlags::empty(),
        );
        world.set_block_state(
            &target,
            Block::DIRT.default_state.id,
            BlockFlags::NOTIFY_ALL,
        );
        assert!(world.is_block_tick_scheduled(&observer, &Block::OBSERVER));
        // One of the two ticks passes, then the chunk is saved and the level closes.
        world.tick_chunks();
        assert!(world.is_block_tick_scheduled(&observer, &Block::OBSERVER));
        let saved = chunk.to_pump_bytes()?;
        world.level.shutdown().await;
        saved
    };

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let loaded = ChunkData::from_bytes(&saved, pos)?;
    world.level.insert_loaded_chunk(pos, Arc::new(loaded));
    // Takes the load notice, which registers the saved tick.
    force(&world);
    let trace: Vec<bool> = (0..6)
        .map(|_| {
            world.tick_chunks();
            ObserverLikeProperties::from_state_id(world.get_block_state_id(&observer)).powered
        })
        .collect();
    // The remaining tick runs first, then the 2 tick pulse ends.
    assert_eq!(trace, [true, true, false, false, false, false]);
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn reloaded_heart_retry_runs_without_another_neighbor_update()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::load_entities;
    use pumpkin_data::block_properties::{
        Axis, CreakingHeartLikeProperties, CreakingHeartState, PaleOakWoodLikeProperties,
    };
    use pumpkin_world::{
        chunk::{ChunkData, format::anvil::SingleChunkDataSerializer},
        tick::TickPriority,
    };

    let pos = BlockPos::new(15, 64, 8);
    let chunk_pos = pos.chunk_position();
    let log = PaleOakWoodLikeProperties { axis: Axis::X }.to_state_id(&Block::PALE_OAK_LOG);
    let (drained, saved) = {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let chunk = ChunkData::empty_sync(0, 0);
        let heart = CreakingHeartLikeProperties {
            axis: Axis::X,
            natural: true,
            creaking_heart_state: CreakingHeartState::Uprooted,
        };
        chunk.set_block_absolute_y(14, 64, 8, log);
        chunk.set_block_absolute_y(15, 64, 8, heart.to_state_id(&Block::CREAKING_HEART));
        world.level.loaded_chunks.insert(chunk_pos, chunk.clone());
        load_entities(&world, chunk_pos);
        chunk.mark_dirty(false);
        world.level.schedule_persistent_block_tick(
            &Block::CREAKING_HEART,
            pos,
            1,
            TickPriority::Normal,
        );
        assert!(chunk.is_dirty());
        world.tick_chunks();
        let mut due = pumpkin_world::level::TickData::default();
        world.level.get_tick_data(
            &mut due,
            &rustc_hash::FxHashSet::default(),
            &std::iter::once(chunk_pos).collect(),
            0,
        );
        let [check] = due.block_ticks.as_slice() else {
            return Err("expected exactly one heart check".into());
        };
        assert_eq!(check.position, pos);
        assert_eq!(check.value, &Block::CREAKING_HEART);

        // The save worker clears dirty before serializing. Pause dispatch until
        // this snapshot has missed the drained check.
        chunk.mark_dirty(false);
        let snapshot = ChunkData::from_bytes(&chunk.to_pump_bytes()?, chunk_pos)?;
        assert!(!snapshot.block_ticks.is_scheduled(pos, check.value));
        assert!(!chunk.is_dirty());
        world
            .block_registry
            .get_pumpkin_block(check.value.id)
            .ok_or("missing heart behavior")?
            .on_scheduled_tick(crate::block::OnScheduledTickArgs {
                world: &world,
                block: check.value,
                state_id: world.get_block_state_id(&check.position),
                position: &check.position,
            });
        assert!(world.is_block_tick_scheduled(&pos, check.value));
        assert!(
            chunk.is_dirty(),
            "the retry must supersede the empty snapshot"
        );
        let saved = chunk.to_pump_bytes()?;
        world.level.shutdown().await;
        (snapshot, saved)
    };

    let retried = ChunkData::from_bytes(&saved, chunk_pos)?;
    assert!(
        retried
            .block_ticks
            .is_scheduled(pos, &Block::CREAKING_HEART)
    );
    for chunk in [drained, retried] {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        world
            .level
            .loaded_chunks
            .insert(chunk_pos, std::sync::Arc::new(chunk));
        // The forced ticket gives the loading level that block ticking needs.
        world.set_chunk_forced_for_test(chunk_pos, true);
        world.update_active_chunks();
        load_entities(&world, chunk_pos);
        let neighbor = ChunkData::empty_sync(1, 0);
        neighbor.set_block_absolute_y(0, 64, 8, log);
        world
            .level
            .loaded_chunks
            .insert(pos.east().chunk_position(), neighbor);
        for _ in 0..20 {
            world.tick_chunks();
        }
        let state = CreakingHeartLikeProperties::from_state_id(world.get_block_state_id(&pos));
        assert_eq!(state.creaking_heart_state, CreakingHeartState::Dormant);
        world.level.shutdown().await;
    }
    Ok(())
}

#[tokio::test]
async fn recovered_natural_heart_ticks_without_a_block_entity_lookup()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::{CreakingHeartLikeProperties, CreakingHeartState};
    use pumpkin_nbt::Nbt;
    use pumpkin_world::chunk::{
        ChunkData,
        format::anvil::{SingleChunkDataSerializer, WORLD_DATA_VERSION},
    };

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk_pos = Vector2::new(0, 0);
    let position = BlockPos::new(8, 64, 8);
    let mut legacy = NbtCompound::new();
    legacy.put_int("DataVersion", WORLD_DATA_VERSION);
    legacy.put_int("xPos", chunk_pos.x);
    legacy.put_int("zPos", chunk_pos.y);
    legacy.put_int("yPos", 0);
    legacy.put_string("Status", "minecraft:full".to_string());
    let mut section = NbtCompound::new();
    section.put_int("Y", 4);
    legacy.put_list(
        "sections",
        vec![pumpkin_nbt::tag::NbtTag::Compound(section)],
    );
    let chunk = ChunkData::from_bytes(&Nbt::from(legacy).write(), chunk_pos)?;
    let mut props = CreakingHeartLikeProperties::default(&Block::CREAKING_HEART);
    props.creaking_heart_state = CreakingHeartState::Dormant;
    props.natural = true;
    let state = props.to_state_id(&Block::CREAKING_HEART);
    chunk.set_block_absolute_y(8, 64, 8, state);
    let chunk = std::sync::Arc::new(chunk);
    assert!(
        chunk
            .pending_block_entities
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    );
    world.level.loaded_chunks.insert(chunk_pos, chunk);
    assert_eq!(world.get_block_state_id(&position), state);
    assert_eq!(world.get_block(&position.up()), &Block::AIR);
    assert_eq!(world.get_block(&position.down()), &Block::AIR);

    // The forced ticket gives the loading level that block ticking needs.
    world.set_chunk_forced_for_test(chunk_pos, true);
    world.update_active_chunks();
    let heart = world
        .block_entities
        .get(&chunk_pos)
        .and_then(|entities| entities.get(&position).cloned())
        .ok_or("migration must register the heart before any lookup")?;
    heart.tick(&world);
    heart.tick(&world);
    let updated = world.get_block_state_id(&position);
    assert_eq!(
        CreakingHeartLikeProperties::from_state_id(updated).creaking_heart_state,
        CreakingHeartState::Uprooted
    );
    world.level.shutdown().await;
    Ok(())
}

#[test]
fn merge_entity_records_replaces_everything_in_a_live_chunk() {
    let stale = Uuid::from_u128(1);
    let fresh = Uuid::from_u128(2);
    let mut data = vec![record(Some(stale), "minecraft:piglin")];

    merge_entity_records(
        &mut data,
        true,
        vec![record(Some(fresh), "minecraft:zombie")],
    );

    assert_eq!(ids(&data), ["minecraft:zombie"]);
    assert_eq!(data[0].get_uuid("UUID"), Some(fresh));
}

#[test]
fn merge_entity_records_empties_a_live_chunk_with_no_entities_left() {
    let mut data = vec![
        record(Some(Uuid::from_u128(1)), "minecraft:piglin"),
        record(Some(Uuid::from_u128(2)), "minecraft:zombie"),
    ];

    merge_entity_records(&mut data, true, Vec::new());

    assert!(data.is_empty());
}

#[test]
fn merge_entity_records_keeps_unspawned_records_of_a_dormant_chunk() {
    let dormant = Uuid::from_u128(1);
    let mut data = vec![record(Some(dormant), "minecraft:piglin")];

    merge_entity_records(
        &mut data,
        false,
        vec![record(Some(Uuid::from_u128(2)), "minecraft:zombie")],
    );

    assert_eq!(ids(&data), ["minecraft:piglin", "minecraft:zombie"]);
}

#[test]
fn merge_entity_records_replaces_a_same_uuid_record_of_a_dormant_chunk() {
    let shared = Uuid::from_u128(1);
    let mut data = vec![
        record(Some(shared), "minecraft:piglin"),
        record(Some(Uuid::from_u128(2)), "minecraft:zombie"),
    ];

    merge_entity_records(
        &mut data,
        false,
        vec![record(Some(shared), "minecraft:hoglin")],
    );

    assert_eq!(ids(&data), ["minecraft:zombie", "minecraft:hoglin"]);
    assert_eq!(
        data.iter()
            .filter(|r| r.get_uuid("UUID") == Some(shared))
            .count(),
        1
    );
}

#[test]
fn merge_entity_records_never_matches_a_record_without_a_uuid() {
    let mut data = vec![record(None, "minecraft:piglin")];

    merge_entity_records(&mut data, false, vec![record(None, "minecraft:zombie")]);

    assert_eq!(ids(&data), ["minecraft:piglin", "minecraft:zombie"]);
}

#[test]
fn merge_entity_records_is_idempotent_on_a_dormant_chunk() {
    let uuid = Uuid::from_u128(1);
    let mut data = Vec::new();

    for _ in 0..3 {
        merge_entity_records(
            &mut data,
            false,
            vec![record(Some(uuid), "minecraft:piglin")],
        );
    }

    assert_eq!(ids(&data), ["minecraft:piglin"]);
}

#[test]
fn a_block_that_is_not_legacy_solid_still_collides() {
    let pos = BlockPos::new(3, 64, 3);
    let on_carpet = pumpkin_util::math::boundingbox::BoundingBox::new(
        pumpkin_util::math::vector3::Vector3::new(3.2, 64.0, 3.2),
        pumpkin_util::math::vector3::Vector3::new(3.8, 64.5, 3.8),
    );
    let carpet = Block::WHITE_CARPET.default_state;
    assert!(!carpet.is_solid());
    assert!(super::World::check_collision(
        &on_carpet,
        pos,
        carpet,
        None,
        false,
        |_| ()
    ));
    let above_carpet = on_carpet.shift(pumpkin_util::math::vector3::Vector3::new(0.0, 0.1, 0.0));
    assert!(!super::World::check_collision(
        &above_carpet,
        pos,
        carpet,
        None,
        false,
        |_| ()
    ));
}

#[test]
fn a_shapeless_block_never_stops_a_ray() {
    // The ray always starts inside a block, usually air, and that block must not
    // count as a hit or every raycast would stop where it began.
    let pos = BlockPos::new(10, 64, 10);
    let from = pumpkin_util::math::vector3::Vector3::new(10.5, 64.5, 10.5);
    let to = pumpkin_util::math::vector3::Vector3::new(20.5, 64.5, 10.5);

    assert!(super::World::clip_outline_shapes(Block::AIR.default_state, &pos, from, to).is_none());
    assert!(
        super::World::clip_outline_shapes(Block::STONE.default_state, &pos, from, to).is_some()
    );
}

#[test]
fn bedrock_block_breaking_rate_uses_progress_per_tick() {
    assert_eq!(bedrock_block_breaking_rate(0.0), 0);
    assert_eq!(bedrock_block_breaking_rate(1.0 / 30.0), 2_184);
    assert_eq!(bedrock_block_breaking_rate(1.0), 65_535);
}

#[test]
fn bedrock_double_chest_block_actor_identifies_pair_and_lead() {
    let position = BlockPos::new(5, 64, 7);
    let properties = ChestLikeProperties {
        facing: HorizontalFacing::North,
        r#type: ChestType::Right,
        waterlogged: false,
    };
    let actor = bedrock_chest_block_actor(properties.to_state_id(&Block::CHEST), position).unwrap();

    assert_eq!(actor.get_int("pairx"), Some(4));
    assert_eq!(actor.get_int("pairz"), Some(7));
    assert_eq!(actor.get_bool("pairlead"), Some(true));
}

#[test]
fn game_rules_registry() {
    use pumpkin_data::game_rules::{GameRule, GameRuleRegistry, GameRuleValue};

    let mut registry = GameRuleRegistry::default();
    match registry.get(&GameRule::KeepInventory) {
        GameRuleValue::Bool(v) => assert!(!v),
        GameRuleValue::Int(_) => panic!("expected bool"),
    }

    match registry.get_mut(&GameRule::KeepInventory) {
        GameRuleValue::Bool(v) => *v = true,
        GameRuleValue::Int(_) => panic!("expected bool"),
    }

    match registry.get(&GameRule::KeepInventory) {
        GameRuleValue::Bool(v) => assert!(v),
        GameRuleValue::Int(_) => panic!("expected bool"),
    }

    match registry.get(&GameRule::RandomTickSpeed) {
        GameRuleValue::Int(v) => assert_eq!(*v, 3),
        GameRuleValue::Bool(_) => panic!("expected int"),
    }

    match registry.get_mut(&GameRule::RandomTickSpeed) {
        GameRuleValue::Int(v) => *v = 20,
        GameRuleValue::Bool(_) => panic!("expected int"),
    }

    match registry.get(&GameRule::RandomTickSpeed) {
        GameRuleValue::Int(v) => assert_eq!(*v, 20),
        GameRuleValue::Bool(_) => panic!("expected int"),
    }
}

#[tokio::test]
async fn listener_collision_changes_in_ticking_chunks_invalidate_nearby_routes()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{
        Entity,
        ai::{
            pathfinder::{Navigator, node::Node, path::Path},
            test_support::world,
        },
        passive::cow::CowEntity,
    };
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    world
        .level_time
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .world_age = 21;
    let chunk = Vector2::new(0, 0);
    world
        .level
        .loaded_chunks
        .insert(chunk, ChunkData::empty_sync(0, 0));
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.5, 64.0, 0.5),
        &EntityType::COW,
    ));
    cow.mob_entity.set_no_ai(true);
    let mut route = Path::new(
        vec![
            Node::new(BlockPos::new(0, 64, 0)),
            Node::new(BlockPos::new(4, 64, 0)),
            Node::new(BlockPos::new(8, 64, 0)),
        ],
        BlockPos::new(8, 64, 0),
        true,
    );
    route.set_next_node_index(1);
    {
        let mut nav = cow
            .mob_entity
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        *nav = Navigator::flying();
        nav.move_to_path(Some(route), 1.0, &cow.mob_entity.living_entity)
    };
    world.entities.store(Arc::new(vec![cow.clone()]));
    let next_node_index = || {
        cow.mob_entity
            .navigator
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get_path()
            .map(Path::get_next_node_index)
    };
    let near = BlockPos::new(4, 64, 0);
    let flags = BlockFlags::NOTIFY_LISTENERS
        | BlockFlags::SKIP_BLOCK_ADDED_CALLBACK
        | BlockFlags::UPDATE_KNOWN_SHAPE;
    world.set_block_state(&near, Block::STONE.default_state.id, flags);
    assert_eq!(next_node_index(), Some(1));
    world
        .forced_chunks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(chunk);
    // The forced ticket makes the chunk entity ticking. Not sent, so no generation replaces
    // the empty chunk.
    world
        .level
        .chunk_loading
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .add_forced_chunk_ticket(chunk);
    world.update_active_chunks();
    world.set_block_state(&near, Block::DIRT.default_state.id, flags);
    world.set_block_state(
        &near,
        Block::AIR.default_state.id,
        flags & !BlockFlags::NOTIFY_LISTENERS,
    );
    world.set_block_state(
        &BlockPos::new(15, 64, 0),
        Block::STONE.default_state.id,
        flags,
    );
    assert_eq!(next_node_index(), Some(1));
    world.set_block_state(&near, Block::STONE.default_state.id, flags);
    let index = next_node_index();
    world.level.shutdown().await;
    assert_eq!(index, Some(0));
    assert!(cow.mob_entity.is_no_ai());
    Ok(())
}

/// A worldgen entity whose entity chunk never loaded stays live while its chunk is full, and
/// is saved when the chunk leaves full. Entities are live in full chunks, as vanilla 26.4
/// `PersistentEntitySectionManager.updateChunkStatus` (`Visibility.fromFullChunkStatus`), so
/// the full chunk stands where upstream's test marks the chunk entity ticking.
#[tokio::test]
async fn unwatched_worldgen_entity_survives_unload() -> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{
        Entity, EntityBase, ai::test_support::world as test_world, passive::cow::CowEntity,
    };
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    use pumpkin_world::chunk::ChunkData;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(352.5, 64.0, -43.5),
        &EntityType::COW,
    ));
    let pos = cow.get_entity().chunk_pos.load();
    let uuid = cow.get_entity().entity_uuid;
    world.spawn_entity_non_save(cow);
    world
        .level
        .loaded_chunks
        .insert(pos, ChunkData::empty_sync(pos.x, pos.y));
    world
        .full_entity_chunks
        .lock()
        .map_err(|_| "full chunks")?
        .insert(pos);
    assert!(world.entity_chunks_to_clean().is_empty());
    world.remove_entities_in_chunks([pos]).await;
    assert_eq!(world.entities.load().len(), 1);
    world
        .full_entity_chunks
        .lock()
        .map_err(|_| "full chunks")?
        .remove(&pos);
    world.level.loaded_chunks.remove(&pos);

    let chunks = world.entity_chunks_to_clean();
    world.remove_entities_in_chunks(&chunks).await;
    world.level.clean_entity_chunks(&chunks);
    assert!(world.entities.load().is_empty());
    world.level.shutdown().await;

    let reopened = test_world(&folder);
    let chunk = reopened.level.get_entity_chunk(pos).await;
    let loaded = reopened.activate_entity_chunk(&chunk).unwrap_or_default();
    assert!(matches!(&loaded[..], [entity] if entity.get_entity().entity_uuid == uuid));
    reopened.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn watching_during_entity_unload_restores_mobs_once() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::entity::{
        Entity, EntityBase, ai::test_support::world as test_world, passive::cow::CowEntity,
    };
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.5, 64.0, 0.5),
        &EntityType::COW,
    ));
    let pos = cow.get_entity().chunk_pos.load();
    let uuid = cow.get_entity().entity_uuid;
    world.spawn_entity_non_save(cow);

    let save = world.dimension_data_save_lock.lock().await;
    let mut unload = std::pin::pin!(world.remove_entities_in_chunks([pos]));
    assert!(futures::poll!(&mut unload).is_pending());
    assert!(
        world
            .entities
            .load()
            .iter()
            .any(|e| e.get_entity().entity_uuid == uuid)
    );
    drop(save);

    // Pause the unload at the first read of the uncached entity chunk. The chunk then becomes
    // full, as the full chunk watcher of `update_active_chunks` records it: vanilla 26.4
    // `PersistentEntitySectionManager.updateChunkStatus` makes the entities of a full chunk
    // live, and a watcher alone does not.
    assert!(futures::poll!(&mut unload).is_pending());
    world.level.loaded_chunks.insert(
        pos,
        pumpkin_world::chunk::ChunkData::empty_sync(pos.x, pos.y),
    );
    world
        .full_entity_chunks
        .lock()
        .map_err(|_| "full chunks")?
        .insert(pos);
    world.level.mark_chunks_as_newly_watched(&[pos]);
    world.level.spawn_entity_generation(pos);
    let chunk = world
        .level
        .get_entity_chunk_sync(&pos)
        .ok_or("missing chunk")?;
    world.activate_entity_chunk(&chunk);
    unload.await;

    assert!(
        matches!(&world.entities.load()[..], [entity] if entity.get_entity().entity_uuid == uuid)
    );
    assert!(world.activate_entity_chunk(&chunk).is_none());
    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn repeated_entity_unload_preserves_saved_records() -> Result<(), Box<dyn std::error::Error>>
{
    use crate::entity::{
        Entity, EntityBase, ai::test_support::world as test_world, passive::cow::CowEntity,
    };
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    world.level.mark_chunks_as_newly_watched(&[pos]);
    let chunk = world.level.get_entity_chunk(pos).await;
    assert!(world.activate_entity_chunk(&chunk).is_some());
    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.5, 64.0, 0.5),
        &EntityType::COW,
    ));
    let uuid = cow.get_entity().entity_uuid;
    world.entities.store(Arc::new(vec![cow]));

    let unwatched = world.level.mark_chunks_as_not_watched([pos]);
    assert_eq!(unwatched, [pos]);
    world.remove_entities_in_chunks(&unwatched).await;
    world.level.clean_entity_chunks(&unwatched);

    // The writer cannot evict the chunk before this synchronous sweep.
    let cached = world.level.clean_memory();
    assert!(cached.contains(&pos));
    world.remove_entities_in_chunks(&cached).await;
    world.level.clean_entity_chunks(&cached);
    world.level.shutdown().await;

    let reopened = test_world(&folder);
    let saved = reopened.level.get_entity_chunk(pos).await;
    let preserved = {
        let records = saved
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        matches!(&records[..], [record] if record.get_uuid("UUID") == Some(uuid))
    };
    reopened.level.shutdown().await;

    assert!(preserved);
    Ok(())
}

#[tokio::test]
async fn removal_clears_brain_memories_after_unload_serialization()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{
        Entity, EntityBase, RemovalReason,
        ai::{
            brain::memory::{GlobalPos, types},
            test_support::world,
        },
        passive::cow::CowEntity,
    };
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
    use std::sync::Arc;
    for unload in [false, true] {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let cow = CowEntity::new(Entity::new(
            world.clone(),
            Vector3::new(0.5, 64.0, 0.5),
            &EntityType::COW,
        ));
        cow.mob_entity.with_brain(cow.as_ref(), |brain| {
            brain.register_memory(types::HOME.id());
            brain.set(
                types::HOME,
                GlobalPos::new(&Dimension::OVERWORLD, BlockPos::new(3, 64, 4)),
            );
        });
        world.entities.store(Arc::new(vec![cow.clone()]));
        if unload {
            world.remove_entities_in_chunks([Vector2::new(0, 0)]).await;
            let chunk = world.level.get_entity_chunk(Vector2::new(0, 0)).await;
            let saved_home = {
                let records = chunk
                    .data
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                records
                    .first()
                    .and_then(|record| record.get_compound("Brain"))
                    .and_then(|brain| brain.get_compound("memories"))
                    .is_some_and(|memories| memories.get(types::HOME.id().name()).is_some())
            };
            assert!(saved_home);
            assert!(cow.get_entity().removal_reason.load() == Some(RemovalReason::UnloadedToChunk));
            cow.get_entity().remove();
            assert!(cow.get_entity().removal_reason.load() == Some(RemovalReason::UnloadedToChunk));
        } else {
            cow.get_entity().remove();
        }
        let retained_memory = cow.mob_entity.with_brain(cow.as_ref(), |brain| {
            brain.has_memory_value(types::HOME.id())
        });
        assert!(!retained_memory);
        assert!(cow.get_entity().is_removed());
        assert!(world.get_entity_by_id(cow.get_entity().entity_id).is_none());
        world.level.shutdown().await;
    }
    Ok(())
}
#[tokio::test]
async fn removing_a_wither_clears_its_bossbar_registration_without_dropping_loot()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{Entity, EntityBase, ai::test_support::world, boss::wither::WitherEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;
    use std::sync::Arc;
    let folder = tempfile::tempdir()?;
    let world = world(&folder);
    let wither = WitherEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.0, 64.0, 0.0),
        &EntityType::WITHER,
    ));
    wither
        .bossbar_players
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(std::sync::Weak::new());
    world.entities.store(Arc::new(vec![wither.clone()]));
    wither.get_entity().remove();
    let empty = wither
        .bossbar_players
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .is_empty();
    let no_entities = world.entities.load().is_empty();
    world.level.shutdown().await;
    assert!(empty);
    assert!(no_entities);
    Ok(())
}

#[test]
fn natural_spawn_cap_uses_fixed_eight_chunk_radius() {
    assert_eq!(
        spawn_candidate_chunks([(Vector2::new(0, 0), false)].into_iter()).len(),
        289
    );
    assert_eq!(
        spawn_candidate_chunks(
            [(Vector2::new(0, 0), false), (Vector2::new(1, 0), false)].into_iter()
        )
        .len(),
        306
    );
}

#[test]
fn natural_spawn_chunk_cache_invalidates_when_players_move() {
    let mut cache = NaturalSpawnChunkCache::default();
    assert_eq!(cache.count(vec![(Vector2::new(0, 0), false)]), 289);
    assert_eq!(
        cache.count(vec![
            (Vector2::new(0, 0), false),
            (Vector2::new(1, 0), false)
        ]),
        306
    );
    assert_eq!(cache.count(vec![(Vector2::new(1, 0), false)]), 289);
    assert_eq!(cache.count(vec![(Vector2::new(1, 0), true)]), 289);
    assert!(
        cache
            .chunks
            .iter()
            .all(|&(_, distance)| distance == u8::MAX)
    );
}

/// The level of a candidate is the Chebyshev distance to the nearest non-spectator player
/// chunk, as the vanilla `naturalSpawnChunkCounter`.
#[test]
fn spawn_candidate_chunks_carry_the_distance_to_the_nearest_player() {
    let chunks: rustc_hash::FxHashMap<_, _> = spawn_candidate_chunks(
        [(Vector2::new(0, 0), false), (Vector2::new(10, 0), true)].into_iter(),
    )
    .into_iter()
    .collect();
    assert_eq!(chunks[&Vector2::new(0, 0)], 0);
    assert_eq!(chunks[&Vector2::new(-3, 7)], 7);
    assert_eq!(chunks[&Vector2::new(5, 0)], 5);
    assert_eq!(chunks[&Vector2::new(18, 0)], u8::MAX);
    assert!(!chunks.contains_key(&Vector2::new(0, 9)));
}

#[tokio::test]
async fn passive_cadence_selects_persistent_categories_by_world_age()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::world::natural_spawner::SpawnState;
    use pumpkin_data::entity::MobCategory;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let mut state = SpawnState::empty();
    state.set_spawnable_chunk_count(289);

    world
        .level_time
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .load_from(400, 1);
    let categories = spawn_list_for_tick(&world, &state, true, false);
    assert!(
        !categories
            .iter()
            .any(|category| category.id == MobCategory::CREATURE.id)
    );

    world
        .level_time
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .load_from(1, 400);
    let categories = spawn_list_for_tick(&world, &state, true, false);
    assert!(
        categories
            .iter()
            .any(|category| category.id == MobCategory::CREATURE.id)
    );

    world.level.shutdown().await;
    Ok(())
}

fn chest_with_diamonds(pos: BlockPos) -> NbtCompound {
    let mut item = NbtCompound::new();
    item.put_string("id", "minecraft:diamond".to_string());
    item.put_int("count", 64);
    item.put_byte("Slot", 0);
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", "minecraft:chest".to_string());
    nbt.put_int("x", pos.0.x);
    nbt.put_int("y", pos.0.y);
    nbt.put_int("z", pos.0.z);
    nbt.put_list("Items", vec![pumpkin_nbt::tag::NbtTag::Compound(item)]);
    nbt
}

fn saved_block_entity(world: &super::World, pos: BlockPos) -> Option<NbtCompound> {
    world
        .level
        .read_chunk_sync(&pos.chunk_position(), |chunk| {
            chunk
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .get(&pos)
                .cloned()
        })
        .flatten()
}

#[tokio::test]
async fn a_placed_chest_is_saved_with_its_items() -> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    world.level.loaded_chunks.insert(
        Vector2::new(0, 0),
        pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
    );
    let pos = BlockPos::new(1, 64, 1);
    let chest = crate::block::entities::block_entity_from_nbt(&chest_with_diamonds(pos)).unwrap();
    world.add_block_entity(chest.clone());
    let saved_on_add = saved_block_entity(&world, pos);
    world.update_block_entity(&chest);
    let saved_on_update = saved_block_entity(&world, pos);
    world.level.shutdown().await;

    for saved in [saved_on_add, saved_on_update] {
        let saved = saved.expect("the chunk holds the saved chest");
        assert_eq!(saved.get_string("id"), Some("minecraft:chest"));
        assert_eq!(saved.get_list("Items").map(<[_]>::len), Some(1));
    }
    Ok(())
}

#[tokio::test]
async fn an_update_after_the_removal_does_not_bring_the_block_entity_back()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    world.level.loaded_chunks.insert(
        Vector2::new(0, 0),
        pumpkin_world::chunk::ChunkData::empty_sync(0, 0),
    );
    let pos = BlockPos::new(1, 64, 1);
    let chest = crate::block::entities::block_entity_from_nbt(&chest_with_diamonds(pos)).unwrap();
    world.add_block_entity(chest.clone());
    world.remove_block_entity(&pos);
    world.update_block_entity(&chest);
    let revived = saved_block_entity(&world, pos);
    world.level.shutdown().await;

    assert!(revived.is_none());
    Ok(())
}

/// Loads the entities of a test chunk. Vanilla runs its scheduled ticks only then
/// (`ServerLevel.isPositionTickingWithEntitiesLoaded`).
async fn load_entities(world: &Arc<crate::world::World>, pos: Vector2<i32>) {
    let chunk = world.level.get_entity_chunk(pos).await;
    world.activate_entity_chunk(&chunk);
}

#[tokio::test]
async fn a_scheduled_tick_runs_only_on_its_own_block_or_fluid()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::RedstoneOreLikeProperties;
    use pumpkin_data::fluid::Fluid;
    use pumpkin_world::{tick::TickPriority, world::BlockFlags};

    // Vanilla `ServerLevel.tickBlock` and `tickFluid` run a tick only if the block or fluid at
    // the position is the type of the tick.
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    for x in -1..=1 {
        for z in -1..=1 {
            world.level.loaded_chunks.insert(
                Vector2::new(x, z),
                pumpkin_world::chunk::ChunkData::empty_sync(x, z),
            );
        }
    }
    world.set_chunk_forced_for_test(Vector2::new(0, 0), true);
    world.update_active_chunks();
    load_entities(&world, Vector2::new(0, 0)).await;

    let lit_lamp = RedstoneOreLikeProperties { lit: true }.to_state_id(&Block::REDSTONE_LAMP);
    let foreign_lamp = BlockPos::new(2, 64, 2);
    let own_lamp = BlockPos::new(12, 64, 2);
    for pos in [foreign_lamp, own_lamp] {
        world.set_block_state(&pos, lit_lamp, BlockFlags::empty());
    }
    world.schedule_block_tick(&Block::STONE, foreign_lamp, 1, TickPriority::Normal);
    world.schedule_block_tick(&Block::REDSTONE_LAMP, own_lamp, 1, TickPriority::Normal);

    let foreign_water = BlockPos::new(2, 64, 12);
    let own_water = BlockPos::new(12, 64, 12);
    // The level call queues no fluid tick. `World::set_block_state` queues a water tick with
    // the flow delay, which flows both waters on step 5 and hides what the test checks.
    for pos in [foreign_water, own_water] {
        pumpkin_world::level::Level::set_block_state(
            &world.level,
            &pos,
            Block::WATER.default_state.id,
        );
    }
    world.schedule_fluid_tick(&Fluid::LAVA, foreign_water, 1, TickPriority::Normal);
    world.schedule_fluid_tick(&Fluid::WATER, own_water, 1, TickPriority::Normal);

    for _ in 0..3 {
        world.tick_chunks();
    }
    let flowed = |pos: BlockPos| world.get_block(&pos.down()).id == Block::WATER.id;
    let foreign_lamp_state = world.get_block_state_id(&foreign_lamp);
    let own_lamp_state = world.get_block_state_id(&own_lamp);
    let (foreign_flowed, own_flowed) = (flowed(foreign_water), flowed(own_water));
    world.level.shutdown().await;

    assert_eq!(foreign_lamp_state, lit_lamp, "a stone tick ran the lamp");
    assert_eq!(own_lamp_state, Block::REDSTONE_LAMP.default_state.id);
    assert!(!foreign_flowed, "a lava tick ran the water");
    assert!(own_flowed, "the water tick did not run");
    Ok(())
}

#[tokio::test]
async fn a_water_source_on_soul_sand_becomes_a_bubble_column()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_world::world::BlockFlags;

    // Vanilla `LiquidBlock.onPlace` schedules a tick of the water block, and its tick makes
    // the column. The tick runs only while the block is water.
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    for x in -1..=1 {
        for z in -1..=1 {
            world.level.loaded_chunks.insert(
                Vector2::new(x, z),
                pumpkin_world::chunk::ChunkData::empty_sync(x, z),
            );
        }
    }
    world.set_chunk_forced_for_test(Vector2::new(0, 0), true);
    world.update_active_chunks();
    load_entities(&world, Vector2::new(0, 0)).await;
    let water = BlockPos::new(4, 64, 4);
    world.set_block_state(
        &water.down(),
        Block::SOUL_SAND.default_state.id,
        BlockFlags::empty(),
    );
    world.set_block_state(
        &water,
        Block::WATER.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    for _ in 0..25 {
        world.tick_chunks();
    }
    let block = world.get_block(&water);
    world.level.shutdown().await;

    assert_eq!(block.id, Block::BUBBLE_COLUMN.id);
    Ok(())
}

#[tokio::test]
async fn a_chunk_ticks_after_its_activation() -> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_data::block_properties::RedstoneOreLikeProperties;
    use pumpkin_world::{tick::TickPriority, world::BlockFlags};

    // Vanilla starts to tick a chunk after `LevelChunk.postProcessGeneration`. A chunk that
    // loads after `update_active_chunks` waits for the next activation.
    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    for x in -1..=1 {
        for z in -1..=1 {
            if (x, z) != (0, 0) {
                world.level.loaded_chunks.insert(
                    Vector2::new(x, z),
                    pumpkin_world::chunk::ChunkData::empty_sync(x, z),
                );
            }
        }
    }
    let center = Vector2::new(0, 0);
    world.set_chunk_forced_for_test(center, true);
    world.update_active_chunks();
    load_entities(&world, center).await;

    world
        .level
        .loaded_chunks
        .insert(center, pumpkin_world::chunk::ChunkData::empty_sync(0, 0));
    let lit_lamp = RedstoneOreLikeProperties { lit: true }.to_state_id(&Block::REDSTONE_LAMP);
    let lamp = BlockPos::new(2, 64, 2);
    world.set_block_state(&lamp, lit_lamp, BlockFlags::empty());
    world.schedule_block_tick(&Block::REDSTONE_LAMP, lamp, 1, TickPriority::Normal);
    for _ in 0..3 {
        world.tick_chunks();
    }
    let before_activation = world.get_block_state_id(&lamp);

    // A chunk that stops and starts to block tick again is activated again.
    world.set_chunk_forced_for_test(center, false);
    world.update_active_chunks();
    world.set_chunk_forced_for_test(center, true);
    world.update_active_chunks();
    for _ in 0..3 {
        world.tick_chunks();
    }
    let after_activation = world.get_block_state_id(&lamp);
    world.level.shutdown().await;

    assert_eq!(
        before_activation, lit_lamp,
        "the lamp ticked before the activation"
    );
    assert_eq!(after_activation, Block::REDSTONE_LAMP.default_state.id);
    Ok(())
}

async fn wait_until(
    timeout: std::time::Duration,
    mut condition: impl FnMut() -> bool,
) -> Result<(), &'static str> {
    let deadline = std::time::Instant::now() + timeout;
    while !condition() {
        if std::time::Instant::now() >= deadline {
            return Err("timed out waiting for chunk operation");
        }
        tokio::time::sleep(std::time::Duration::from_millis(10)).await;
    }
    Ok(())
}

fn set_test_ticket(world: &super::World, chunk_pos: Vector2<i32>, add: bool) {
    use pumpkin_world::chunk_system::ChunkLoading;

    let mut loading = world
        .level
        .chunk_loading
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if add {
        loading.add_ticket(chunk_pos, ChunkLoading::FULL_CHUNK_LEVEL);
    } else {
        loading.remove_ticket(chunk_pos, ChunkLoading::FULL_CHUNK_LEVEL);
    }
    loading.send_change();
}

#[tokio::test]
async fn stale_block_entity_snapshot_cannot_undo_a_save_or_removal()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::{BlockEntity, chest::ChestBlockEntity};
    use pumpkin_world::chunk::ChunkData;
    use std::{
        any::Any,
        sync::{Arc, Mutex, atomic::AtomicI32, atomic::Ordering::Relaxed, mpsc},
        time::Duration,
    };

    struct PausedSnapshot {
        value: AtomicI32,
        captured: mpsc::Sender<()>,
        resume: Mutex<Option<mpsc::Receiver<()>>>,
    }

    impl BlockEntity for PausedSnapshot {
        fn write_nbt(&self, nbt: &mut NbtCompound) {
            let value = self.value.load(Relaxed);
            let resume = self.resume.lock().unwrap().take();
            if let Some(resume) = resume {
                self.captured.send(()).unwrap();
                resume.recv_timeout(Duration::from_secs(5)).unwrap();
            }
            nbt.put_int("value", value);
        }

        fn from_nbt(_: &NbtCompound, _: BlockPos) -> Self {
            panic!("the snapshot fixture is never loaded")
        }

        fn resource_location(&self) -> &'static str {
            ChestBlockEntity::ID
        }

        fn get_position(&self) -> BlockPos {
            BlockPos::new(1, 64, 1)
        }

        fn as_any(&self) -> &dyn Any {
            self
        }
    }

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk = ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());
    let (captured_tx, captured_rx) = mpsc::channel();
    let (resume_tx, resume_rx) = mpsc::channel();
    let entity = Arc::new(PausedSnapshot {
        value: AtomicI32::new(1),
        captured: captured_tx,
        resume: Mutex::new(None),
    });
    let entities: [Arc<dyn BlockEntity>; 1] = [entity.clone()];
    // `add_block_entity` saves the entity too, so the pause is armed after it.
    world.add_block_entity(entity.clone());
    *entity.resume.lock().unwrap() = Some(resume_rx);
    std::thread::scope(|scope| {
        scope.spawn(|| world.write_block_entities_to_chunk(&chunk, &entities));
        captured_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        entity.value.store(2, Relaxed);
        world.write_block_entities_to_chunk(&chunk, &entities);
        resume_tx.send(()).unwrap();
    });
    assert_eq!(
        chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .get(&entity.get_position())
            .and_then(|nbt| nbt.get_int("value")),
        Some(2)
    );

    let (resume_tx, resume_rx) = mpsc::channel();
    *entity.resume.lock().unwrap() = Some(resume_rx);
    let pos = entity.get_position();
    std::thread::scope(|scope| {
        scope.spawn(|| world.write_block_entities_to_chunk(&chunk, &entities));
        captured_rx.recv_timeout(Duration::from_secs(5)).unwrap();
        world.remove_block_entity(&pos);
        resume_tx.send(()).unwrap();
    });
    assert!(
        !chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .contains_key(&pos)
    );
    assert!(world.get_block_entity(&pos).is_none());

    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn block_entity_save_refreshes_hopper_and_spawner_countdowns()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::{hopper::HopperBlockEntity, mob_spawner::MobSpawnerBlockEntity};
    use pumpkin_world::chunk::ChunkData;
    use std::{sync::Arc, sync::atomic::Ordering::Relaxed};

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk = ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());

    let hopper_pos = BlockPos::new(1, 64, 1);
    let hopper = Arc::new(HopperBlockEntity::new(hopper_pos));
    hopper.cooldown_time.store(8, Relaxed);
    world.add_block_entity(hopper.clone());

    let spawner_pos = BlockPos::new(2, 64, 1);
    let spawner = Arc::new(MobSpawnerBlockEntity::new(spawner_pos, None));
    spawner.delay.store(200, Relaxed);
    world.add_block_entity(spawner.clone());

    world.sync_block_entities_to_chunk(&chunk, false);
    chunk.mark_dirty(false);
    world.sync_block_entities_to_chunk(&chunk, false);
    assert!(!chunk.is_dirty(), "unchanged countdowns should stay clean");

    hopper.cooldown_time.store(7, Relaxed);
    world.sync_block_entities_to_chunk(&chunk, false);
    assert_eq!(
        chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .get(&hopper_pos)
            .and_then(|nbt| nbt.get_int("TransferCooldown")),
        Some(7)
    );
    chunk.mark_dirty(false);

    spawner.delay.store(100, Relaxed);
    world.sync_block_entities_to_chunk(&chunk, true);
    assert_eq!(
        chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .get(&spawner_pos)
            .and_then(|nbt| nbt.get_short("Delay")),
        Some(100)
    );

    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn block_entity_save_refreshes_moving_block_progress()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::piston::PistonBlockEntity;
    use pumpkin_data::{Block, BlockDirection};
    use pumpkin_world::chunk::ChunkData;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk = ChunkData::empty_sync(0, 0);
    world
        .level
        .loaded_chunks
        .insert(Vector2::new(0, 0), chunk.clone());

    let pos = BlockPos::new(1, 64, 1);
    let moving = Arc::new(PistonBlockEntity::new(
        pos,
        Block::STONE.default_state,
        BlockDirection::Up,
        true,
        false,
    ));
    world.add_block_entity(moving.clone());

    world.sync_block_entities_to_chunk(&chunk, false);
    chunk.mark_dirty(false);
    world.sync_block_entities_to_chunk(&chunk, false);
    assert!(!chunk.is_dirty(), "unchanged progress should stay clean");

    moving.last_progress.store(0.5);
    world.sync_block_entities_to_chunk(&chunk, true);
    assert_eq!(
        chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .get(&pos)
            .and_then(|nbt| nbt.get_float("progress")),
        Some(0.5)
    );

    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn block_entity_save_refreshes_changed_timers_and_custom_data()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::{
        BlockEntity, furnace::FurnaceBlockEntity,
        furnace_like_block_entity::CookingBlockEntityBase, jukebox::JukeboxBlockEntity,
    };
    use pumpkin_data::{
        Block, block_properties::JukeboxLikeProperties, item::Item, item_stack::ItemStack,
    };
    use pumpkin_inventory::Inventory;
    use pumpkin_nbt::tag::NbtTag;
    use pumpkin_world::chunk::ChunkData;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let world = crate::entity::ai::test_support::world(&folder);
    let chunk_pos = Vector2::new(0, 0);
    let chunk = ChunkData::empty_sync(chunk_pos.x, chunk_pos.y);
    world.level.loaded_chunks.insert(chunk_pos, chunk.clone());

    let furnace_pos = BlockPos::new(1, 64, 1);
    let furnace = Arc::new(FurnaceBlockEntity::new(furnace_pos));
    furnace.set_stack(0, ItemStack::new(1, &Item::RAW_IRON));
    furnace.set_lit_time_remaining(30);
    world.add_block_entity(furnace.clone());

    let jukebox_pos = BlockPos::new(2, 64, 1);
    let mut playing = NbtCompound::new();
    let disc = ItemStack::new(1, &Item::MUSIC_DISC_13)
        .to_nbt()
        .ok_or("missing disc NBT")?;
    playing.put("RecordItem", disc);
    playing.put_long("ticks_since_song_started", 1);
    let jukebox = Arc::new(JukeboxBlockEntity::from_nbt(&playing, jukebox_pos));
    world.add_block_entity(jukebox.clone());
    let mut jukebox_props = JukeboxLikeProperties::default(&Block::JUKEBOX);
    jukebox_props.has_record = true;
    world.write_block_state_if(
        &jukebox_pos,
        jukebox_props.to_state_id(&Block::JUKEBOX),
        |_| true,
    );

    world.sync_block_entities_to_chunk(&chunk, false);
    chunk.mark_dirty(false);
    world.sync_block_entities_to_chunk(&chunk, false);
    assert!(!chunk.is_dirty(), "unchanged entities should stay clean");

    let saved = |pos: BlockPos| {
        chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .get(&pos)
            .cloned()
            .ok_or("missing saved block entity")
    };

    furnace.tick(&world);
    world.sync_block_entities_to_chunk(&chunk, false);
    assert_eq!(
        saved(furnace_pos)?.get_short("lit_time_remaining"),
        Some(29)
    );
    assert_eq!(saved(furnace_pos)?.get_short("cooking_time_spent"), Some(1));
    chunk.mark_dirty(false);

    jukebox.tick(&world);
    world.sync_block_entities_to_chunk(&chunk, false);
    assert_eq!(
        saved(jukebox_pos)?.get_long("ticks_since_song_started"),
        Some(2)
    );
    chunk.mark_dirty(false);

    world.set_block_entity_custom_data(&furnace_pos, "test", "value", NbtTag::Int(42));
    world.sync_block_entities_to_chunk(&chunk, false);
    assert_eq!(
        saved(furnace_pos)?
            .get_compound("PumpkinCustomData")
            .and_then(|data| data.get_compound("test"))
            .and_then(|data| data.get_int("value")),
        Some(42)
    );
    chunk.mark_dirty(false);

    world.remove_block_entity_custom_data(&furnace_pos, "test", "value");
    world.sync_block_entities_to_chunk(&chunk, true);
    assert!(
        saved(furnace_pos)?
            .get_compound("PumpkinCustomData")
            .is_none()
    );

    world.level.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn chest_items_survive_chunk_unload_after_clean_save()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::{BlockEntity, chest::ChestBlockEntity};
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;
    use std::sync::{Arc, atomic::Ordering};

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing overworld")?;
    let chunk_pos = Vector2::new(0, 0);
    let chest_pos = BlockPos::new(2, 64, 3);

    set_test_ticket(&world, chunk_pos, true);
    world.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;

    let chest = Arc::new(ChestBlockEntity::new(chest_pos));
    world.add_block_entity(chest.clone());

    // Persist the initial empty chest so `chunk.is_dirty()` becomes false.
    world.save().await?;
    wait_until(std::time::Duration::from_secs(5), || {
        world
            .level
            .read_chunk_sync(&chunk_pos, |chunk| !chunk.is_dirty())
            .unwrap_or(false)
    })
    .await?;

    // Modify chest inventory without changing any block state.
    chest.set_stack(0, ItemStack::new(12, &Item::DIAMOND));
    assert!(chest.is_dirty());

    // Drop the ticket and let the chunk scheduler unload the chunk directly.
    set_test_ticket(&world, chunk_pos, false);
    world.level.should_unload.store(true, Ordering::Relaxed);
    world.level.level_channel.notify();
    wait_until(std::time::Duration::from_secs(5), || {
        !world.level.is_chunk_loaded(&chunk_pos) && !world.block_entities.contains_key(&chunk_pos)
    })
    .await?;
    server.shutdown().await;

    let reopened = crate::entity::ai::test_support::server(&folder).await?;
    let world2 = reopened
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing reopened overworld")?;
    world2.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;
    let loaded_chest = world2
        .get_block_entity(&chest_pos)
        .and_then(BlockEntity::get_inventory)
        .ok_or("missing reopened chest block entity")?;
    let stack = loaded_chest.get_stack(0);
    assert_eq!(stack.item.id, Item::DIAMOND.id);
    assert_eq!(stack.item_count, 12);

    reopened.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn dragon_fight_periodic_autosave() -> Result<(), Box<dyn std::error::Error>> {
    use super::dragon_fight::SAVE_FILE;
    use crate::entity::ai::test_support::world_in_dimension;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_world::world_info::data_files::{minecraft_data_dir, read_saved_data};

    let folder = tempfile::tempdir()?;
    let world = world_in_dimension(&folder, Dimension::THE_END);
    world
        .dragon_fight
        .as_ref()
        .ok_or("missing fight")?
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .previously_killed = true;
    world
        .level_time
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .world_age = world.level.autosave_ticks as i64 - 1;
    world.tick_environment();

    let end = &world.level.level_folder.dim_folder;
    let path = minecraft_data_dir(end).join(SAVE_FILE);
    wait_until(std::time::Duration::from_secs(5), || path.exists()).await?;
    let saved = read_saved_data(end, SAVE_FILE)?.ok_or("missing fight save")?;
    assert_eq!(saved.get_bool("previously_killed"), Some(true));
    Ok(())
}

#[tokio::test]
async fn chest_items_persist_on_autosave_when_only_chest_modified()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::{BlockEntity, chest::ChestBlockEntity};
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;
    use std::sync::{Arc, atomic::Ordering};

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing overworld")?;
    let chunk_pos = Vector2::new(0, 0);
    let chest_pos = BlockPos::new(1, 64, 1);

    set_test_ticket(&world, chunk_pos, true);
    world.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;

    let chest = Arc::new(ChestBlockEntity::new(chest_pos));
    world.add_block_entity(chest.clone());
    world.save().await?;
    wait_until(std::time::Duration::from_secs(5), || {
        world
            .level
            .read_chunk_sync(&chunk_pos, |chunk| !chunk.is_dirty())
            .unwrap_or(false)
    })
    .await?;

    chest.set_stack(2, ItemStack::new(7, &Item::EMERALD));
    assert!(chest.is_dirty());

    // Trigger the periodic autosave flag without calling `World::save()`.
    world.level.should_save.store(true, Ordering::Relaxed);
    world.level.level_channel.notify();
    wait_until(std::time::Duration::from_secs(5), || {
        !chest.is_dirty()
            && world
                .level
                .read_chunk_sync(&chunk_pos, |chunk| !chunk.is_dirty())
                .unwrap_or(false)
    })
    .await?;

    // Detach the save hook so shutdown cannot mask a failed autosave.
    world.level.chunk_save_hook.store(Arc::new(None));
    world.block_entities.clear();
    world.ticking_block_entities.clear();
    server.shutdown().await;

    let reopened = crate::entity::ai::test_support::server(&folder).await?;
    let world2 = reopened
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing reopened overworld")?;
    world2.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;
    let loaded_chest = world2
        .get_block_entity(&chest_pos)
        .and_then(BlockEntity::get_inventory)
        .ok_or("missing autosaved chest block entity")?;
    let stack = loaded_chest.get_stack(2);
    assert_eq!(stack.item.id, Item::EMERALD.id);
    assert_eq!(stack.item_count, 7);

    reopened.shutdown().await;
    Ok(())
}

#[tokio::test]
async fn player_disconnect_releases_tickets_and_persists_chest_on_unload()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::block::entities::chest::ChestBlockEntity;
    use pumpkin_data::{item::Item, item_stack::ItemStack};
    use pumpkin_inventory::Inventory;
    use std::sync::{Arc, atomic::Ordering};

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("missing overworld")?;
    let (player, _peer) =
        crate::entity::ai::test_support::java_sound_recipient(&server, &world, "chest_tester")?;

    let chunk_pos = Vector2::new(0, 0);
    let chest_pos = BlockPos::new(0, 64, 0);
    super::chunker::update_position(&player);
    wait_until(std::time::Duration::from_secs(5), || {
        world.level.is_chunk_watched(&chunk_pos)
    })
    .await?;
    world.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;

    let chest = Arc::new(ChestBlockEntity::new(chest_pos));
    world.add_block_entity(chest.clone());
    world.save().await?;
    wait_until(std::time::Duration::from_secs(5), || {
        world
            .level
            .read_chunk_sync(&chunk_pos, |chunk| !chunk.is_dirty())
            .unwrap_or(false)
    })
    .await?;

    chest.set_stack(4, ItemStack::new(5, &Item::NETHERITE_INGOT));

    player.remove(true).await;
    assert!(!world.level.is_chunk_retained(&chunk_pos));

    world.level.should_unload.store(true, Ordering::Relaxed);
    world.level.level_channel.notify();
    wait_until(std::time::Duration::from_secs(5), || {
        !world.level.is_chunk_loaded(&chunk_pos) && !world.block_entities.contains_key(&chunk_pos)
    })
    .await?;

    world.level.get_or_fetch_chunk(chunk_pos, |_| ()).await;
    let loaded_chest = world
        .get_block_entity(&chest_pos)
        .and_then(crate::block::entities::BlockEntity::get_inventory)
        .ok_or("missing chest after disconnect unload")?;
    let stack = loaded_chest.get_stack(4);
    assert_eq!(stack.item.id, Item::NETHERITE_INGOT.id);
    assert_eq!(stack.item_count, 5);

    for w in server.worlds.load().iter() {
        w.shutdown().await?;
    }
    Ok(())
}

static UNLOAD_PAUSES: std::sync::Mutex<Vec<(usize, AsyncPause)>> =
    std::sync::Mutex::new(Vec::new());

/// Runs the pause a test registered for the entity chunk of one of `chunks`, between the
/// unload's entity snapshot and its save.
pub(super) async fn pause_unload(
    level: &pumpkin_world::level::Level,
    chunks: &rustc_hash::FxHashSet<Vector2<i32>>,
) {
    let keys: Vec<usize> = chunks
        .iter()
        .filter_map(|pos| level.get_entity_chunk_sync(pos))
        .map(|chunk| std::sync::Arc::as_ptr(&chunk) as usize)
        .collect();
    let pause = {
        let mut pauses = UNLOAD_PAUSES
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        pauses
            .iter()
            .position(|(chunk, _)| keys.contains(chunk))
            .map(|index| pauses.swap_remove(index).1)
    };
    if let Some((entered, release)) = pause {
        let _ = entered.send(());
        let _ = release.await;
    }
}

/// Runs `remove_entities_in_chunks` on the cached `chunk` and pauses it after its entity
/// snapshot.
async fn unload_with_window(
    world: &std::sync::Arc<super::World>,
    chunk: &pumpkin_world::level::SyncEntityChunk,
) -> Result<
    (
        tokio::task::JoinHandle<()>,
        tokio::sync::oneshot::Sender<()>,
    ),
    Box<dyn std::error::Error>,
> {
    let (entered, entered_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release) = tokio::sync::oneshot::channel();
    UNLOAD_PAUSES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((std::sync::Arc::as_ptr(chunk) as usize, (entered, release)));
    let pos = Vector2::new(chunk.x, chunk.z);
    let unloading = world.clone();
    let unload = tokio::spawn(async move { unloading.remove_entities_in_chunks([pos]).await });
    entered_rx.await?;
    Ok((unload, release_tx))
}

/// The saved record of a cow in chunk 0, 0, with its UUID.
fn cow_record(world: &std::sync::Arc<super::World>) -> (NbtCompound, Uuid) {
    use crate::entity::{Entity, EntityBase, passive::cow::CowEntity};
    use pumpkin_data::entity::EntityType;
    use pumpkin_util::math::vector3::Vector3;

    let cow = CowEntity::new(Entity::new(
        world.clone(),
        Vector3::new(0.5, 64.0, 0.5),
        &EntityType::COW,
    ));
    let mut record = NbtCompound::new();
    cow.write_nbt(&mut record);
    (record, cow.get_entity().entity_uuid)
}

fn is_live(world: &super::World, uuid: Uuid) -> bool {
    world
        .entities
        .load()
        .iter()
        .any(|entity| entity.get_entity().entity_uuid == uuid)
}

/// Vanilla `PersistentEntitySectionManager.updateChunkStatus`: a chunk that is full again
/// after its unload started ends with live entities. The loader of the watcher runs while
/// the unload serializes the entities.
#[tokio::test]
async fn a_chunk_that_is_full_again_during_its_unload_ends_with_live_entities()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use std::sync::atomic::Ordering;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    let chunk = world.level.get_entity_chunk(pos).await;
    let (record, uuid) = cow_record(&world);
    chunk
        .data
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(record);
    assert!(world.activate_entity_chunk(&chunk).is_some());
    assert!(is_live(&world, uuid));

    let (unload, release) = unload_with_window(&world, &chunk).await?;
    world
        .full_entity_chunks
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .insert(pos);
    world.level.mark_chunks_as_newly_watched(&[pos]);
    let _ = world.activate_entity_chunk(&chunk);
    let _ = release.send(());
    unload.await?;

    let live = chunk.live.load(Ordering::Acquire);
    let entity_live = is_live(&world, uuid);
    world.level.shutdown().await;
    assert!(live, "the full chunk is dormant after its unload");
    assert!(entity_live, "the entity of the full chunk is not live");
    Ok(())
}

/// An activation that runs while an unload serializes the entities of its chunk keeps the
/// records: an entity is live in a live chunk, or saved in a chunk that is not.
#[tokio::test]
async fn an_activation_during_an_unload_keeps_the_records_of_its_entities()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use std::sync::atomic::Ordering;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    let chunk = world.level.get_entity_chunk(pos).await;
    let (record, uuid) = cow_record(&world);
    chunk
        .data
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(record);

    let (unload, release) = unload_with_window(&world, &chunk).await?;
    let _ = world.activate_entity_chunk(&chunk);
    let _ = release.send(());
    unload.await?;

    let live = chunk.live.load(Ordering::Acquire);
    let entity_live = is_live(&world, uuid);
    let saved = chunk
        .data
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .any(|record| record.get_uuid("UUID") == Some(uuid));
    world.level.shutdown().await;
    assert_eq!(
        entity_live, live,
        "the entity is live in a chunk that is not"
    );
    assert!(entity_live || saved, "the entity is neither live nor saved");
    Ok(())
}

/// A loader that found the chunk full and takes the chunk's data lock after the chunk left
/// FULL leaves the records. Vanilla `PersistentEntitySectionManager.updateChunkStatus` makes
/// entities live only in a visible chunk, and the unload of the FULL exit cannot see
/// entities that go live after its snapshot.
#[tokio::test]
async fn a_loader_leaves_the_records_of_a_chunk_that_left_full_before_its_lock()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    let chunk = world.level.get_entity_chunk(pos).await;
    let (record, uuid) = cow_record(&world);
    chunk.data.lock().unwrap().push(record);
    world.full_entity_chunks.lock().unwrap().insert(pos);

    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (resume_tx, resume_rx) = std::sync::mpsc::channel::<()>();
    ACTIVATION_LOCK_PAUSES.lock().unwrap().push((
        Arc::as_ptr(&chunk) as usize,
        Box::new(move || {
            let _ = entered_tx.send(());
            let _ = resume_rx.recv();
        }),
    ));
    let loader = {
        let (world, chunk) = (world.clone(), chunk.clone());
        tokio::task::spawn_blocking(move || world.activate_full_entity_chunk(&chunk))
    };
    entered_rx.await?;
    world.full_entity_chunks.lock().unwrap().remove(&pos);
    resume_tx.send(())?;
    loader.await?;

    let live = is_live(&world, uuid);
    let records = chunk.data.lock().unwrap().len();
    world.level.shutdown().await;
    assert!(!live, "an entity went live in a chunk that is not full");
    assert_eq!(records, 1);
    Ok(())
}

/// Vanilla `PersistentEntitySectionManager.updateChunkStatus` unloads the entities of a
/// chunk that is no longer visible, whatever the players. A spectator that generates no
/// chunks watches the chunk without a ticket, so the chunk leaves FULL when the ticket that
/// loaded it goes.
#[tokio::test]
async fn a_chunk_that_leaves_full_unloads_its_entities_while_a_spectator_watches_it()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    force_test_chunk(&world);
    // The view of the spectator, as the chunker marks it.
    world.level.mark_chunks_as_newly_watched(&[pos]);
    let chunk = world.level.get_entity_chunk(pos).await;
    let (record, uuid) = cow_record(&world);
    chunk.data.lock().unwrap().push(record);
    world.update_active_chunks();
    while !is_live(&world, uuid) {
        tokio::task::yield_now().await;
    }

    world.set_chunk_forced_for_test(pos, false);
    world.update_active_chunks();
    // The shutdown waits for the unload task.
    world.level.shutdown().await;

    let saved = chunk
        .data
        .lock()
        .unwrap()
        .iter()
        .any(|record| record.get_uuid("UUID") == Some(uuid));
    assert!(world.level.is_chunk_watched(&pos));
    assert!(
        !is_live(&world, uuid),
        "the entity of a chunk below FULL is live"
    );
    assert!(saved, "the entity of the unloaded chunk is not saved");
    Ok(())
}

/// A watched chunk that leaves FULL and is FULL again before its unload
/// task runs keeps one live copy of each entity and its cached entity chunk.
#[tokio::test]
async fn a_watched_chunk_full_again_before_its_unload_keeps_one_copy()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use std::sync::{Arc, atomic::Ordering};

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    force_test_chunk(&world);
    world.level.mark_chunks_as_newly_watched(&[pos]);
    let chunk = world.level.get_entity_chunk(pos).await;
    let (record, uuid) = cow_record(&world);
    chunk.data.lock().unwrap().push(record);
    world.update_active_chunks();
    while !is_live(&world, uuid) {
        tokio::task::yield_now().await;
    }

    world.set_chunk_forced_for_test(pos, false);
    world.update_active_chunks();
    world.set_chunk_forced_for_test(pos, true);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;

    let copies = world
        .entities
        .load()
        .iter()
        .filter(|entity| entity.get_entity().entity_uuid == uuid)
        .count();
    let cached = world
        .level
        .get_entity_chunk_sync(&pos)
        .is_some_and(|cached| Arc::ptr_eq(&cached, &chunk));
    let live = chunk.live.load(Ordering::Acquire);
    world.level.shutdown().await;
    assert_eq!(copies, 1);
    assert!(live);
    assert!(cached);
    Ok(())
}

/// A watched chunk that is FULL again after its unload took the entities
/// out gets them back once, from the same cached entity chunk.
#[tokio::test]
async fn a_watched_chunk_full_again_after_its_unload_snapshot_keeps_one_copy()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;
    use std::sync::{Arc, atomic::Ordering};

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    force_test_chunk(&world);
    world.level.mark_chunks_as_newly_watched(&[pos]);
    let chunk = world.level.get_entity_chunk(pos).await;
    let (record, uuid) = cow_record(&world);
    chunk.data.lock().unwrap().push(record);
    world.update_active_chunks();
    while !is_live(&world, uuid) {
        tokio::task::yield_now().await;
    }

    world.set_chunk_forced_for_test(pos, false);
    world.update_active_chunks();
    while is_live(&world, uuid) {
        tokio::task::yield_now().await;
    }
    world.set_chunk_forced_for_test(pos, true);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;

    let copies = world
        .entities
        .load()
        .iter()
        .filter(|entity| entity.get_entity().entity_uuid == uuid)
        .count();
    let cached = world
        .level
        .get_entity_chunk_sync(&pos)
        .is_some_and(|cached| Arc::ptr_eq(&cached, &chunk));
    let live = chunk.live.load(Ordering::Acquire);
    world.level.shutdown().await;
    assert_eq!(copies, 1);
    assert!(live);
    assert!(cached);
    Ok(())
}

/// Vanilla `Entity.shouldBeSaved` keeps a vehicle with exactly one player
/// passenger, so `PersistentEntitySectionManager.processChunkUnload` leaves it live.
#[tokio::test]
async fn a_boat_that_carries_a_player_stays_when_its_chunk_leaves_full()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{EntityBase, ai::test_support, r#type::from_type};
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::math::vector3::Vector3;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = Vector2::new(0, 0);
    force_test_chunk(&world);
    // The view of a spectator that generates no chunks.
    world.level.mark_chunks_as_newly_watched(&[pos]);
    world.update_active_chunks();
    let position = Vector3::new(8.5, 64.0, 8.5);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rider")?;
    player.get_entity().set_pos(position);
    let boat = from_type(&EntityType::OAK_BOAT, position, &world, Uuid::new_v4());
    assert!(world.spawn_entity(boat.clone()));
    let rider: Arc<dyn EntityBase> = player.clone();
    assert!(boat.get_entity().add_passenger(boat.clone(), rider));

    world.set_chunk_forced_for_test(pos, false);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;

    let removed = boat.get_entity().is_removed();
    let rides_removed = player
        .get_entity()
        .get_vehicle()
        .is_some_and(|vehicle| vehicle.get_entity().is_removed());
    server.shutdown().await;
    assert!(
        !removed,
        "the boat that carries a player was unloaded (player still rides it: {rides_removed})"
    );
    Ok(())
}

/// Vanilla `Entity.shouldBeSaved` is false for every passenger, so
/// `PersistentEntitySectionManager.processChunkUnload` leaves an entity that rides a player
/// live.
#[tokio::test]
async fn an_entity_that_rides_a_player_stays_when_its_chunk_leaves_full()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{EntityBase, ai::test_support, r#type::from_type};
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::math::vector3::Vector3;
    use std::sync::Arc;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = Vector2::new(0, 0);
    force_test_chunk(&world);
    // The view of a spectator that generates no chunks.
    world.level.mark_chunks_as_newly_watched(&[pos]);
    world.update_active_chunks();
    let position = Vector3::new(8.5, 64.0, 8.5);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Carrier")?;
    player.get_entity().set_pos(position);
    let cow = from_type(&EntityType::COW, position, &world, Uuid::new_v4());
    assert!(world.spawn_entity(cow.clone()));
    let vehicle: Arc<dyn EntityBase> = player.clone();
    assert!(
        player
            .get_entity()
            .add_passenger_forced(vehicle, cow.clone())
    );

    world.set_chunk_forced_for_test(pos, false);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;

    let removed = cow.get_entity().is_removed();
    server.shutdown().await;
    assert!(!removed, "the entity that rides a player was unloaded");
    Ok(())
}

/// A ride with a player that stayed live in a chunk below FULL goes on as one live copy
/// when the chunk is full again, and unloads with the chunk once the player dismounts.
#[tokio::test]
async fn a_ride_kept_with_its_player_unloads_once_the_player_dismounts()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{EntityBase, ai::test_support, r#type::from_type};
    use pumpkin_data::{dimension::Dimension, entity::EntityType};
    use pumpkin_util::math::vector3::Vector3;
    use std::sync::{Arc, atomic::Ordering};

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = Vector2::new(0, 0);
    force_test_chunk(&world);
    world.level.mark_chunks_as_newly_watched(&[pos]);
    world.update_active_chunks();
    let position = Vector3::new(8.5, 64.0, 8.5);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    player.get_entity().set_pos(position);
    let uuid = Uuid::new_v4();
    let boat = from_type(&EntityType::OAK_BOAT, position, &world, uuid);
    assert!(world.spawn_entity(boat.clone()));
    let rider: Arc<dyn EntityBase> = player.clone();
    assert!(boat.get_entity().add_passenger(boat.clone(), rider));
    world.set_chunk_forced_for_test(pos, false);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;
    let kept = !boat.get_entity().is_removed();

    world.set_chunk_forced_for_test(pos, true);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;
    let copies = world
        .entities
        .load()
        .iter()
        .filter(|entity| entity.get_entity().entity_uuid == uuid)
        .count();
    let chunk = world.level.get_entity_chunk(pos).await;
    let live = chunk.live.load(Ordering::Acquire);

    boat.get_entity().remove_passenger(player.entity_id());
    world.set_chunk_forced_for_test(pos, false);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;
    let unloaded = boat.get_entity().is_removed();
    let records = chunk
        .data
        .lock()
        .unwrap()
        .iter()
        .filter(|record| record.get_uuid("UUID") == Some(uuid))
        .count();
    server.shutdown().await;
    assert!(kept, "the boat that carries a player was unloaded");
    assert_eq!(copies, 1, "the boat is not live once");
    assert!(live, "the chunk that is full again has no live entities");
    assert!(unloaded, "the boat stayed live after its player dismounted");
    assert_eq!(records, 1, "the unload did not save the boat once");
    Ok(())
}

/// Spawns a boat at the player and seats the player in it.
fn board_boat(
    world: &std::sync::Arc<super::World>,
    player: &std::sync::Arc<crate::entity::player::Player>,
) -> std::sync::Arc<dyn crate::entity::EntityBase> {
    use crate::entity::{EntityBase, r#type::from_type};
    use pumpkin_data::entity::EntityType;

    let position = pumpkin_util::math::vector3::Vector3::new(8.5, 64.0, 8.5);
    player.get_entity().set_pos(position);
    let boat = from_type(&EntityType::OAK_BOAT, position, world, Uuid::new_v4());
    assert!(world.spawn_entity(boat.clone()));
    assert!(
        boat.get_entity()
            .add_passenger(boat.clone(), player.clone())
    );
    boat
}

fn records_of(chunk: &pumpkin_world::level::SyncEntityChunk, uuid: Uuid) -> usize {
    chunk
        .data
        .lock()
        .unwrap()
        .iter()
        .filter(|record| record.get_uuid("UUID") == Some(uuid))
        .count()
}

fn live_copies(world: &super::World, uuid: Uuid) -> usize {
    world
        .entities
        .load()
        .iter()
        .filter(|entity| entity.get_entity().entity_uuid == uuid)
        .count()
}

fn saved_ride(data: &NbtCompound) -> Option<&NbtCompound> {
    data.get_compound("RootVehicle")?.get_compound("Entity")
}

/// Vanilla `Entity.shouldBeSaved` keeps a vehicle with exactly one player passenger out of the
/// chunk, and `ServerPlayer.saveParentVehicle` writes it to the player data. The player file holds
/// the ride before its chunk drops it. A vehicle with two players stays in the chunk.
#[tokio::test]
async fn a_save_moves_a_ride_with_one_player_to_the_player_file()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{NBTStorage, ai::test_support};
    use pumpkin_data::dimension::Dimension;

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = Vector2::new(0, 0);
    force_test_chunk(&world);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let (second, _second_peer) = test_support::java_sound_recipient(&server, &world, "Second")?;
    let boat = board_boat(&world, &player);
    let uuid = boat.get_entity().entity_uuid;
    let chunk = world.level.get_entity_chunk(pos).await;

    assert!(
        boat.get_entity()
            .add_passenger(boat.clone(), second.clone())
    );
    world.save().await?;
    let shared_records = records_of(&chunk, uuid);
    let mut shared_data = NbtCompound::new();
    NBTStorage::write_nbt(player.as_ref(), &mut shared_data);

    second.remove(true).await;
    world.save().await?;
    let records = records_of(&chunk, uuid);
    let file = server
        .player_data_storage
        .load_data(&player.gameprofile.id)?;
    server.shutdown().await;

    assert_eq!(shared_records, 1, "the chunk lost a boat with two players");
    assert!(!shared_data.has("RootVehicle"));
    assert_eq!(
        records, 0,
        "the chunk saved a boat that rides with its player"
    );
    let file = file.ok_or("the save of the chunk did not write the player file")?;
    let ride = saved_ride(&file).ok_or("the player file has no ride")?;
    assert_eq!(ride.get_string("id"), Some("minecraft:oak_boat"));
    assert_eq!(ride.get_uuid("UUID"), Some(uuid));
    Ok(())
}

/// Vanilla `PlayerList.remove` saves the player, then takes the ride out of the world, and
/// `ServerPlayer.loadAndSpawnParentVehicle` brings it back. `Attach` names the direct vehicle,
/// `Entity` is the root one, and a ride whose UUID is live does not load.
#[tokio::test]
async fn a_ride_leaves_and_joins_with_its_player() -> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::{EntityBase, NBTStorage, ai::test_support, r#type::from_type};
    use pumpkin_data::{dimension::Dimension, entity::EntityType};

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    force_test_chunk(&world);
    world.update_active_chunks();
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let boat = board_boat(&world, &player);
    let boat_uuid = boat.get_entity().entity_uuid;
    let pig = from_type(
        &EntityType::PIG,
        boat.get_entity().pos.load(),
        &world,
        Uuid::new_v4(),
    );
    let pig_uuid = pig.get_entity().entity_uuid;
    assert!(world.spawn_entity(pig.clone()));
    assert!(boat.get_entity().add_passenger(boat.clone(), pig.clone()));
    assert!(
        pig.get_entity()
            .add_passenger_forced(pig.clone(), player.clone())
    );

    player.remove(true).await;
    let left = [boat_uuid, pig_uuid].map(|uuid| live_copies(&world, uuid));
    let file = server
        .player_data_storage
        .load_data(&player.gameprofile.id)?;
    let mut data = NbtCompound::new();
    NBTStorage::write_nbt(player.as_ref(), &mut data);
    server.shutdown().await;
    assert_eq!(left, [0, 0], "the ride stayed in the world");
    let file = file.ok_or("the ride left the world before the player file held it")?;
    assert!(saved_ride(&file).is_some());
    let ride = saved_ride(&data).ok_or("the player data has no ride")?;
    assert_eq!(ride.get_string("id"), Some("minecraft:oak_boat"));
    assert_eq!(
        data.get_compound("RootVehicle")
            .and_then(|ride| ride.get_uuid("Attach")),
        Some(pig_uuid)
    );

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    force_test_chunk(&world);
    world.update_active_chunks();
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    let (late, _late_peer) = test_support::java_sound_recipient(&server, &world, "Late")?;
    NBTStorage::read_nbt_non_mut(player.as_ref(), &data);
    NBTStorage::read_nbt_non_mut(late.as_ref(), &data);
    world.announce_player_join(&player, &server).await;
    world.announce_player_join(&late, &server).await;
    let joined = [boat_uuid, pig_uuid].map(|uuid| live_copies(&world, uuid));
    let vehicles = [&player, &late].map(|player| {
        let entity = player.get_entity();
        let uuid = |vehicle: Arc<dyn EntityBase>| vehicle.get_entity().entity_uuid;
        (
            entity.get_vehicle().map(uuid),
            entity.get_root_vehicle().map(uuid),
        )
    });
    server.shutdown().await;
    assert_eq!(joined, [1, 1], "the ride is not in the world once");
    assert_eq!(vehicles[0], (Some(pig_uuid), Some(boat_uuid)));
    assert_eq!(vehicles[1], (None, None), "a live ride was loaded again");
    Ok(())
}

/// Vanilla `MinecraftServer.saveEverything` saves the chunks right after the players. A vehicle that
/// a save takes out of the player file is in its chunk on the disk, so a crash does not lose it.
#[tokio::test]
async fn a_vehicle_that_leaves_the_player_file_is_written_with_its_chunk()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support;
    use pumpkin_data::dimension::Dimension;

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
    server
        .player_data_storage
        .extract_data_and_save_player(&player)?;
    let load = || server.player_data_storage.load_data(&player.gameprofile.id);
    let riding = load()?.ok_or("no player file")?;

    boat.get_entity().remove_passenger(player.entity_id());
    player.save_on_disconnect(&server).await;
    let left = load()?.ok_or("no player file")?;
    let records = records_of(&chunk, uuid);
    let dirty = chunk.is_dirty();
    server.shutdown().await;

    assert!(saved_ride(&riding).is_some());
    assert!(saved_ride(&left).is_none());
    assert_eq!(
        records, 1,
        "neither the player file nor the chunk has the boat"
    );
    assert!(!dirty, "the chunk was not written");
    Ok(())
}

/// The data of a `GameTest` player is not saved, so its ride stays in the world and in the chunk.
#[tokio::test]
async fn the_ride_of_a_player_without_saved_data_stays_in_the_chunk()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::{GameMode, math::vector3::Vector3};

    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let pos = Vector2::new(0, 0);
    force_test_chunk(&world);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;
    let tester = server
        .spawn_simulated_player(
            &world,
            "Tester",
            Vector3::new(8.5, 64.0, 8.5),
            GameMode::Survival,
        )
        .await?;
    let uuid = board_boat(&world, tester.player()).get_entity().entity_uuid;
    let chunk = world.level.get_entity_chunk(pos).await;

    world.save().await?;
    let records = records_of(&chunk, uuid);
    tester.player().remove(true).await;
    let copies = live_copies(&world, uuid);
    server.shutdown().await;
    assert_eq!(records, 1, "no save holds the boat");
    assert_eq!(copies, 1, "the boat left with a player that is not saved");
    Ok(())
}

/// No entity goes live after the world started to close: the final save already ran.
#[tokio::test]
async fn an_activation_after_the_world_started_to_close_keeps_the_records()
-> Result<(), Box<dyn std::error::Error>> {
    use crate::entity::ai::test_support::world as test_world;

    let folder = tempfile::tempdir()?;
    let world = test_world(&folder);
    let pos = Vector2::new(0, 0);
    let chunk = world.level.get_entity_chunk(pos).await;
    let (record, uuid) = cow_record(&world);
    chunk
        .data
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push(record);

    world.shutdown().await?;
    let loaded = world.activate_entity_chunk(&chunk);

    assert!(loaded.is_none(), "an entity went live after the final save");
    assert!(!is_live(&world, uuid));
    assert_eq!(
        chunk
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len(),
        1
    );
    Ok(())
}

/// Reads the packets the client got up to the keep-alive marker and returns the health of
/// each `CSetHealth` among them.
async fn health_sent_until_marker(
    decoder: &mut pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder<
        tokio::io::BufReader<tokio::io::DuplexStream>,
    >,
    player: &crate::entity::player::Player,
) -> Result<Vec<f32>, Box<dyn std::error::Error>> {
    use pumpkin_data::packet::CURRENT_MC_VERSION;
    use pumpkin_protocol::{
        java::client::play::{CKeepAlive, CSetHealth},
        packet::MultiVersionJavaPacket,
    };

    player
        .client
        .java()
        .ok_or("Expected Java client")?
        .try_send_packet(&CKeepAlive::new(1));
    let mut health = Vec::new();
    loop {
        let packet =
            tokio::time::timeout(std::time::Duration::from_secs(10), decoder.get_raw_packet())
                .await??;
        if packet.id == CKeepAlive::to_id(CURRENT_MC_VERSION) {
            return Ok(health);
        }
        if packet.id == CSetHealth::to_id(CURRENT_MC_VERSION) {
            let bytes = packet.payload.get(..4).ok_or("short health packet")?;
            health.push(f32::from_be_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]));
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn world_info_keeps_the_health_and_the_client_gets_it_again()
-> Result<(), Box<dyn std::error::Error>> {
    use pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder;

    let folder = tempfile::tempdir()?;
    let server = crate::entity::ai::test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
    let (player, peer) =
        crate::entity::ai::test_support::java_sound_recipient(&server, &world, "Wounded")?;
    let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));

    player.set_client_loaded(true);
    player.living_entity.set_health(5.0);
    player.tick_health();
    assert_eq!(
        health_sent_until_marker(&mut decoder, &player).await?,
        [5.0]
    );

    // Both a dimension change and a respawn end here: the client has a new player entity.
    world.send_world_info(&player);
    player.tick_health();

    assert_eq!(player.living_entity.health.load(), 5.0);
    assert_eq!(
        health_sent_until_marker(&mut decoder, &player).await?,
        [5.0]
    );
    server.shutdown().await;
    Ok(())
}
