//! The slot tracker compares the hash of a client only in the form that the connection of the
//! player gets, like vanilla `RemoteSlot.matches` against the `HashedStack` of its own client
//! (26.3). A `Real` client hashes the custom item id and the mod components, a `Display` client
//! the display id and no mod components. The content registry is process-wide and freezes once,
//! so this file is its own test binary.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

use std::{
    any::Any,
    io::Cursor,
    sync::{
        Arc, Mutex, Once,
        atomic::{AtomicUsize, Ordering},
    },
};

use pumpkin_data::{
    dynamic::{self, ContentIds, ItemDefinition},
    dynamic_registries::{self, DataComponentTypeDefinition},
    item::Item,
    item_stack::ItemStack,
    screen::WindowType,
};
use pumpkin_inventory::{
    entity_equipment::EntityEquipment,
    inventory::{Inventory, SimpleInventory},
    player::player_inventory::PlayerInventory,
    screen_handler::{InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour},
    slot::NormalSlot,
    sync_handler::SyncHandler,
};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::{
    codec::{item_stack_seralizer::OptionalItemStackHash, var_int::VarInt},
    java::client::play::{
        CSetContainerContent, CSetContainerProperty, CSetContainerSlot, CSetCursorItem,
        CSetPlayerInventory, CSetSelectedSlot,
    },
};

/// Registers the test content once and returns the id of the `test:charge` component type.
fn charge() -> u16 {
    static FREEZE: Once = Once::new();
    FREEZE.call_once(|| {
        dynamic::register_item(ItemDefinition {
            name: "test:ruby".to_string(),
            display: &Item::DIAMOND,
            block: None,
            tags: Vec::new(),
        })
        .unwrap();
        dynamic_registries::register_data_component_type(DataComponentTypeDefinition {
            name: "test:charge".to_owned(),
            persistent: true,
            validate: |_| true,
            raw: None,
        })
        .unwrap();
        dynamic::freeze().unwrap();
    });
    dynamic_registries::data_component_type_by_name("test:charge")
        .unwrap()
        .id
}

fn ruby() -> &'static Item {
    charge();
    Item::from_registry_key("test:ruby").unwrap()
}

/// A diamond stack with the `test:charge` mod component set to the int 7.
fn charged_stack() -> ItemStack {
    let mut stack = ItemStack::new(3, &Item::DIAMOND);
    stack.custom_components.push((charge(), NbtTag::Int(7)));
    stack
}

/// The hash of the int 7 as a mod component value. `custom_item_network` of `pumpkin-protocol`
/// checks the bytes of this hash.
fn int_seven_hash() -> i32 {
    pumpkin_data::data_component_impl::hash_ops::mod_component(&NbtTag::Int(7)) as i32
}

fn var_int(value: i32) -> Vec<u8> {
    let mut out = Vec::new();
    VarInt(value).encode(&mut out).unwrap();
    out
}

/// The `HashedStack` of an item id, a count of 3 and the added component hashes.
fn client_hash(item_id: u16, added: &[(u16, i32)]) -> OptionalItemStackHash {
    let mut bytes = [
        vec![1],
        var_int(i32::from(item_id)),
        var_int(3),
        var_int(added.len() as i32),
    ]
    .concat();
    for (id, hash) in added {
        bytes.extend(var_int(i32::from(*id)));
        bytes.extend(hash.to_be_bytes());
    }
    bytes.extend(var_int(0));
    OptionalItemStackHash::read(&mut Cursor::new(bytes)).unwrap()
}

struct TestPlayer {
    inventory: Arc<PlayerInventory>,
    ids: ContentIds,
    slot_packets: AtomicUsize,
    cursor_packets: AtomicUsize,
}

impl TestPlayer {
    fn new(ids: ContentIds) -> Arc<Self> {
        Arc::new(Self {
            inventory: Arc::new(PlayerInventory::new(
                Arc::new(Mutex::new(EntityEquipment::new())),
                Arc::new(rustc_hash::FxHashMap::default()),
            )),
            ids,
            slot_packets: AtomicUsize::new(0),
            cursor_packets: AtomicUsize::new(0),
        })
    }
}

impl InventoryPlayer for TestPlayer {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn content_ids(&self) -> ContentIds {
        self.ids
    }

    fn drop_item(&self, _item: ItemStack, _retain_ownership: bool) {}

    fn get_inventory(&self) -> Arc<PlayerInventory> {
        self.inventory.clone()
    }

    fn has_infinite_materials(&self) -> bool {
        false
    }

    fn is_creative(&self) -> bool {
        false
    }

    fn experience_level(&self) -> i32 {
        0
    }

    fn add_experience_levels(&self, _levels: i32) {}

    fn enchantment_seed(&self) -> i32 {
        0
    }

    fn set_enchantment_seed(&self, _seed: i32) {}

    fn enqueue_inventory_packet(
        &self,
        _packet: &CSetContainerContent,
        _window_type: Option<WindowType>,
    ) {
    }

    fn enqueue_slot_packet(
        &self,
        _packet: &CSetContainerSlot,
        _window_type: Option<WindowType>,
        _total_slots: usize,
    ) {
        self.slot_packets.fetch_add(1, Ordering::Relaxed);
    }

    fn enqueue_cursor_packet(&self, _packet: &CSetCursorItem) {
        self.cursor_packets.fetch_add(1, Ordering::Relaxed);
    }

    fn enqueue_property_packet(
        &self,
        _packet: &CSetContainerProperty,
        _window_type: Option<WindowType>,
    ) {
    }

    fn enqueue_slot_set_packet(&self, _packet: &CSetPlayerInventory) {}

    fn enqueue_set_held_item_packet(&self, _packet: &CSetSelectedSlot) {}

    fn enqueue_equipment_change(
        &self,
        _slot: &pumpkin_data::data_component_impl::EquipmentSlot,
        _stack: &ItemStack,
    ) {
    }

    fn award_experience(&self, _amount: i32) {}

    fn increment_stat(
        &self,
        _category: pumpkin_data::statistic::StatisticCategory,
        _stat_id: i32,
        _amount: i32,
    ) {
    }

    fn play_block_sound(&self, _sound: pumpkin_data::sound::Sound, _pitch: f32) {}
}

struct TestHandler {
    behaviour: ScreenHandlerBehaviour,
}

impl ScreenHandler for TestHandler {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn get_behaviour(&self) -> &ScreenHandlerBehaviour {
        &self.behaviour
    }

    fn get_behaviour_mut(&mut self) -> &mut ScreenHandlerBehaviour {
        &mut self.behaviour
    }

    fn quick_move(&mut self, _player: &dyn InventoryPlayer, _slot_index: i32) -> ItemStack {
        ItemStack::EMPTY.clone()
    }
}

/// A one slot handler holding `stack`, synced to a player with the given connection mode.
fn synced_handler(ids: ContentIds, stack: ItemStack) -> (TestHandler, Arc<TestPlayer>) {
    let inventory = Arc::new(SimpleInventory::new(1));
    inventory.set_stack(0, stack);
    let mut handler = TestHandler {
        behaviour: ScreenHandlerBehaviour::new(1, Some(WindowType::Generic9x1)),
    };
    handler.add_slot(Arc::new(NormalSlot::new(inventory, 0)));
    let player = TestPlayer::new(ids);
    let sync = Arc::new(SyncHandler::new());
    sync.store_player(player.clone());
    handler.update_sync_handler(sync);
    (handler, player)
}

/// Records the hash that the client sent for slot 0, runs a tick of content updates and says
/// whether the server resent the slot.
fn resyncs_slot(ids: ContentIds, stack: ItemStack, hash: OptionalItemStackHash) -> bool {
    let (mut handler, player) = synced_handler(ids, stack);
    let before = player.slot_packets.load(Ordering::Relaxed);
    handler.set_received_hash(0, hash);
    handler.send_content_updates();
    player.slot_packets.load(Ordering::Relaxed) > before
}

#[test]
fn real_client_hash_without_the_mod_component_resyncs() {
    let charge = charge();
    let stack = charged_stack();
    assert!(resyncs_slot(
        ContentIds::Real,
        stack.clone(),
        client_hash(Item::DIAMOND.id, &[])
    ));
    // The hash of a `Real` client that holds the component matches.
    assert!(!resyncs_slot(
        ContentIds::Real,
        stack,
        client_hash(Item::DIAMOND.id, &[(charge, int_seven_hash())])
    ));
}

#[test]
fn display_client_hash_without_the_mod_component_does_not_resync() {
    let charge = charge();
    let stack = charged_stack();
    assert!(!resyncs_slot(
        ContentIds::Display,
        stack.clone(),
        client_hash(Item::DIAMOND.id, &[])
    ));
    // A `Display` client never gets the component, so a hash with it is a stale view.
    assert!(resyncs_slot(
        ContentIds::Display,
        stack,
        client_hash(Item::DIAMOND.id, &[(charge, int_seven_hash())])
    ));
}

#[test]
fn each_connection_mode_hashes_its_own_item_id() {
    let ruby = ruby();
    let custom = || ItemStack::new(3, ruby);
    assert!(!resyncs_slot(
        ContentIds::Real,
        custom(),
        client_hash(ruby.id, &[])
    ));
    assert!(resyncs_slot(
        ContentIds::Real,
        custom(),
        client_hash(Item::DIAMOND.id, &[])
    ));
    assert!(!resyncs_slot(
        ContentIds::Display,
        custom(),
        client_hash(Item::DIAMOND.id, &[])
    ));
    assert!(resyncs_slot(
        ContentIds::Display,
        custom(),
        client_hash(ruby.id, &[])
    ));
}

#[test]
fn cursor_hash_follows_the_connection_mode_too() {
    let stack = charged_stack();
    for (ids, resyncs) in [(ContentIds::Real, true), (ContentIds::Display, false)] {
        let (mut handler, player) = synced_handler(ids, ItemStack::EMPTY.clone());
        *handler.behaviour.cursor_stack.lock().unwrap() = stack.clone();
        let before = player.cursor_packets.load(Ordering::Relaxed);
        handler.set_received_cursor_hash(client_hash(Item::DIAMOND.id, &[]));
        handler.send_content_updates();
        assert_eq!(
            player.cursor_packets.load(Ordering::Relaxed) > before,
            resyncs,
            "{ids:?}"
        );
    }
}

/// A shulker box with one stack inside. `ContainerImpl` equality decides whether the tracker
/// sees the stack as unchanged (`ItemContainerContents.equals` in vanilla).
fn filled_shulker_box() -> ItemStack {
    let mut stack = ItemStack::new(1, &Item::SHULKER_BOX);
    stack.set_data_component(pumpkin_data::data_component_impl::ContainerImpl {
        items: vec![(0, ItemStack::new(5, &Item::STONE))],
    });
    stack
}

/// The tracker compares the last sent stack with `are_equal` at each tick, so a stack that is not
/// equal to its own clone is sent again at each tick.
#[test]
fn an_unchanged_shulker_box_is_not_sent_again() {
    let (mut handler, player) = synced_handler(ContentIds::Real, filled_shulker_box());
    for _ in 0..4 {
        handler.send_content_updates();
    }
    assert_eq!(player.slot_packets.load(Ordering::Relaxed), 0);
}
