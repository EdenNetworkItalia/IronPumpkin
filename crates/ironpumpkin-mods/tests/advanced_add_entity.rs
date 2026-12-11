//! The spawn data of an entity with `IEntityWithComplexSpawn` (`neoforge:advanced_add_entity`):
//! an entity that writes spawn data sends it to each `NeoForge` client that starts to track it,
//! after the spawn packet, and to no vanilla client. The client end of a loopback socket reads
//! the packets. The play state of the headless client has the same codec: the entity of
//! `NeoForge` reads the bytes after the length prefix as its spawn data.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

use std::{any::Any, collections::BTreeMap, num::NonZero, sync::Arc, time::Duration};

use ironpumpkin_mods::{
    pumpkin_core::{
        entity::{Entity, EntityBase, living::LivingEntity, player::Player},
        net::java::neoforge::{ConnectionType, NegotiatedState},
        plugin::{
            api::events::network::ConnectionProtocol,
            network_events::{ADVANCED_ADD_ENTITY_CHANNEL, send_to_player},
        },
        world::entity_tracker::TrackedEntity,
    },
    pumpkin_data::{entity::EntityType, packet::CURRENT_MC_VERSION},
    pumpkin_util::math::{vector2::Vector2, vector3::Vector3},
    pumpkin_world::cylindrical_chunk_iterator::Cylindrical,
};
use pumpkin_protocol::{
    codec::var_int::VarInt,
    java::{
        client::play::{CCustomPayload, CSetEntityMetadata, CSpawnEntity},
        neoforge::{NetworkChannel, NetworkPayloadSetup},
        packet_decoder::TCPNetworkDecoder,
    },
    packet::MultiVersionJavaPacket,
    ser::{NetworkReadExt, NetworkWriteExt},
};
use pumpkin_util::identifier::Identifier;

/// The spawn data that the golem writes: its owner name and a charge level.
const OWNER: &[u8] = b"steve";
const CHARGE: u8 = 7;

/// An entity of a mod with spawn data.
struct Golem {
    entity: Entity,
    with_data: bool,
}

impl EntityBase for Golem {
    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn Any {
        self
    }

    fn write_spawn_data(&self, buffer: &mut Vec<u8>) -> bool {
        if !self.with_data {
            return false;
        }
        buffer.write_var_int(&VarInt(OWNER.len() as i32)).unwrap();
        buffer.extend_from_slice(OWNER);
        buffer.push(CHARGE);
        true
    }
}

fn golem(with_data: bool) -> Arc<dyn EntityBase> {
    Arc::new(Golem {
        entity: Entity::new(
            support::world(),
            Vector3::new(8.0, 120.0, 8.0),
            &EntityType::SNOWBALL,
        ),
        with_data,
    })
}

fn neoforge_client() -> NegotiatedState {
    let id = Identifier::parse_static(ADVANCED_ADD_ENTITY_CHANNEL);
    let channel = NetworkChannel {
        id: id.clone(),
        chosen_version: "1".to_owned(),
    };
    NegotiatedState {
        connection_type: ConnectionType::NeoForge,
        payload_setup: NetworkPayloadSetup {
            channels: BTreeMap::from([(ConnectionProtocol::Play, BTreeMap::from([(id, channel)]))]),
        },
        ..NegotiatedState::default()
    }
}

/// The payloads on `channel` that reach the client before the `minecraft:brand` marker that
/// the test sends last.
fn payloads_before_marker(
    player: &Player,
    peer: tokio::net::TcpStream,
    channel: &str,
) -> Vec<Vec<u8>> {
    send_to_player_unchecked(player);
    support::RUNTIME.block_on(async {
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let mut found = Vec::new();
        loop {
            let packet = tokio::time::timeout(Duration::from_secs(10), decoder.get_raw_packet())
                .await
                .unwrap()
                .unwrap();
            if packet.id != CCustomPayload::to_id(CURRENT_MC_VERSION) {
                continue;
            }
            let mut body = &packet.payload[..];
            let packet_channel = body.get_str().unwrap();
            if &*packet_channel == "minecraft:brand" {
                return found;
            }
            if &*packet_channel == channel {
                found.push(body.to_vec());
            }
        }
    })
}

/// The packets that reach the client before the marker, in order: the channel of a custom payload
/// or the name of the other packet kinds that the pairing of an entity sends.
fn pairing_packets(player: &Player, peer: tokio::net::TcpStream) -> Vec<String> {
    send_to_player_unchecked(player);
    support::RUNTIME.block_on(async {
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let mut found = Vec::new();
        loop {
            let packet = tokio::time::timeout(Duration::from_secs(10), decoder.get_raw_packet())
                .await
                .unwrap()
                .unwrap();
            if packet.id == CCustomPayload::to_id(CURRENT_MC_VERSION) {
                let mut body = &packet.payload[..];
                let channel = body.get_str().unwrap();
                if &*channel == "minecraft:brand" {
                    return found;
                }
                found.push(channel.to_string());
            } else if packet.id == CSpawnEntity::to_id(CURRENT_MC_VERSION) {
                found.push("spawn_entity".to_owned());
            } else if packet.id == CSetEntityMetadata::to_id(CURRENT_MC_VERSION) {
                found.push("set_entity_data".to_owned());
            }
        }
    })
}

/// Sends the marker that ends the read. A vanilla client got no channel for it: the marker is
/// on `minecraft:brand`, which every client has.
fn send_to_player_unchecked(player: &Player) {
    send_to_player(player, "minecraft:brand", b"marker").unwrap();
}

fn var_int(value: i32) -> Vec<u8> {
    let mut buf = Vec::new();
    buf.write_var_int(&VarInt(value)).unwrap();
    buf
}

/// The payload that a client reads for `entity_id`: the id, then the length of the data, then the
/// data of [`Golem::write_spawn_data`].
fn expected_payload(entity_id: i32) -> Vec<u8> {
    let mut data = var_int(OWNER.len() as i32);
    data.extend_from_slice(OWNER);
    data.push(CHARGE);
    let mut payload = var_int(entity_id);
    payload.extend(var_int(data.len() as i32));
    payload.extend(data);
    payload
}

#[test]
fn an_entity_with_spawn_data_sends_it_to_a_neoforge_client_that_tracks_it() {
    let _serial = support::serial();
    let (viewer, peer) = support::player_with_peer("SpawnDataViewer", neoforge_client());
    let entity = golem(true);
    let id = entity.get_entity().entity_id;
    let tracked = TrackedEntity::new(entity, 10, 3, true);

    tracked.add_pairing(&viewer);

    assert_eq!(
        payloads_before_marker(&viewer, peer, ADVANCED_ADD_ENTITY_CHANNEL),
        [expected_payload(id)]
    );
}

#[test]
fn an_entity_without_spawn_data_sends_nothing() {
    let _serial = support::serial();
    let (viewer, peer) = support::player_with_peer("SpawnDataNone", neoforge_client());
    let tracked = TrackedEntity::new(golem(false), 10, 3, true);

    tracked.add_pairing(&viewer);

    assert!(payloads_before_marker(&viewer, peer, ADVANCED_ADD_ENTITY_CHANNEL).is_empty());
}

#[test]
fn a_vanilla_client_gets_no_spawn_data() {
    let _serial = support::serial();
    let (viewer, peer) = support::player_with_peer("SpawnDataVanilla", NegotiatedState::default());
    let tracked = TrackedEntity::new(golem(true), 10, 3, true);

    tracked.add_pairing(&viewer);

    assert!(payloads_before_marker(&viewer, peer, ADVANCED_ADD_ENTITY_CHANNEL).is_empty());
}

/// `ServerEntity.sendPairingData`: the spawn packet, the spawn data of `NeoForge`, then the entity
/// data, and one spawn data payload for each pairing.
#[test]
fn the_spawn_data_comes_between_the_spawn_packet_and_the_entity_data_once_per_pairing() {
    let _serial = support::serial();
    let (viewer, peer) = support::player_with_peer("SpawnDataOrder", neoforge_client());
    let entity = golem(true);
    // A set shared flag gives the entity a metadata packet.
    entity
        .get_entity()
        .flags
        .store(1, std::sync::atomic::Ordering::Relaxed);
    let tracked = TrackedEntity::new(entity, 10, 3, true);

    tracked.add_pairing(&viewer);

    assert_eq!(
        pairing_packets(&viewer, peer),
        [
            "spawn_entity",
            ADVANCED_ADD_ENTITY_CHANNEL,
            "set_entity_data"
        ]
    );
}

/// An entity whose spawn data changes the tracker of its world, as the spawn data of a mod can: it
/// removes the entity that is being paired.
struct Vanishing {
    entity: Entity,
    armed: std::sync::atomic::AtomicBool,
}

impl EntityBase for Vanishing {
    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn Any {
        self
    }

    fn write_spawn_data(&self, _buffer: &mut Vec<u8>) -> bool {
        if self.armed.load(std::sync::atomic::Ordering::SeqCst) {
            let world = self.entity.world.load_full();
            world.entity_tracker.remove_entity(self, &world);
        }
        false
    }
}

/// The spawn data of a mod runs with no lock of the tracker held: an entity that removes itself
/// from the tracker while a respawned player pairs with it does not block on the entity map.
#[test]
fn a_spawn_data_writer_that_changes_the_tracker_does_not_deadlock_the_pairing() {
    let _serial = support::serial();
    let world = support::world();
    let (viewer, _peer) = support::player_with_peer("SpawnDataLock", neoforge_client());
    let chunk = Vector2::new(0, 0);
    viewer
        .watched_section
        .store(Cylindrical::new(chunk, NonZero::new(8).unwrap()));
    viewer
        .chunk_sender
        .lock()
        .unwrap()
        .mark_sent_out_of_band(chunk);
    let vanishing = Arc::new(Vanishing {
        entity: Entity::new(
            world.clone(),
            Vector3::new(8.0, 120.0, 8.0),
            &EntityType::SNOWBALL,
        ),
        armed: std::sync::atomic::AtomicBool::new(false),
    });
    let entity: Arc<dyn EntityBase> = vanishing.clone();
    let id = entity.get_entity().entity_id;
    world.entity_tracker.add_entity(&entity, &world);
    assert!(world.entity_tracker.has_entity_with_id(id));
    vanishing
        .armed
        .store(true, std::sync::atomic::Ordering::SeqCst);

    let (done, finished) = std::sync::mpsc::channel();
    let pairing_world = world.clone();
    std::thread::spawn(move || {
        pairing_world
            .entity_tracker
            .repair_respawned_player(&viewer, &pairing_world);
        done.send(()).unwrap();
    });

    assert!(
        finished.recv_timeout(Duration::from_secs(20)).is_ok(),
        "the pairing deadlocked on the entity map"
    );
    assert!(
        !world.entity_tracker.has_entity_with_id(id),
        "the spawn data ran and removed the entity"
    );
}
