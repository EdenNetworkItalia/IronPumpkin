//! The pairing packets of an entity reach a Java client as one bundle (`ServerEntity.addPairing`
//! with the `NeoForge` patch of `ServerEntity.sendPairingData`). The client end of a loopback
//! socket reads the packets. The callbacks of the mod are the places where another thread acts
//! during a pairing, so no test depends on timing.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

use std::{
    any::Any,
    collections::BTreeMap,
    sync::{Arc, Mutex, OnceLock, PoisonError},
    time::Duration,
};

use ironpumpkin_mods::{
    ModInit, NativeMod,
    attachments::{
        AttachmentAccess, AttachmentType, AttachmentTypeBuilder, SYNC_ATTACHMENTS_CHANNEL,
    },
    pumpkin_core::{
        entity::{Entity, EntityBase, living::LivingEntity, player::Player},
        net::{
            MAX_PENDING_BYTES,
            java::{
                JavaClient,
                neoforge::{ConnectionType, NegotiatedState},
            },
        },
        plugin::{
            BoxFuture, EventHandler, EventPriority,
            api::events::network::ConnectionProtocol,
            guest_call::{self, GuestCall},
            network_events::{ADVANCED_ADD_ENTITY_CHANNEL, send_to_player},
            player::player_teleport::TeleportCause,
            server::packet::PacketSentEvent,
            startup::STARTUP_HOOK,
        },
        server::Server,
        world::entity_tracker::TrackedEntity,
    },
    pumpkin_data::{
        data_component::DataComponent,
        data_component_impl::{CustomModelDataImpl, DataComponentImpl, EquipmentSlot},
        entity::EntityType,
        item::Item,
        item_stack::ItemStack,
        packet::CURRENT_MC_VERSION,
    },
    pumpkin_util::math::vector3::Vector3,
    register_mod,
};
use pumpkin_protocol::{
    ConnectionState,
    codec::var_int::VarInt,
    java::{
        client::play::{
            CBundleDelimiter, CCustomPayload, CEntityPositionSync, CHeadRot, CKeepAlive,
            CRemoveEntities, CSetEntityLink, CSetEntityMetadata, CSetEquipment, CSetPassengers,
            CSpawnEntity, CStartConfiguration, CUpdateAttributes,
        },
        neoforge::{NetworkChannel, NetworkPayloadSetup},
        packet_decoder::TCPNetworkDecoder,
    },
    packet::MultiVersionJavaPacket,
    ser::{NetworkReadExt, NetworkWriteExt},
};
use pumpkin_util::{identifier::Identifier, version::JavaMinecraftVersion};

/// What another thread does while a callback of the mod runs.
type Action = Box<dyn FnOnce() + Send>;

static MANA: OnceLock<AttachmentType<i32>> = OnceLock::new();
static ON_SYNC: Mutex<Option<Action>> = Mutex::new(None);

/// Runs the action on another thread, and waits for it.
fn run(action: &Mutex<Option<Action>>) {
    let action = action.lock().unwrap_or_else(PoisonError::into_inner).take();
    if let Some(action) = action {
        std::thread::spawn(action).join().unwrap();
    }
}

struct PairingMod;

impl NativeMod for PairingMod {
    fn id(&self) -> &'static str {
        "pairingtest"
    }

    fn display_name(&self) -> &'static str {
        "Pairing Test"
    }

    fn version(&self) -> &'static str {
        "1.0.0"
    }

    fn init(&self, cx: &mut ModInit) {
        let mana = cx
            .register_attachment_type(
                "pairingtest:mana",
                AttachmentTypeBuilder::new(|| 0).sync_with(|buf, mana| {
                    run(&ON_SYNC);
                    buf.write_var_int(&VarInt(*mana)).unwrap();
                }),
            )
            .unwrap();
        MANA.set(mana).unwrap();
    }
}

register_mod!(PairingMod);

/// A living entity of a mod with spawn data.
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

fn entity(entity_type: &'static EntityType) -> Arc<Golem> {
    let entity = Entity::new(support::world(), Vector3::new(8.0, 120.0, 8.0), entity_type);
    Arc::new(Golem {
        living: LivingEntity::new(entity),
        on_spawn_data: Mutex::new(None),
    })
}

/// An entity that has each packet of the pairing, its tracker, and the entities it depends on.
struct Scene {
    golem: Arc<Golem>,
    tracked: Arc<TrackedEntity>,
    viewer: Arc<Player>,
    peer: tokio::net::TcpStream,
    _others: Vec<Arc<Golem>>,
}

impl Scene {
    /// The viewer is a `NeoForge` client in the play state, linked to its connection as a join
    /// does.
    fn new(name: &str) -> Self {
        let _ = STARTUP_HOOK.set(ironpumpkin_mods::init_mods);
        let (viewer, peer) = support::player_with_peer(name, neoforge_client());
        viewer.client.set_player(viewer.clone());
        let java = viewer.client.java().unwrap();
        java.connection_state.store(ConnectionState::Play);

        let golem = entity(&EntityType::ZOMBIE);
        let [rider, vehicle, holder] = [(); 3].map(|()| entity(&EntityType::COW));
        let base = golem.get_entity();
        // A set shared flag gives the entity a metadata packet.
        base.flags.store(1, std::sync::atomic::Ordering::Relaxed);
        golem
            .living
            .entity_equipment
            .lock()
            .unwrap()
            .equipment
            .insert(
                EquipmentSlot::MAIN_HAND,
                ItemStack::new(1, &Item::IRON_SWORD),
            );
        base.passengers.lock().unwrap().push(rider.clone());
        vehicle
            .get_entity()
            .passengers
            .lock()
            .unwrap()
            .push(golem.clone());
        let vehicle_base: Arc<dyn EntityBase> = vehicle.clone();
        *base.vehicle.lock().unwrap() = Some(Arc::downgrade(&vehicle_base));
        let holder_base: Arc<dyn EntityBase> = holder.clone();
        *base.leashed_to.lock().unwrap() = Some(Arc::downgrade(&holder_base));
        base.set_data(*MANA.get().unwrap(), 5);
        Self {
            tracked: Arc::new(TrackedEntity::new(golem.clone(), 10, 3, true)),
            golem,
            viewer,
            peer,
            _others: vec![rider, vehicle, holder],
        }
    }

    fn java(&self) -> &JavaClient {
        self.viewer.client.java().unwrap()
    }

    fn during_spawn_data(&self, action: impl FnOnce() + Send + 'static) {
        *self.golem.on_spawn_data.lock().unwrap() = Some(Box::new(action));
    }

    /// The names of the packets that reach the client before the marker `minecraft:brand`, which
    /// goes out last. Two entity data packets in a row count once.
    fn packets(self) -> Vec<String> {
        send_to_player(&self.viewer, "minecraft:brand", b"marker").unwrap();
        read_packets(self.peer)
    }
}

fn neoforge_client() -> NegotiatedState {
    let channels = [ADVANCED_ADD_ENTITY_CHANNEL, SYNC_ATTACHMENTS_CHANNEL].map(|channel| {
        let id = Identifier::parse_static(channel);
        let channel = NetworkChannel {
            id: id.clone(),
            chosen_version: "1".to_owned(),
        };
        (id, channel)
    });
    NegotiatedState {
        connection_type: ConnectionType::NeoForge,
        payload_setup: NetworkPayloadSetup {
            channels: BTreeMap::from([(ConnectionProtocol::Play, BTreeMap::from(channels))]),
        },
        ..NegotiatedState::default()
    }
}

/// The names of the packets up to the marker, or up to the end of the connection.
fn read_packets(peer: tokio::net::TcpStream) -> Vec<String> {
    let version = CURRENT_MC_VERSION;
    let names = BTreeMap::from([
        (CBundleDelimiter::to_id(version), DELIMITER),
        (CSpawnEntity::to_id(version), "add_entity"),
        (CSetEntityMetadata::to_id(version), "set_entity_data"),
        (CHeadRot::to_id(version), "rotate_head"),
        (CUpdateAttributes::to_id(version), "update_attributes"),
        (CSetEquipment::to_id(version), "set_equipment"),
        (CSetPassengers::to_id(version), "set_passengers"),
        (CSetEntityLink::to_id(version), "set_entity_link"),
        (CEntityPositionSync::to_id(version), "entity_position_sync"),
        (CRemoveEntities::to_id(version), "remove_entities"),
        (CKeepAlive::to_id(version), KEEP_ALIVE),
        (CStartConfiguration::to_id(version), "start_configuration"),
    ]);
    support::RUNTIME.block_on(async {
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let mut found: Vec<String> = Vec::new();
        loop {
            let packet = tokio::time::timeout(Duration::from_secs(30), decoder.get_raw_packet())
                .await
                .unwrap();
            let Ok(packet) = packet else {
                return found;
            };
            let name = if packet.id == CCustomPayload::to_id(version) {
                let channel = (&packet.payload[..]).get_str().unwrap().to_string();
                if channel == "minecraft:brand" {
                    return found;
                }
                channel
            } else if let Some(name) = names.get(&packet.id) {
                (*name).to_owned()
            } else {
                continue;
            };
            if name != "set_entity_data" || found.last() != Some(&name) {
                found.push(name);
            }
        }
    })
}

const DELIMITER: &str = "bundle_delimiter";
const KEEP_ALIVE: &str = "keep_alive";

/// The order of `ServerEntity.sendPairingData` with the `NeoForge` patch. Vanilla has the head
/// rotation in the spawn packet; Pumpkin sends its own packet after the entity data.
const PAIRING: [&str; 10] = [
    "add_entity",
    ADVANCED_ADD_ENTITY_CHANNEL,
    "set_entity_data",
    "rotate_head",
    "update_attributes",
    "set_equipment",
    "set_passengers",
    "set_passengers",
    "set_entity_link",
    SYNC_ATTACHMENTS_CHANNEL,
];

fn bundle(packets: &[&str]) -> Vec<String> {
    [&[DELIMITER], packets, &[DELIMITER]]
        .concat()
        .into_iter()
        .map(str::to_owned)
        .collect()
}

#[test]
fn the_pairing_packets_are_one_bundle_in_the_order_of_neoforge() {
    let _serial = support::serial();
    let scene = Scene::new("BundleOrder");

    scene.tracked.add_pairing(&scene.viewer);

    assert_eq!(scene.packets(), bundle(&PAIRING));
}

/// A client in creative mode can send a component with a NaN, and such a stack never equals itself.
#[test]
fn a_stack_that_does_not_equal_itself_reaches_the_viewer() {
    let _serial = support::serial();
    let scene = Scene::new("BundleNan");
    let model = CustomModelDataImpl {
        floats: vec![f32::NAN],
        flags: Vec::new(),
        strings: Vec::new(),
        colors: Vec::new(),
    };
    let mut stack = ItemStack::new(1, &Item::IRON_SWORD);
    stack
        .patch
        .push((DataComponent::CustomModelData, Some(model.to_dyn())));
    assert!(!stack.are_equal(&stack.clone()));
    let equipment = &scene.golem.living.entity_equipment;
    equipment
        .lock()
        .unwrap()
        .equipment
        .insert(EquipmentSlot::MAIN_HAND, stack);

    scene.tracked.add_pairing(&scene.viewer);

    assert_eq!(scene.packets(), bundle(&PAIRING));
}

/// `BundlerInfo`: the delimiter packet exists since 1.19.4.
#[test]
fn a_client_below_1_19_4_gets_the_packets_without_a_bundle() {
    let _serial = support::serial();
    let scene = Scene::new("BundleOld");
    scene.java().version.store(JavaMinecraftVersion::V_1_19_3);

    scene.tracked.add_pairing(&scene.viewer);

    assert_eq!(scene.packets(), PAIRING);
}

#[test]
fn packets_of_another_thread_stay_outside_the_bundle() {
    let _serial = support::serial();
    let scene = Scene::new("BundleThread");
    let send = |id| {
        let viewer = scene.viewer.clone();
        move || {
            let java = viewer.client.java().unwrap();
            assert!(java.try_send_packet(&CKeepAlive::new(id)));
        }
    };
    scene.during_spawn_data(send(1));
    *ON_SYNC.lock().unwrap() = Some(Box::new(send(2)));

    scene.tracked.add_pairing(&scene.viewer);

    let mut expected = vec![KEEP_ALIVE.to_owned(); 2];
    expected.extend(bundle(&PAIRING));
    assert_eq!(scene.packets(), expected);
}

/// The removal packet reaches the client alone: no part of the bundle comes before or after it.
#[test]
fn a_viewer_that_leaves_during_the_pairing_gets_nothing_of_it() {
    let _serial = support::serial();
    for during_sync in [false, true] {
        let scene = Scene::new("BundleLeave");
        let (tracked, viewer) = (scene.tracked.clone(), scene.viewer.clone());
        let leave = move || tracked.remove_player(&viewer);
        if during_sync {
            *ON_SYNC.lock().unwrap() = Some(Box::new(leave));
        } else {
            scene.during_spawn_data(leave);
        }

        scene.tracked.add_pairing(&scene.viewer);

        assert_eq!(scene.packets(), ["remove_entities"], "{during_sync}");
    }
}

/// A guest call that keeps the work that the sends defer.
#[derive(Default)]
struct Recorder(Mutex<Vec<Action>>);

impl GuestCall for Recorder {
    fn defer(&self, _label: &str, run: Action) {
        self.0.lock().unwrap().push(run);
    }

    fn plugin(&self) -> &'static str {
        "recorder"
    }

    fn give_way(&self) {}

    fn handler(&self) -> Option<u64> {
        None
    }
}

/// A Wasm guest that spawns an entity defers the bundle to the end of its call. The tick can
/// remove the viewer before that.
#[test]
fn a_viewer_that_leaves_before_the_deferred_bundle_gets_no_bundle() {
    let _serial = support::serial();
    let scene = Scene::new("BundleGuest");
    edit(&scene.viewer, true, |_| {});
    let recorder = Arc::new(Recorder::default());
    let call: Arc<dyn GuestCall> = recorder.clone();

    guest_call::enter(&call, || scene.tracked.add_pairing(&scene.viewer));
    scene.tracked.remove_player(&scene.viewer);
    let work = std::mem::take(&mut *recorder.0.lock().unwrap());
    assert!(!work.is_empty(), "the pairing did not defer");
    for run in work {
        run();
    }

    assert_eq!(scene.packets(), ["remove_entities"]);
}

/// A `PacketSentEvent` handler that runs `apply` for the packets of one player.
struct Edit {
    player: uuid::Uuid,
    wasm: bool,
    apply: fn(&mut PacketSentEvent),
}

impl EventHandler<PacketSentEvent> for Edit {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PacketSentEvent,
    ) -> BoxFuture<'a, ()> {
        if event.player.gameprofile.id == self.player {
            (self.apply)(event);
        }
        Box::pin(async {})
    }

    fn is_wasm_plugin(&self) -> bool {
        self.wasm
    }
}

fn edit(viewer: &Player, wasm: bool, apply: fn(&mut PacketSentEvent)) {
    support::server()
        .plugin_manager
        .register::<PacketSentEvent, _>(
            Arc::new(Edit {
                player: viewer.gameprofile.id,
                wasm,
                apply,
            }),
            EventPriority::Normal,
            true,
        );
}

#[test]
fn a_plugin_changes_only_its_packet_of_the_bundle() {
    fn is_equipment(event: &PacketSentEvent) -> bool {
        event.packet_id == CSetEquipment::to_id(CURRENT_MC_VERSION)
    }
    let without = |name: &str| -> Vec<&str> {
        PAIRING
            .into_iter()
            .filter(|packet| *packet != name)
            .collect()
    };
    let _serial = support::serial();

    let scene = Scene::new("BundleCancel");
    edit(&scene.viewer, false, |event| {
        event.cancelled = is_equipment(event);
    });
    scene.tracked.add_pairing(&scene.viewer);
    assert_eq!(scene.packets(), bundle(&without("set_equipment")));

    let scene = Scene::new("BundleReplace");
    edit(&scene.viewer, false, |event| {
        if is_equipment(event) {
            event.cancelled = true;
            let packet = (event.packet_id, event.payload.clone());
            event.extra_packets.push(packet);
        }
    });
    scene.tracked.add_pairing(&scene.viewer);
    assert_eq!(scene.packets(), bundle(&PAIRING));
}

/// `BundlerInfo.startPacketBundling` and `PacketBundlePacker`: a delimiter inside a bundle ends it,
/// and a terminal packet inside a bundle is an error of the client.
#[test]
fn an_extra_that_a_bundle_cannot_hold_leaves_the_packets_without_a_bundle() {
    let _serial = support::serial();
    let scene = Scene::new("BundleTerminal");
    edit(&scene.viewer, false, |event| {
        if event.packet_id == CSetEquipment::to_id(CURRENT_MC_VERSION) {
            let id = CStartConfiguration::to_id(CURRENT_MC_VERSION);
            event.extra_packets.push((id, event.payload.slice(..0)));
        }
    });

    scene.tracked.add_pairing(&scene.viewer);

    let mut expected = PAIRING.to_vec();
    expected.insert(6, "start_configuration");
    assert_eq!(scene.packets(), expected);
}

/// The spawn packet alone fits into the outgoing buffer, the bundle does not: the client gets
/// nothing of it, and the connection closes as after any packet that does not fit.
#[test]
fn a_bundle_that_does_not_fit_is_dropped_as_a_whole() {
    let _serial = support::serial();
    let scene = Scene::new("BundleOverflow");
    scene.java().pending_bytes.fetch_add(
        MAX_PENDING_BYTES - 150,
        std::sync::atomic::Ordering::Relaxed,
    );

    scene.tracked.add_pairing(&scene.viewer);

    assert!(scene.java().is_closed());
    assert!(read_packets(scene.peer).is_empty());
}

/// A teleport during the pairing sends its place before the bundle, where the client does not know
/// the entity yet. The next update gives the place again.
#[test]
fn a_teleport_during_the_pairing_gives_an_absolute_place_after_it() {
    let _serial = support::serial();
    let scene = Scene::new("BundleTeleport");
    scene.golem.get_entity().vehicle.lock().unwrap().take();
    let golem = scene.golem.clone();
    scene.during_spawn_data(move || {
        let place = Vector3::new(9.0, 121.0, 9.0);
        golem
            .get_entity()
            .teleport_and_return(place, None, None, &support::world(), TeleportCause::Plugin)
            .unwrap();
    });

    scene.tracked.add_pairing(&scene.viewer);
    scene.tracked.send_changes(&support::world());

    let packets = scene.packets();
    let bundle_end = packets.iter().rposition(|name| name == DELIMITER).unwrap();
    assert!(
        packets[bundle_end..].contains(&"entity_position_sync".to_owned()),
        "{packets:?}"
    );
}

/// An event handler can start a pairing while it holds the riders, for example at a mount. The
/// bundle goes out without them, and the next [`TrackedEntity::send_changes`] sends them.
#[test]
fn a_pairing_does_not_wait_for_the_riders() {
    let _serial = support::serial();
    let scene = Scene::new("BundleRiders");
    let riders = scene.golem.get_entity().passengers.lock().unwrap();
    scene.tracked.add_pairing(&scene.viewer);
    drop(riders);
    scene.tracked.send_changes(&support::world());

    let mut without_riders = PAIRING.to_vec();
    without_riders.remove(6);
    let pairing = bundle(&without_riders);
    let packets = scene.packets();
    assert!(packets.starts_with(&pairing), "{packets:?}");
    let later = &packets[pairing.len()..];
    assert!(later.contains(&"set_passengers".to_string()), "{packets:?}");
}
