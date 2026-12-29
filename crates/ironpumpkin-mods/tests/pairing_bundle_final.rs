//! Final review tests of the pairing bundle: the retries behind a held lock, the late part of a
//! pairing, and the state that changes between two equipment diffs.
#![allow(
    dead_code,
    unused_imports,
    reason = "the helpers are a copy of the first review tests"
)]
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
        Arc, Barrier, Mutex, OnceLock, PoisonError,
        atomic::{AtomicU32, AtomicU64, Ordering},
    },
    time::{Duration, Instant},
};

use ironpumpkin_mods::{
    ModInit, NativeMod,
    attachments::{
        AttachmentAccess, AttachmentType, AttachmentTypeBuilder, SYNC_ATTACHMENTS_CHANNEL,
    },
    content::EntityTypeBuilder,
    data_components::{DataComponentType, DataComponentTypeBuilder},
    pumpkin_core::{
        entity::{
            Entity, EntityBase, attributes::send_attribute_updates_for_living,
            living::LivingEntity, player::Player,
        },
        net::java::neoforge::{ConnectionType, NegotiatedState},
        plugin::{
            BoxFuture, EventHandler, EventPriority,
            guest_call::{self, GuestCall},
            network_events::send_to_player,
            player::player_teleport::TeleportCause,
            server::packet::PacketSentEvent,
            startup::STARTUP_HOOK,
        },
        server::Server,
        world::entity_tracker::TrackedEntity,
    },
    pumpkin_data::{
        attributes::Attributes,
        data_component_impl::EquipmentSlot,
        dynamic::ContentIds,
        entity::{EntityStatus, EntityType},
        item::Item,
        item_stack::ItemStack,
        packet::CURRENT_MC_VERSION,
    },
    pumpkin_util::math::vector3::Vector3,
    register_mod,
    registration::EntityAttributeModificationEvent,
};
use pumpkin_protocol::{
    ConnectionState, ServerPacket,
    java::{
        client::play::{
            CBundleDelimiter, CCustomPayload, CEntityPositionSync, CEntityStatus, CKeepAlive,
            CRemoveEntities, CSetEquipment, CSetPassengers, CSpawnEntity, CStartConfiguration,
            CUpdateAttributes, CUpdateEntityPosRot, CUpdateEntityRot,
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
static MANA: OnceLock<AttachmentType<i32>> = OnceLock::new();
/// Gets the number of the sync, from 1. A pairing writes the attachments after it read the
/// equipment and before it queues the bundle.
type OnSync = Arc<dyn Fn(u32) + Send + Sync>;
static ON_SYNC: Mutex<Option<OnSync>> = Mutex::new(None);
static SYNCS: AtomicU32 = AtomicU32::new(0);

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
        let mana = cx
            .register_attachment_type(
                "pairingreview:mana",
                AttachmentTypeBuilder::new(|| 0).sync_with(|buf, mana: &i32| {
                    let count = SYNCS.fetch_add(1, Ordering::SeqCst) + 1;
                    let action = ON_SYNC
                        .lock()
                        .unwrap_or_else(PoisonError::into_inner)
                        .clone();
                    if let Some(action) = action {
                        std::thread::spawn(move || action(count)).join().unwrap();
                    }
                    buf.push(*mana as u8);
                }),
            )
            .unwrap();
        MANA.set(mana).unwrap();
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

    fn entity_attribute_modification(&self, event: &mut EntityAttributeModificationEvent) {
        event.add(TURRET, Attributes::MAX_HEALTH, 20.0).unwrap();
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

/// A `NeoForge` client that negotiated the channel of the spawn data.
fn spawn_data_client() -> NegotiatedState {
    use ironpumpkin_mods::pumpkin_core::plugin::{
        api::events::network::ConnectionProtocol, network_events::ADVANCED_ADD_ENTITY_CHANNEL,
    };
    use pumpkin_protocol::java::neoforge::{NetworkChannel, NetworkPayloadSetup};
    use pumpkin_util::identifier::Identifier;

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

/// The last stack count of the head slot that the client keeps, `None` before the spawn.
fn last_head_count(packets: &[Packet], id: i32) -> Option<u8> {
    let mut count = None;
    for packet in packets {
        if packet.is::<CSpawnEntity>() && packet.first_var_int() == id {
            count = Some(0);
        } else if packet.is::<CRemoveEntities>() {
            count = None;
        } else if let Some(equipment) = packet.read::<CSetEquipment>()
            && count.is_some()
            && equipment.entity_id.0 == id
        {
            for (slot, stack) in &equipment.equipment {
                if *slot == EquipmentSlot::HEAD.discriminant() {
                    count = Some(stack.0.item_count);
                }
            }
        }
    }
    count
}

fn set_head(golem: &Golem, count: u8) {
    golem
        .living
        .entity_equipment
        .lock()
        .unwrap()
        .equipment
        .insert(EquipmentSlot::HEAD, ItemStack::new(count, &Item::STICK));
}

/// A golem that the tracker of the world knows, so the equipment diff finds its viewers.
fn world_golem() -> (Arc<Golem>, Arc<TrackedEntity>) {
    let golem = golem(&EntityType::ZOMBIE);
    let world = support::world();
    let entity: Arc<dyn EntityBase> = golem.clone();
    world.entity_tracker.add_entity(&entity, &world);
    let tracked = world
        .entity_tracker
        .get_tracked_entity(golem.get_entity().entity_id)
        .unwrap();
    (golem, tracked)
}

/// Pairs a viewer while the riders are held, and changes the equipment at the sync `change_at`,
/// after the wait for the riders ended. Returns the head count that the client keeps and the
/// number of syncs.
fn change_behind_held_riders(name: &str, change_at: u32) -> (Option<u8>, u32) {
    let (viewer, peer) = viewer(name, spawn_data_client());
    let (golem, tracked) = world_golem();
    golem.get_entity().set_data(*MANA.get().unwrap(), 5);
    set_head(&golem, 1);
    golem.living.detect_equipment_updates(golem.as_ref());
    let changed = golem.clone();
    SYNCS.store(0, Ordering::SeqCst);
    *ON_SYNC.lock().unwrap() = Some(Arc::new(move |sync| {
        if sync == change_at - 1 {
            // Ends the wait of the pairing for the riders, so the next try is the last one.
            let start = Instant::now();
            while start.elapsed() < Duration::from_millis(12) {
                std::hint::spin_loop();
            }
        } else if sync == change_at {
            set_head(&changed, 2);
            changed.living.detect_equipment_updates(changed.as_ref());
        }
    }));

    let riders = golem.get_entity().passengers.lock().unwrap();
    tracked.add_pairing(&viewer);
    drop(riders);
    let syncs = SYNCS.load(Ordering::SeqCst);
    *ON_SYNC.lock().unwrap() = None;
    for _ in 0..3 {
        golem.living.detect_equipment_updates(golem.as_ref());
        tracked.send_changes(&support::world());
    }
    let id = golem.get_entity().entity_id;
    (last_head_count(&packets(&viewer, peer), id), syncs)
}

/// The control: the comparison finds the change of an early try.
#[test]
fn an_equipment_change_in_an_early_try_reaches_the_viewer() {
    let _serial = support::serial();
    let (count, syncs) = change_behind_held_riders("EarlyTry", 2);
    println!("syncs: {syncs}");
    assert!(syncs >= 2);
    assert_eq!(count, Some(2));
}

/// The tries that wait for the riders must not use up the comparisons of the equipment.
#[test]
fn an_equipment_change_after_many_busy_tries_reaches_the_viewer() {
    let _serial = support::serial();
    // A loaded machine can end the wait for the riders before the change.
    let (count, syncs) = (0..50)
        .map(|round| change_behind_held_riders(&format!("LateTry{round}"), 18))
        .find(|(_, syncs)| *syncs >= 18)
        .unwrap();
    println!("syncs: {syncs}");
    assert_eq!(count, Some(2), "the client keeps the old stack");
}

/// How often a mod writes its attachments for one pairing behind a held lock.
#[test]
fn the_tries_of_one_pairing_behind_a_held_lock() {
    let _serial = support::serial();
    let (viewer, peer) = viewer("TryCount", spawn_data_client());
    let (golem, tracked) = world_golem();
    golem.get_entity().set_data(*MANA.get().unwrap(), 5);
    SYNCS.store(0, Ordering::SeqCst);
    let start = Instant::now();
    let riders = golem.get_entity().passengers.lock().unwrap();
    tracked.add_pairing(&viewer);
    drop(riders);
    println!(
        "serializer calls of one pairing: {} in {:?}",
        SYNCS.load(Ordering::SeqCst),
        start.elapsed()
    );
    drop(packets(&viewer, peer));
}

/// The late part goes out once, and only to a viewer that still tracks the entity.
#[test]
fn the_late_part_goes_once_to_a_current_viewer() {
    let _serial = support::serial();
    let world = support::world();
    let (viewer, peer) = viewer("LatePart", spawn_data_client());
    let (golem, tracked) = world_golem();
    let id = golem.get_entity().entity_id;
    let rider = self::golem(&EntityType::COW);
    golem.get_entity().passengers.lock().unwrap().push(rider);

    // Leaves before the late part, and returns when the lock is free.
    let riders = golem.get_entity().passengers.lock().unwrap();
    tracked.add_pairing(&viewer);
    tracked.remove_player(&viewer);
    drop(riders);
    tracked.send_changes(&world);
    tracked.add_pairing(&viewer);
    tracked.send_changes(&world);
    tracked.remove_player(&viewer);

    // The lock stays held for some ticks.
    let riders = golem.get_entity().passengers.lock().unwrap();
    tracked.add_pairing(&viewer);
    for _ in 0..3 {
        tracked.send_changes(&world);
    }
    drop(riders);
    for _ in 0..3 {
        tracked.send_changes(&world);
    }

    // The entity goes away before the late part.
    tracked.remove_player(&viewer);
    let riders = golem.get_entity().passengers.lock().unwrap();
    tracked.add_pairing(&viewer);
    drop(riders);
    tracked.broadcast_removed(&world);
    tracked.send_changes(&world);

    let packets = packets(&viewer, peer);
    let riders: Vec<_> = packets
        .split(Packet::is::<CRemoveEntities>)
        .map(|part| {
            assert_eq!(
                part.iter().filter(|p| p.is::<CBundleDelimiter>()).count() % 2,
                0
            );
            part.iter()
                .filter(|p| p.is::<CSetPassengers>() && p.first_var_int() == id)
                .count()
        })
        .collect();
    assert_eq!(riders, [0, 1, 1, 0, 0]);
}

/// The slot changes after the pairing read the held stack.
#[test]
fn a_slot_change_during_the_pairing_reaches_the_viewer() {
    let _serial = support::serial();
    let (viewer, peer) = viewer("SlotViewer", spawn_data_client());
    let target = support::player("SlotTarget");
    target
        .inventory
        .set_held_item(ItemStack::new(1, &Item::STICK));
    target.get_entity().set_data(*MANA.get().unwrap(), 5);
    let changed = target.clone();
    SYNCS.store(0, Ordering::SeqCst);
    *ON_SYNC.lock().unwrap() = Some(Arc::new(move |sync| {
        if sync == 1 {
            changed.inventory.set_selected_slot(3);
        }
    }));
    track(target).add_pairing(&viewer);
    *ON_SYNC.lock().unwrap() = None;

    let mut held = 0;
    for packet in packets(&viewer, peer) {
        if let Some(equipment) = packet.read::<CSetEquipment>() {
            for (slot, stack) in &equipment.equipment {
                if *slot == EquipmentSlot::MAIN_HAND.discriminant() {
                    held = stack.0.item_count;
                }
            }
        }
    }
    assert_eq!(held, 0, "slot 3 is empty");
}

/// The equipment changes and changes back between two diffs, and a viewer comes in between. The
/// diff finds no change, so nothing corrects the viewer.
#[test]
fn a_change_that_is_undone_before_the_next_diff_reaches_the_viewer() {
    let _serial = support::serial();
    let (viewer, peer) = viewer("UndoViewer", NegotiatedState::default());
    let (golem, tracked) = world_golem();
    set_head(&golem, 1);
    golem.living.detect_equipment_updates(golem.as_ref());
    set_head(&golem, 2);
    tracked.add_pairing(&viewer);
    set_head(&golem, 1);
    for _ in 0..3 {
        golem.living.detect_equipment_updates(golem.as_ref());
        tracked.send_changes(&support::world());
    }
    let id = golem.get_entity().entity_id;
    assert_eq!(last_head_count(&packets(&viewer, peer), id), Some(1));
}

/// The hands swap between two diffs, and a viewer comes in between. The diff sends the swap as a
/// status, so the client swaps the hands that the pairing gave it. The hands follow once.
#[test]
fn a_hand_swap_between_the_pairing_and_the_diff_reaches_the_viewer() {
    let _serial = support::serial();
    let (viewer, peer) = viewer("SwapViewer", NegotiatedState::default());
    let (golem, tracked) = world_golem();
    let set_hands = |main, off| {
        let mut equipment = golem.living.entity_equipment.lock().unwrap();
        for (slot, count) in [
            (EquipmentSlot::MAIN_HAND, main),
            (EquipmentSlot::OFF_HAND, off),
        ] {
            let stack = ItemStack::new(count, &Item::STICK);
            equipment.equipment.insert(slot, stack);
        }
    };
    set_hands(1, 2);
    golem.living.detect_equipment_updates(golem.as_ref());
    set_hands(2, 1);
    tracked.add_pairing(&viewer);
    for _ in 0..4 {
        golem.living.detect_equipment_updates(golem.as_ref());
        tracked.send_changes(&support::world());
    }

    let (mut hands, mut swaps, mut sent) = ([0; 2], 0, 0);
    for packet in packets(&viewer, peer) {
        if let Some(equipment) = packet.read::<CSetEquipment>() {
            sent += 1;
            for (slot, stack) in &equipment.equipment {
                if *slot == EquipmentSlot::MAIN_HAND.discriminant() {
                    hands[0] = stack.0.item_count;
                } else if *slot == EquipmentSlot::OFF_HAND.discriminant() {
                    hands[1] = stack.0.item_count;
                }
            }
        } else if packet.is::<CEntityStatus>()
            && packet.payload.last() == Some(&(EntityStatus::SwapHands as u8))
        {
            swaps += 1;
            hands.swap(0, 1);
        }
    }
    assert_eq!((hands, swaps, sent), ([2, 1], 1, 2));
}

/// A guest call defers the bundle, and the tick sends a change before it.
#[test]
fn a_change_before_a_deferred_bundle_reaches_the_viewer() {
    struct Recorder(Mutex<Vec<Box<dyn FnOnce() + Send>>>);
    impl GuestCall for Recorder {
        fn defer(&self, _label: &str, run: Box<dyn FnOnce() + Send>) {
            self.0.lock().unwrap().push(run);
        }
        fn plugin(&self) -> &'static str {
            "review"
        }
        fn give_way(&self) {}
        fn handler(&self) -> Option<u64> {
            None
        }
    }
    struct Wasm;
    impl EventHandler<PacketSentEvent> for Wasm {
        fn handle_blocking<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            _event: &'a mut PacketSentEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async {})
        }
        fn is_wasm_plugin(&self) -> bool {
            true
        }
    }
    let _serial = support::serial();
    let (viewer, peer) = viewer("GuestViewer", NegotiatedState::default());
    support::server()
        .plugin_manager
        .register::<PacketSentEvent, _>(Arc::new(Wasm), EventPriority::Normal, true);
    let (golem, tracked) = world_golem();
    set_head(&golem, 1);
    golem.living.detect_equipment_updates(golem.as_ref());
    let recorder = Arc::new(Recorder(Mutex::default()));
    let call: Arc<dyn GuestCall> = recorder.clone();
    guest_call::enter(&call, || tracked.add_pairing(&viewer));
    set_head(&golem, 2);
    golem.living.detect_equipment_updates(golem.as_ref());
    let work = std::mem::take(&mut *recorder.0.lock().unwrap());
    assert!(!work.is_empty());
    for run in work {
        run();
    }
    for _ in 0..3 {
        golem.living.detect_equipment_updates(golem.as_ref());
        tracked.send_changes(&support::world());
    }
    let id = golem.get_entity().entity_id;
    assert_eq!(last_head_count(&packets(&viewer, peer), id), Some(2));
}

/// `ServerEntity.sendPairingData` sends the attributes of each living entity. A client with the mod
/// knows the type as a living one, also when its display type is not.
#[test]
fn a_client_with_the_mod_gets_the_attributes_of_a_mod_type() {
    let _serial = support::serial();
    let (viewer, peer) = viewer("ModViewer", real_ids());
    let turret = golem(EntityType::from_name(TURRET).unwrap());
    turret
        .living
        .set_attribute_base(&Attributes::MAX_HEALTH, 40.0);
    track(turret).add_pairing(&viewer);
    assert!(
        packets(&viewer, peer)
            .iter()
            .any(Packet::is::<CUpdateAttributes>)
    );
}

/// An entity with the type of a player that is no player, as a plugin makes it, holds its stack in
/// the equipment map.
#[test]
fn a_living_entity_that_is_no_player_shows_its_main_hand() {
    let _serial = support::serial();
    let (viewer, peer) = viewer("NpcViewer", NegotiatedState::default());
    let npc = golem(&EntityType::PLAYER);
    npc.living
        .entity_equipment
        .lock()
        .unwrap()
        .equipment
        .insert(EquipmentSlot::MAIN_HAND, ItemStack::new(3, &Item::STICK));
    track(npc).add_pairing(&viewer);
    let equipment = packets(&viewer, peer)
        .iter()
        .find_map(Packet::read::<CSetEquipment>)
        .unwrap();
    assert_eq!(equipment.equipment.len(), 1);
    assert_eq!(
        equipment.equipment[0].0,
        EquipmentSlot::MAIN_HAND.discriminant()
    );
    assert_eq!(equipment.equipment[0].1.0.item_count, 3);
}
