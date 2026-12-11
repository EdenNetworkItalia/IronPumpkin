//! The equipment diff of the living tick (vanilla `LivingEntity.detectEquipmentUpdates`) and
//! `LivingEquipmentChangeEvent`: the event fires once for each changed slot, and the clients get
//! the packets of the diff, also for a slot that nothing sent directly.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    sync::{Arc, Mutex},
    time::Duration,
};

use pumpkin_core::{
    entity::{EntityBase, living::LivingEntity, player::Player, r#type::from_type},
    net::java::neoforge::NegotiatedState,
    plugin::{BoxFuture, EventHandler, EventPriority, Payload, living::LivingEquipmentChangeEvent},
    server::Server,
};
use pumpkin_data::attributes::Attributes;
use pumpkin_data::{
    data_component_impl::EquipmentSlot, entity::EntityType, item::Item, item_stack::ItemStack,
    packet::CURRENT_MC_VERSION,
};
use pumpkin_protocol::{
    ServerPacket,
    java::{
        client::play::{CEntityStatus, CSetEquipment},
        packet_decoder::TCPNetworkDecoder,
    },
    packet::MultiVersionJavaPacket,
};
use pumpkin_util::math::vector3::Vector3;

/// The entity status of a swap of the hands (`EntityEvent.SWAP_HANDS`).
const SWAP_HANDS: i8 = 55;

struct Blocking<E, F>(F, PhantomData<fn() -> E>);

impl<E, F> EventHandler<E> for Blocking<E, F>
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync,
{
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut E,
    ) -> BoxFuture<'a, ()> {
        (self.0)(event);
        Box::pin(async {})
    }
}

/// Logs `slot from to` of each `LivingEquipmentChangeEvent` of the entity `entity_id`.
fn log_changes(entity_id: i32) -> Arc<Mutex<Vec<String>>> {
    let log = Arc::new(Mutex::new(Vec::new()));
    let sink = log.clone();
    support::server()
        .plugin_manager
        .register_with::<LivingEquipmentChangeEvent, _>(
            Arc::new(Blocking(
                move |event: &mut LivingEquipmentChangeEvent| {
                    if event.entity.get_entity().entity_id == entity_id {
                        let count = |stack: &ItemStack| {
                            if stack.is_empty() {
                                "empty".to_owned()
                            } else {
                                format!("{}x{}", stack.item_count, stack.item.registry_key)
                            }
                        };
                        sink.lock().unwrap().push(format!(
                            "{} {} {}",
                            event.slot.to_name(),
                            count(&event.from),
                            count(&event.to)
                        ));
                    }
                },
                PhantomData,
            )),
            EventPriority::Normal,
            true,
            false,
        );
    log
}

fn drain(log: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    std::mem::take(&mut *log.lock().unwrap())
}

fn zombie(x: f64) -> Arc<dyn EntityBase> {
    let world = support::world();
    let entity = from_type(
        &EntityType::ZOMBIE,
        Vector3::new(x, 120.0, 0.5),
        &world,
        uuid::Uuid::new_v4(),
    );
    world.spawn_entity(entity.clone());
    entity
}

fn living(entity: &Arc<dyn EntityBase>) -> &LivingEntity {
    entity.get_living_entity().unwrap()
}

fn tick(entity: &Arc<dyn EntityBase>) {
    living(entity).tick(entity.as_ref(), support::server());
}

fn equip(entity: &Arc<dyn EntityBase>, slot: &EquipmentSlot, item: &'static Item, count: u8) {
    living(entity)
        .entity_equipment
        .lock()
        .unwrap()
        .put(slot, ItemStack::new(count, item));
}

/// The diff walks `EquipmentSlot.VALUES` and fires for each changed slot with the stack of the
/// last diff and the stack now: the hands, the four armor slots, the body and the saddle.
#[test]
fn the_event_fires_once_for_each_changed_slot_in_slot_order() {
    let _serial = support::serial();
    let entity = zombie(8.5);
    let log = log_changes(entity.get_entity().entity_id);
    equip(&entity, &EquipmentSlot::SADDLE, &Item::SADDLE, 1);
    equip(&entity, &EquipmentSlot::BODY, &Item::LEATHER_HORSE_ARMOR, 1);
    equip(&entity, &EquipmentSlot::HEAD, &Item::IRON_HELMET, 1);
    equip(&entity, &EquipmentSlot::CHEST, &Item::IRON_CHESTPLATE, 1);
    equip(&entity, &EquipmentSlot::LEGS, &Item::IRON_LEGGINGS, 1);
    equip(&entity, &EquipmentSlot::FEET, &Item::IRON_BOOTS, 1);
    equip(&entity, &EquipmentSlot::OFF_HAND, &Item::SHIELD, 1);
    equip(&entity, &EquipmentSlot::MAIN_HAND, &Item::IRON_SWORD, 1);

    tick(&entity);
    assert_eq!(
        drain(&log),
        [
            "mainhand empty 1xiron_sword",
            "offhand empty 1xshield",
            "feet empty 1xiron_boots",
            "legs empty 1xiron_leggings",
            "chest empty 1xiron_chestplate",
            "head empty 1xiron_helmet",
            "body empty 1xleather_horse_armor",
            "saddle empty 1xsaddle",
        ]
    );

    // Nothing changed: the next diff is quiet. A change of the count alone is a change, as
    // `ItemStack.matches` compares the count.
    tick(&entity);
    assert!(drain(&log).is_empty());
    equip(&entity, &EquipmentSlot::MAIN_HAND, &Item::IRON_SWORD, 2);
    tick(&entity);
    assert_eq!(drain(&log), ["mainhand 1xiron_sword 2xiron_sword"]);
    living(&entity).entity_equipment.lock().unwrap().clear();
    tick(&entity);
    assert_eq!(drain(&log).len(), 8);
}

/// A player reads the main hand from the selected hotbar slot and the other slots from its
/// equipment, and a change that no packet-sending call made still fires the event.
#[test]
fn a_player_fires_the_event_for_the_held_item_the_off_hand_and_armor() {
    let _serial = support::serial();
    let player = support::player("EquipDiff");
    let log = log_changes(player.entity_id());
    let tick_player = |player: &Arc<Player>| {
        player
            .living_entity
            .tick(player.as_ref(), support::server());
    };
    tick_player(&player);
    drain(&log);

    player
        .inventory
        .set_held_item(ItemStack::new(1, &Item::DIAMOND_PICKAXE));
    player
        .living_entity
        .entity_equipment
        .lock()
        .unwrap()
        .put(&EquipmentSlot::CHEST, ItemStack::new(1, &Item::ELYTRA));
    player
        .living_entity
        .entity_equipment
        .lock()
        .unwrap()
        .put(&EquipmentSlot::OFF_HAND, ItemStack::new(3, &Item::TORCH));
    tick_player(&player);
    assert_eq!(
        drain(&log),
        [
            "mainhand empty 1xdiamond_pickaxe",
            "offhand empty 3xtorch",
            "chest empty 1xelytra",
        ]
    );

    player.inventory.set_held_item(ItemStack::EMPTY.clone());
    tick_player(&player);
    assert_eq!(drain(&log), ["mainhand 1xdiamond_pickaxe empty"]);
}

/// What the viewer of `entity_id` receives within a quiet second: the slots of each equipment
/// packet and whether a swap-hands status came.
fn read_equipment_packets(peer: tokio::net::TcpStream, entity_id: i32) -> (Vec<Vec<i8>>, usize) {
    support::RUNTIME.block_on(async {
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let mut equipment = Vec::new();
        let mut swaps = 0;
        while let Ok(Ok(packet)) =
            tokio::time::timeout(Duration::from_secs(2), decoder.get_raw_packet()).await
        {
            if packet.id == CSetEquipment::to_id(CURRENT_MC_VERSION) {
                let parsed =
                    CSetEquipment::read(&mut &packet.payload[..], &CURRENT_MC_VERSION).unwrap();
                if parsed.entity_id.0 == entity_id {
                    equipment.push(parsed.equipment.iter().map(|(slot, _)| *slot).collect());
                }
            } else if packet.id == CEntityStatus::to_id(CURRENT_MC_VERSION) {
                let body = &packet.payload;
                let id = i32::from_be_bytes(body[..4].try_into().unwrap());
                if id == entity_id && body[4] as i8 == SWAP_HANDS {
                    swaps += 1;
                }
            }
        }
        (equipment, swaps)
    })
}

/// A slot that something wrote without sending a packet (a direct write of the equipment map)
/// goes out with the diff, in one packet with every changed slot.
#[test]
fn the_diff_sends_a_slot_that_a_direct_write_missed() {
    let _serial = support::serial();
    let (viewer, peer) = support::player_with_peer("EquipViewer", NegotiatedState::default());
    let entity = zombie(24.5);
    let world = support::world();
    world
        .entity_tracker
        .get_tracked_entity(entity.get_entity().entity_id)
        .unwrap()
        .mark_seen_by(&viewer);
    tick(&entity);
    equip(&entity, &EquipmentSlot::HEAD, &Item::IRON_HELMET, 1);
    equip(&entity, &EquipmentSlot::MAIN_HAND, &Item::IRON_SWORD, 1);
    tick(&entity);
    // No change: no second packet.
    tick(&entity);

    let (equipment, swaps) = read_equipment_packets(peer, entity.get_entity().entity_id);
    assert_eq!(
        equipment,
        [vec![
            EquipmentSlot::MAIN_HAND.discriminant(),
            EquipmentSlot::HEAD.discriminant()
        ]]
    );
    assert_eq!(swaps, 0);
}

/// Vanilla `handleHandSwap`: when the hands trade their stacks the clients get the swap status
/// and no equipment packet for the hands; another changed slot still goes out.
#[test]
fn a_swap_of_the_hands_sends_the_status_and_not_the_stacks() {
    let _serial = support::serial();
    let (viewer, peer) = support::player_with_peer("SwapViewer", NegotiatedState::default());
    let entity = zombie(40.5);
    let world = support::world();
    world
        .entity_tracker
        .get_tracked_entity(entity.get_entity().entity_id)
        .unwrap()
        .mark_seen_by(&viewer);
    equip(&entity, &EquipmentSlot::MAIN_HAND, &Item::IRON_SWORD, 1);
    equip(&entity, &EquipmentSlot::OFF_HAND, &Item::SHIELD, 1);
    tick(&entity);

    equip(&entity, &EquipmentSlot::MAIN_HAND, &Item::SHIELD, 1);
    equip(&entity, &EquipmentSlot::OFF_HAND, &Item::IRON_SWORD, 1);
    equip(&entity, &EquipmentSlot::HEAD, &Item::IRON_HELMET, 1);
    tick(&entity);

    // The first packet is the diff that equipped the hands. The swap sends the head only.
    let (equipment, swaps) = read_equipment_packets(peer, entity.get_entity().entity_id);
    assert_eq!(
        equipment,
        [
            vec![
                EquipmentSlot::MAIN_HAND.discriminant(),
                EquipmentSlot::OFF_HAND.discriminant()
            ],
            vec![EquipmentSlot::HEAD.discriminant()]
        ]
    );
    assert_eq!(swaps, 1);
}

/// Vanilla `PlayerEquipment` keeps the main hand of a player in the selected hotbar slot. The
/// Wasm hosts write, read and clear the equipment through `set_item_slot`, `get_item_by_slot` and
/// `clear_equipment`, so a plugin that equips the main hand of a player gives it the stack, and
/// the diff fires the event.
#[test]
fn a_main_hand_write_through_the_slot_helpers_reaches_the_player_and_the_diff() {
    let _serial = support::serial();
    let player = support::player("MainHandWriter");
    let log = log_changes(player.entity_id());
    let living = &player.living_entity;
    let tick = || living.tick(player.as_ref(), support::server());
    tick();
    drain(&log);

    living.set_item_slot(
        player.as_ref(),
        &EquipmentSlot::MAIN_HAND,
        ItemStack::new(1, &Item::IRON_SWORD),
    );
    assert_eq!(player.inventory.held_item().item, &Item::IRON_SWORD);
    let read = living.get_item_by_slot(player.as_ref(), &EquipmentSlot::MAIN_HAND);
    assert_eq!(read.item, &Item::IRON_SWORD);
    tick();
    assert_eq!(drain(&log), ["mainhand empty 1xiron_sword"]);

    living.clear_equipment(player.as_ref());
    assert!(player.inventory.held_item().is_empty());
    tick();
    assert_eq!(drain(&log), ["mainhand 1xiron_sword empty"]);
}

/// Vanilla `ServerEntity.sendPairingData` always sends the equipment of a living entity. The
/// pairing takes the equipment lock instead of `try_lock`, so it does not skip the packet when
/// the lock is not free. A lock that a panic poisoned is the deterministic case: `try_lock`
/// reports it as unavailable for ever.
#[test]
fn a_viewer_that_pairs_while_the_equipment_is_unavailable_gets_the_equipment() {
    let _serial = support::serial();
    let entity = zombie(3000.5);
    equip(&entity, &EquipmentSlot::HEAD, &Item::IRON_HELMET, 1);
    // The diff takes the helmet before the viewer joins, so no tick sends it to the viewer.
    tick(&entity);
    let (viewer, peer) = support::player_with_peer("PairViewer", NegotiatedState::default());
    let id = entity.get_entity().entity_id;
    let tracked = support::world()
        .entity_tracker
        .get_tracked_entity(id)
        .unwrap();
    let poisoned = std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let _guard = living(&entity).entity_equipment.lock().unwrap();
                std::panic::resume_unwind(Box::new("poison the equipment lock"));
            })
            .join()
    });
    assert!(poisoned.is_err());

    tracked.add_pairing(&viewer);

    let (equipment, _) = read_equipment_packets(peer, id);
    assert_eq!(equipment, [vec![EquipmentSlot::HEAD.discriminant()]]);
}

/// Vanilla `ItemStack.matches` reads the count through `getCount`, which is 0 for every empty
/// stack: an air stack of count 1 in a slot is no change.
#[test]
fn an_air_stack_of_count_one_is_no_equipment_change() {
    let _serial = support::serial();
    let entity = zombie(72.5);
    let log = log_changes(entity.get_entity().entity_id);
    tick(&entity);
    drain(&log);

    equip(&entity, &EquipmentSlot::HEAD, &Item::AIR, 1);
    tick(&entity);

    assert!(drain(&log).is_empty());
}

/// Vanilla `Allay.equipmentHasChanged` compares the held item with `allayConsidersItemEqual`
/// (same item, same potion contents), so a change of the count alone fires nothing.
#[test]
fn an_allay_ignores_a_change_of_the_count_of_its_held_item() {
    let _serial = support::serial();
    let allay = from_type(
        &EntityType::ALLAY,
        Vector3::new(88.5, 120.0, 0.5),
        &support::world(),
        uuid::Uuid::new_v4(),
    );
    support::world().spawn_entity(allay.clone());
    let log = log_changes(allay.get_entity().entity_id);
    equip(&allay, &EquipmentSlot::MAIN_HAND, &Item::DIAMOND, 1);
    tick(&allay);
    assert_eq!(drain(&log), ["mainhand empty 1xdiamond"]);

    equip(&allay, &EquipmentSlot::MAIN_HAND, &Item::DIAMOND, 2);
    tick(&allay);
    assert!(drain(&log).is_empty());

    equip(&allay, &EquipmentSlot::MAIN_HAND, &Item::IRON_SWORD, 1);
    tick(&allay);
    assert_eq!(drain(&log), ["mainhand 1xdiamond 1xiron_sword"]);
}

/// Vanilla `isSameItem` reads every empty stack as air, so an allay whose held item goes from
/// nothing to a stack of count 0 sees no change.
#[test]
fn an_allay_sees_an_empty_stack_of_any_item_as_the_same_as_nothing() {
    let _serial = support::serial();
    let allay = from_type(
        &EntityType::ALLAY,
        Vector3::new(92.5, 120.0, 0.5),
        &support::world(),
        uuid::Uuid::new_v4(),
    );
    support::world().spawn_entity(allay.clone());
    let log = log_changes(allay.get_entity().entity_id);
    tick(&allay);
    assert!(drain(&log).is_empty());

    equip(&allay, &EquipmentSlot::MAIN_HAND, &Item::STONE, 0);
    tick(&allay);

    assert!(drain(&log).is_empty());
}

/// Vanilla `collectEquipmentChanges` skips the attribute modifiers of a broken item.
#[test]
fn a_broken_item_adds_no_attribute_modifiers() {
    let _serial = support::serial();
    let entity = zombie(104.5);
    tick(&entity);
    let armor = || living(&entity).get_attribute_value(&Attributes::ARMOR);
    let damage = || living(&entity).get_attribute_value(&Attributes::ATTACK_DAMAGE);
    let (base_armor, base_damage) = (armor(), damage());
    let broken = |item: &'static Item| {
        let mut stack = ItemStack::new(1, item);
        stack.set_damage(stack.get_max_damage().unwrap());
        stack
    };
    let wear = |slot: &EquipmentSlot, stack: ItemStack| {
        living(&entity)
            .entity_equipment
            .lock()
            .unwrap()
            .put(slot, stack);
        tick(&entity);
    };

    wear(&EquipmentSlot::CHEST, broken(&Item::IRON_CHESTPLATE));
    wear(&EquipmentSlot::MAIN_HAND, broken(&Item::IRON_SWORD));
    assert_eq!((armor(), damage()), (base_armor, base_damage));

    wear(
        &EquipmentSlot::CHEST,
        ItemStack::new(1, &Item::IRON_CHESTPLATE),
    );
    wear(
        &EquipmentSlot::MAIN_HAND,
        ItemStack::new(1, &Item::IRON_SWORD),
    );
    assert!(armor() > base_armor);
    assert!(damage() > base_damage);
}
