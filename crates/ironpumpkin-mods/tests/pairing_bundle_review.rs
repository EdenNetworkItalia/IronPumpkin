//! Review tests of the pairing bundle: what a client keeps when other threads, locks, plugins and
//! mods act during a pairing.
#![expect(
    clippy::unwrap_used,
    clippy::print_stdout,
    reason = "a test fails on the first missing value, and the measurement prints its result"
)]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

use std::{
    any::Any,
    collections::BTreeMap,
    io::{self, Read},
    sync::{
        Arc, Barrier, Mutex, PoisonError,
        atomic::{AtomicU64, Ordering},
        mpsc::channel,
    },
    time::{Duration, Instant},
};

use ironpumpkin_mods::{
    ModInit, NativeMod,
    content::EntityTypeBuilder,
    data_components::{DataComponentType, DataComponentTypeBuilder},
    pumpkin_core::{
        entity::{
            Entity, EntityBase, attributes::send_attribute_updates_for_living,
            living::LivingEntity, player::Player,
        },
        net::java::neoforge::{ConnectionType, NegotiatedState},
        plugin::{
            BoxFuture, EventHandler, EventPriority, network_events::send_to_player,
            player::player_teleport::TeleportCause, server::packet::PacketSentEvent,
            startup::STARTUP_HOOK,
        },
        server::Server,
        world::entity_tracker::TrackedEntity,
    },
    pumpkin_data::{
        attributes::Attributes, data_component_impl::EquipmentSlot, dynamic::ContentIds,
        entity::EntityType, item::Item, item_stack::ItemStack, packet::CURRENT_MC_VERSION,
    },
    pumpkin_util::math::vector3::Vector3,
    register_mod,
};
use pumpkin_protocol::{
    ConnectionState, ServerPacket,
    java::{
        client::play::{
            CBundleDelimiter, CCustomPayload, CEntityPositionSync, CKeepAlive, CRemoveEntities,
            CSetEquipment, CSetPassengers, CSpawnEntity, CStartConfiguration, CUpdateAttributes,
            CUpdateEntityPosRot, CUpdateEntityRot,
        },
        packet_decoder::TCPNetworkDecoder,
    },
    packet::MultiVersionJavaPacket,
    ser::NetworkReadExt,
};

type Action = Box<dyn FnOnce() + Send>;

const PROBE: DataComponentType<i32> = DataComponentType::new("pairingreview:probe");
const TURRET: &str = "pairingreview:turret";
static ON_ENCODE: Mutex<Option<Action>> = Mutex::new(None);

/// Runs the action on another thread, and waits for it.
fn run(action: &Mutex<Option<Action>>) {
    let action = action.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(action) = action {
        std::thread::spawn(action).join().unwrap();
    }
}

#[expect(
    clippy::trivially_copy_pass_by_ref,
    reason = "the signature that `stream_codec` takes"
)]
fn encode(value: &i32) -> Vec<u8> {
    run(&ON_ENCODE);
    value.to_le_bytes().to_vec()
}

fn decode(read: &mut dyn Read) -> io::Result<i32> {
    let mut bytes = [0u8; 4];
    read.read_exact(&mut bytes)?;
    Ok(i32::from_le_bytes(bytes))
}

fn spawn(entity: Entity) -> Arc<dyn EntityBase> {
    Arc::new(entity)
}

struct ReviewMod;

impl NativeMod for ReviewMod {
    fn id(&self) -> &'static str {
        "pairingreview"
    }

    fn display_name(&self) -> &'static str {
        "Pairing Review"
    }

    fn version(&self) -> &'static str {
        "1.0.0"
    }

    fn init(&self, cx: &mut ModInit) {
        cx.register_data_component_type(
            DataComponentTypeBuilder::<i32>::new(PROBE.name()).stream_codec(encode, decode),
        )
        .unwrap();
        cx.register_entity_type(
            EntityTypeBuilder::new(TURRET, &EntityType::ITEM_DISPLAY),
            spawn,
        )
        .unwrap();
    }
}

register_mod!(ReviewMod);

/// A living entity whose spawn data runs an action of another thread.
struct Golem {
    living: LivingEntity,
    on_spawn_data: Mutex<Option<Action>>,
}

impl EntityBase for Golem {
    fn get_entity(&self) -> &Entity {
        &self.living.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        Some(&self.living)
    }

    fn cast_any(&self) -> &dyn Any {
        self
    }

    fn write_spawn_data(&self, buffer: &mut Vec<u8>) -> bool {
        run(&self.on_spawn_data);
        buffer.push(7);
        true
    }
}

fn base(entity_type: &'static EntityType) -> Entity {
    Entity::new(support::world(), Vector3::new(8.0, 120.0, 8.0), entity_type)
}

fn golem(entity_type: &'static EntityType) -> Arc<Golem> {
    Arc::new(Golem {
        living: LivingEntity::new(base(entity_type)),
        on_spawn_data: Mutex::new(None),
    })
}

fn track(entity: Arc<dyn EntityBase>) -> Arc<TrackedEntity> {
    Arc::new(TrackedEntity::new(entity, 10, 3, true))
}

fn viewer(name: &str, negotiated: NegotiatedState) -> (Arc<Player>, tokio::net::TcpStream) {
    let _ = STARTUP_HOOK.set(ironpumpkin_mods::init_mods);
    let (viewer, peer) = support::player_with_peer(name, negotiated);
    viewer.client.set_player(viewer.clone());
    let java = viewer.client.java().unwrap();
    java.connection_state.store(ConnectionState::Play);
    (viewer, peer)
}

fn real_ids() -> NegotiatedState {
    NegotiatedState {
        connection_type: ConnectionType::NeoForge,
        content_ids: ContentIds::Real,
        ..NegotiatedState::default()
    }
}

struct Packet {
    id: i32,
    payload: Vec<u8>,
}

impl Packet {
    fn is<P: MultiVersionJavaPacket>(&self) -> bool {
        self.id == P::to_id(CURRENT_MC_VERSION)
    }

    fn first_var_int(&self) -> i32 {
        (&self.payload[..]).get_var_int().unwrap().0
    }

    fn read<P: MultiVersionJavaPacket + for<'a> ServerPacket<'a>>(&self) -> Option<P> {
        self.is::<P>()
            .then(|| P::read(&mut &self.payload[..], &CURRENT_MC_VERSION).unwrap())
    }
}

/// The packets that reach the client before a marker that goes out last.
fn packets(viewer: &Player, peer: tokio::net::TcpStream) -> Vec<Packet> {
    send_to_player(viewer, "minecraft:brand", b"marker").unwrap();
    support::RUNTIME.block_on(async {
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let mut found = Vec::new();
        loop {
            let packet = tokio::time::timeout(Duration::from_secs(60), decoder.get_raw_packet())
                .await
                .unwrap()
                .unwrap();
            if packet.id == CCustomPayload::to_id(CURRENT_MC_VERSION)
                && *(&packet.payload[..]).get_str().unwrap() == *"minecraft:brand"
            {
                return found;
            }
            found.push(Packet {
                id: packet.id,
                payload: packet.payload.to_vec(),
            });
        }
    })
}

/// `ServerEntity.sendPairingData` reads `getItemBySlot` for each `EquipmentSlot`, which for a player
/// holds the selected hotbar stack as the main hand.
#[test]
fn a_player_that_comes_into_view_shows_its_held_item() {
    let _serial = support::serial();
    let target = support::player("HeldTarget");
    target
        .inventory
        .set_held_item(ItemStack::new(1, &Item::IRON_SWORD));
    let (viewer, peer) = viewer("HeldViewer", NegotiatedState::default());

    track(target).add_pairing(&viewer);

    let equipment = packets(&viewer, peer)
        .iter()
        .find_map(Packet::read::<CSetEquipment>);
    assert!(
        equipment.is_some_and(|packet| packet
            .equipment
            .iter()
            .any(|(slot, _)| *slot == EquipmentSlot::MAIN_HAND.discriminant())),
        "the viewer sees an empty main hand"
    );
}

/// `ServerEntity.sendPairingData` runs on the server thread, so a turn comes before it or after it.
/// Here the spawn packet has the old rotation, the position does not change, and the packet of the
/// turn reaches the client before the bundle.
#[test]
fn a_turn_during_the_pairing_reaches_the_viewer() {
    let _serial = support::serial();
    let golem = golem(&EntityType::ZOMBIE);
    let tracked = track(golem.clone());
    let (viewer, peer) = viewer("TurnViewer", spawn_data_client());
    let turned = golem.clone();
    *golem.on_spawn_data.lock().unwrap() = Some(Box::new(move || {
        let entity = turned.get_entity();
        entity
            .teleport_and_return(
                entity.pos.load(),
                Some(90.0),
                None,
                &support::world(),
                TeleportCause::Plugin,
            )
            .unwrap();
    }));

    tracked.add_pairing(&viewer);
    assert!(golem.on_spawn_data.lock().unwrap().is_none());
    tracked.send_changes(&support::world());

    let packets = packets(&viewer, peer);
    let bundle_end = packets
        .iter()
        .rposition(Packet::is::<CBundleDelimiter>)
        .unwrap();
    assert!(
        packets[bundle_end..]
            .iter()
            .any(|packet| packet.is::<CEntityPositionSync>()
                || packet.is::<CUpdateEntityRot>()
                || packet.is::<CUpdateEntityPosRot>()),
        "the viewer keeps the old body rotation"
    );
}

/// A `NeoForge` client that negotiated the channel of the spawn data.
fn spawn_data_client() -> NegotiatedState {
    use ironpumpkin_mods::pumpkin_core::plugin::{
        api::events::network::ConnectionProtocol, network_events::ADVANCED_ADD_ENTITY_CHANNEL,
    };
    use pumpkin_protocol::java::neoforge::{NetworkChannel, NetworkPayloadSetup};
    use pumpkin_util::identifier::Identifier;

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

/// `ServerEntity.sendPairingData` always sends the riders. A thread that only reads the riders
/// sends no packet after it, so nothing gives them to the viewer later.
#[test]
fn riders_behind_the_lock_of_a_reader_reach_the_viewer() {
    let _serial = support::serial();
    let (viewer, peer) = viewer("ReaderViewer", NegotiatedState::default());
    let vehicle = golem(&EntityType::PIG);
    let rider = golem(&EntityType::COW);
    let id = vehicle.get_entity().entity_id;
    vehicle.get_entity().passengers.lock().unwrap().push(rider);
    let tracked = track(vehicle.clone());

    let reader = vehicle.get_entity().passengers.lock().unwrap();
    tracked.add_pairing(&viewer);
    drop(reader);
    for _ in 0..4 {
        tracked.send_changes(&support::world());
    }

    assert!(
        packets(&viewer, peer)
            .iter()
            .any(|packet| packet.is::<CSetPassengers>() && packet.first_var_int() == id),
        "the viewer never learns the rider"
    );
}

/// The chunk tasks of several viewers pair one boat at once. A boat has no equipment lock, so the
/// pairings meet at the lock of the riders.
#[test]
fn viewers_that_pair_one_vehicle_at_once_all_get_its_riders() {
    const VIEWERS: usize = 8;
    const ROUNDS: usize = 400;
    let _serial = support::serial();
    let boat: Arc<dyn EntityBase> = Arc::new(base(&EntityType::OAK_BOAT));
    let rider = golem(&EntityType::COW);
    boat.get_entity().passengers.lock().unwrap().push(rider);
    let tracked = track(boat);
    let viewers: Vec<_> = (0..VIEWERS)
        .map(|index| viewer(&format!("Boat{index}"), NegotiatedState::default()))
        .collect();
    let barrier = Barrier::new(VIEWERS);

    std::thread::scope(|scope| {
        for (viewer, _) in &viewers {
            scope.spawn(|| {
                for _ in 0..ROUNDS {
                    barrier.wait();
                    tracked.add_pairing(viewer);
                    barrier.wait();
                    tracked.remove_player(viewer);
                }
            });
        }
    });

    let mut lost = 0;
    for (viewer, peer) in viewers {
        let packets = packets(&viewer, peer);
        let spawns = packets.iter().filter(|p| p.is::<CSpawnEntity>()).count();
        assert_eq!(spawns, ROUNDS);
        // Each pairing ends with the removal packet, so a missing packet is a lost rider.
        lost += packets
            .split(Packet::is::<CRemoveEntities>)
            .filter(|pairing| {
                pairing.iter().any(Packet::is::<CSpawnEntity>)
                    && !pairing.iter().any(Packet::is::<CSetPassengers>)
            })
            .count();
    }
    println!("lost riders: {lost} of {}", VIEWERS * ROUNDS);
    assert_eq!(lost, 0, "of {} pairings", VIEWERS * ROUNDS);
}

/// `ClientPacketListener.handleUpdateAttributes` throws for an entity that is not living, which
/// ends the connection. A vanilla client sees the display type of a mod entity type.
#[test]
fn a_vanilla_client_gets_no_attributes_for_a_type_that_it_sees_as_not_living() {
    let _serial = support::serial();
    let (viewer, peer) = viewer("DisplayViewer", NegotiatedState::default());
    let turret = EntityType::from_name(TURRET).unwrap();
    assert_eq!(turret.display_type(), &EntityType::ITEM_DISPLAY);
    let turret = golem(turret);
    // A mod type has no default attributes: the mod sets the ones that it uses.
    turret
        .living
        .set_attribute_base(&Attributes::MAX_HEALTH, 40.0);

    track(turret).add_pairing(&viewer);

    assert!(
        !packets(&viewer, peer)
            .iter()
            .any(Packet::is::<CUpdateAttributes>),
        "the client throws at this packet"
    );
}

/// The stream codec of a data component is mod code. The rule of the repository: no mod callback
/// runs under a lock.
#[test]
fn the_codec_of_a_mod_component_runs_without_the_locks_of_the_entity() {
    let _serial = support::serial();
    let (viewer, peer) = viewer("CodecViewer", real_ids());
    let golem = golem(&EntityType::ZOMBIE);
    let mut stack = ItemStack::new(1, &Item::STICK);
    PROBE.set(&mut stack, &9).unwrap();
    golem
        .living
        .entity_equipment
        .lock()
        .unwrap()
        .equipment
        .insert(EquipmentSlot::HEAD, stack);
    let held = Arc::new(Mutex::new(None));
    let (probed, result) = (golem.clone(), held.clone());
    *ON_ENCODE.lock().unwrap() = Some(Box::new(move || {
        let (living, entity) = (&probed.living, probed.get_entity());
        let mut locks = Vec::new();
        // The field is private, and `set_vehicle` waits for its lock.
        let (rider, (done, vehicle)) = (probed.clone(), channel());
        std::thread::spawn(move || {
            rider.get_entity().set_vehicle(None);
            let _ = done.send(());
        });
        let tries = [
            ("equipment", living.entity_equipment.try_lock().is_ok()),
            ("attributes", living.attributes.try_write().is_ok()),
            ("effects", living.active_effects.try_lock().is_ok()),
            ("riders", entity.passengers.try_lock().is_ok()),
            (
                "vehicle",
                vehicle.recv_timeout(Duration::from_secs(5)).is_ok(),
            ),
            ("leash", entity.leashed_to.try_lock().is_ok()),
        ];
        for (name, free) in tries {
            if !free {
                locks.push(name);
            }
        }
        *result.lock().unwrap() = Some(locks);
    }));

    track(golem).add_pairing(&viewer);
    drop(packets(&viewer, peer));

    assert_eq!(held.lock().unwrap().take(), Some(Vec::new()));
}

/// A viewer that leaves and returns while its first pairing runs gets one bundle, after the
/// removal.
#[test]
fn a_viewer_that_leaves_and_returns_during_the_pairing_gets_one_bundle() {
    let _serial = support::serial();
    let (viewer, peer) = viewer("ReturnViewer", spawn_data_client());
    let golem = golem(&EntityType::ZOMBIE);
    let tracked = track(golem.clone());
    let (other, player) = (tracked.clone(), viewer.clone());
    *golem.on_spawn_data.lock().unwrap() = Some(Box::new(move || {
        other.remove_player(&player);
        other.add_pairing(&player);
    }));

    tracked.add_pairing(&viewer);

    let packets = packets(&viewer, peer);
    assert!(packets[0].is::<CRemoveEntities>());
    assert!(packets[1].is::<CBundleDelimiter>());
    assert!(packets.last().unwrap().is::<CBundleDelimiter>());
    let count = |is: fn(&Packet) -> bool| packets.iter().filter(|packet| is(packet)).count();
    assert_eq!(count(Packet::is::<CBundleDelimiter>), 2);
    assert_eq!(count(Packet::is::<CSpawnEntity>), 1);
}

/// Changes the packets of one player in a fixed random sequence.
struct Chaos {
    player: uuid::Uuid,
    state: AtomicU64,
}

impl EventHandler<PacketSentEvent> for Chaos {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        let version = CURRENT_MC_VERSION;
        if event.player.gameprofile.id == self.player
            && event.packet_id != CCustomPayload::to_id(version)
        {
            let mut state = self.state.load(Ordering::Relaxed);
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            self.state.store(state, Ordering::Relaxed);
            let choice = state % 16;
            event.cancelled = choice & 1 == 1 && choice < 8;
            if choice & 2 == 2 && choice < 8 {
                let payload = 5i64.to_be_bytes().to_vec().into();
                event
                    .extra_packets
                    .push((CKeepAlive::to_id(version), payload));
            }
            if choice == 4 || choice == 5 {
                let id = CStartConfiguration::to_id(version);
                event.extra_packets.push((id, event.payload.slice(..0)));
            }
        }
        Box::pin(async {})
    }
}

/// `PacketBundlePacker`: a terminal packet inside a bundle is an error, and an open bundle keeps
/// every later packet from the client.
#[test]
fn no_choice_of_a_plugin_leaves_a_bundle_open() {
    let _serial = support::serial();
    let (viewer, peer) = viewer("ChaosViewer", NegotiatedState::default());
    support::server()
        .plugin_manager
        .register::<PacketSentEvent, _>(
            Arc::new(Chaos {
                player: viewer.gameprofile.id,
                state: AtomicU64::new(0x9E37_79B9_7F4A_7C15),
            }),
            EventPriority::Normal,
            true,
        );
    let golem = golem(&EntityType::ZOMBIE);
    golem
        .living
        .entity_equipment
        .lock()
        .unwrap()
        .equipment
        .insert(EquipmentSlot::HEAD, ItemStack::new(1, &Item::STICK));
    let tracked = track(golem);
    for _ in 0..500 {
        tracked.add_pairing(&viewer);
        tracked.remove_player(&viewer);
    }

    let packets = packets(&viewer, peer);
    let (mut open, mut bundles, mut empty) = (false, 0, false);
    for packet in &packets {
        if packet.is::<CBundleDelimiter>() {
            assert!(!(open && empty), "an empty bundle");
            open = !open;
            empty = open;
            bundles += usize::from(open);
        } else {
            assert!(
                !(open && packet.is::<CStartConfiguration>()),
                "a terminal packet inside a bundle"
            );
            empty = false;
        }
    }
    assert!(!open, "an open bundle");
    assert!(bundles > 100, "{bundles}");
}

/// One thread changes the entity and sends each change, another one makes the viewer leave and
/// return. After the last change the client has the last state.
#[test]
fn a_client_ends_with_the_last_equipment_and_attribute() {
    const CHANGES: u8 = 60;
    const ROUNDS: usize = 40;
    let _serial = support::serial();
    let (viewer, peer) = viewer("LastViewer", NegotiatedState::default());
    let golem = golem(&EntityType::ZOMBIE);
    let id = golem.get_entity().entity_id;
    let world = support::world();
    let entity: Arc<dyn EntityBase> = golem.clone();
    world.entity_tracker.add_entity(&entity, &world);
    let tracked = world.entity_tracker.get_tracked_entity(id).unwrap();
    let barrier = Barrier::new(2);

    std::thread::scope(|scope| {
        scope.spawn(|| {
            for _ in 0..ROUNDS {
                barrier.wait();
                for change in 1..=CHANGES {
                    golem
                        .living
                        .entity_equipment
                        .lock()
                        .unwrap()
                        .equipment
                        .insert(EquipmentSlot::HEAD, ItemStack::new(change, &Item::STICK));
                    golem.living.detect_equipment_updates(golem.as_ref());
                    golem
                        .living
                        .set_attribute_base(&Attributes::MAX_HEALTH, f64::from(change));
                    send_attribute_updates_for_living(
                        &golem.living,
                        vec![Attributes::MAX_HEALTH.clone()],
                    );
                }
                barrier.wait();
            }
        });
        for round in 0..ROUNDS {
            barrier.wait();
            for _ in 0..30 {
                tracked.remove_player(&viewer);
                tracked.add_pairing(&viewer);
            }
            barrier.wait();
            let java = viewer.client.java().unwrap();
            assert!(java.try_send_packet(&CKeepAlive::new(round as i64)));
        }
    });

    let packets = packets(&viewer, peer);
    let (mut known, mut count, mut health, mut rounds) = (false, 0, 0.0, 0);
    for packet in &packets {
        if packet.is::<CSpawnEntity>() && packet.first_var_int() == id {
            (known, count, health) = (true, 0, 0.0);
        } else if packet.is::<CRemoveEntities>() {
            known = false;
        } else if let Some(equipment) = packet.read::<CSetEquipment>()
            && known
            && equipment.entity_id.0 == id
        {
            count = equipment.equipment[0].1.0.item_count;
        } else if let Some(attributes) = packet.read::<CUpdateAttributes>()
            && known
            && attributes.entity_id.0 == id
        {
            for property in attributes.properties {
                if property.id.0 == i32::from(Attributes::MAX_HEALTH.id) {
                    health = property.value;
                }
            }
        } else if packet.is::<CKeepAlive>() {
            rounds += 1;
            assert!(known);
            assert_eq!(count, CHANGES, "round {rounds}");
            assert!((health - f64::from(CHANGES)).abs() < 1e-9, "round {rounds}");
        }
    }
    assert_eq!(rounds, ROUNDS);
}

/// The cost of 200 armored players that see each other, for some of the viewers.
#[test]
#[ignore = "a measurement"]
fn the_cost_of_a_pairing() {
    const VIEWERS: usize = 20;
    const ROUNDS: u32 = 10;
    let _serial = support::serial();
    let targets: Vec<_> = (0..200)
        .map(|index| {
            let target = support::player(&format!("Target{index}"));
            let mut equipment = target.living_entity.entity_equipment.lock().unwrap();
            for (slot, item) in [
                (EquipmentSlot::HEAD, &Item::DIAMOND_HELMET),
                (EquipmentSlot::CHEST, &Item::DIAMOND_CHESTPLATE),
                (EquipmentSlot::LEGS, &Item::DIAMOND_LEGGINGS),
                (EquipmentSlot::FEET, &Item::DIAMOND_BOOTS),
            ] {
                equipment.equipment.insert(slot, ItemStack::new(1, item));
            }
            drop(equipment);
            track(target)
        })
        .collect();
    let mut drains = Vec::new();
    let viewers: Vec<_> = (0..VIEWERS)
        .map(|index| {
            let (viewer, mut peer) = viewer(&format!("Cost{index}"), NegotiatedState::default());
            drains
                .push(support::RUNTIME.spawn(async move {
                    tokio::io::copy(&mut peer, &mut tokio::io::sink()).await
                }));
            viewer
        })
        .collect();
    let mut best = Duration::MAX;
    let mut bytes = 0;
    for _ in 0..ROUNDS {
        let start = Instant::now();
        for viewer in &viewers {
            for target in &targets {
                target.add_pairing(viewer);
            }
        }
        best = best.min(start.elapsed());
        for viewer in &viewers {
            for target in &targets {
                target.remove_player(viewer);
            }
            let java = viewer.client.java().unwrap();
            bytes = bytes.max(java.pending_bytes.load(Ordering::Relaxed));
            while java.pending_bytes.load(Ordering::Relaxed) > 0 {
                std::thread::yield_now();
            }
        }
    }
    let pairings = (VIEWERS * targets.len()) as u32;
    println!(
        "best round: {:?} per pairing, highest pending bytes of a viewer: {bytes}",
        best / pairings
    );
    drop(drains);
}
