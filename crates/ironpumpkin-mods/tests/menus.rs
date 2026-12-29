//! The scenarios of the spec `neoforge-menus` (`openspec/changes/neoforge-shaped-plugin-api`) on a
//! real server: menus of vanilla menu types over the four slot sources, the menu callbacks, the
//! data slots and the close from a callback.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails on the first missing value"
)]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

use std::{
    marker::PhantomData,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use ironpumpkin_mods::{
    event::{BoxFuture, EventHandler, EventPriority},
    menus::{
        ContainerData, ContainerInput, Menu, MenuAccess, MenuDefinition, MenuError, MenuLogic,
        SimpleContainerData, SlotDefinition, SlotSource, StackCopyInventory, VanillaMenuLogic,
        get_open_menu, open_menu, still_valid_at,
    },
    pumpkin_core::{
        entity::player::Player,
        net::java::neoforge::NegotiatedState,
        plugin::api::events::{
            Payload, inventory::inventory_open::InventoryOpenEvent,
            world::loot_generate::LootGenerateEvent,
        },
        server::Server,
    },
    pumpkin_data::{
        Block, item::Item, item_stack::ItemStack, packet::CURRENT_MC_VERSION, screen::WindowType,
    },
    pumpkin_util::{
        GameMode,
        math::{position::BlockPos, vector3::Vector3},
        text::TextComponent,
    },
    pumpkin_world::world::BlockFlags,
    transfer::{
        EnergyHandler, ItemResource, ItemStacksResourceHandler, ResourceHandler,
        SimpleEnergyHandler, Transaction, TransactionContext,
    },
};
use pumpkin_inventory::{
    Clearable, Inventory, SimpleInventory, ViewerCountTracker, screen_handler::MenuScope,
};
use pumpkin_protocol::{
    codec::{item_stack_seralizer::OptionalItemStackHash, var_int::VarInt},
    java::{
        client::play::{COpenScreen, CSetContainerProperty},
        packet_decoder::TCPNetworkDecoder,
        server::play::{SClickSlot, SContainerButtonClick, SlotActionType},
    },
    packet::MultiVersionJavaPacket,
    ser::NetworkReadExt,
};

type Log = Arc<Mutex<Vec<String>>>;

fn push(log: &Log, entry: impl Into<String>) {
    log.lock().unwrap().push(entry.into());
}

fn entries(log: &Log) -> Vec<String> {
    log.lock().unwrap().clone()
}

fn title() -> TextComponent {
    TextComponent::text("Machine")
}

fn stack(count: u8, item: &'static Item) -> ItemStack {
    ItemStack::new(count, item)
}

/// Runs `action` on another thread and waits for it: a callback that deadlocks fails the test
/// instead of hanging it.
fn finish_within(player: &Arc<Player>, action: impl FnOnce(&Arc<Player>) + Send + 'static) {
    let (done, finished) = mpsc::channel();
    let player = player.clone();
    std::thread::spawn(move || {
        action(&player);
        let _ = done.send(());
    });
    finished
        .recv_timeout(support::SLOW_RUNNER)
        .unwrap_or_else(|_| panic!("the action did not finish: a callback deadlocked or panicked"));
}

fn click(player: &Arc<Player>, sync_id: u8, slot: i16, button: i8, mode: SlotActionType) {
    let packet = SClickSlot {
        sync_id: VarInt(i32::from(sync_id)),
        revision: VarInt(0),
        slot,
        button,
        mode,
        length_of_array: VarInt(0),
        array_of_changed_slots: Vec::new(),
        carried_item: OptionalItemStackHash(None),
    };
    finish_within(player, move |player| {
        player.on_slot_click(packet, support::server());
    });
}

fn press_button(player: &Arc<Player>, sync_id: u8, button: i32) {
    let packet = SContainerButtonClick {
        window_id: VarInt(i32::from(sync_id)),
        button_id: VarInt(button),
    };
    finish_within(player, move |player| {
        player.on_container_button_click(&packet);
    });
}

fn cursor(player: &Player) -> ItemStack {
    get_open_menu(player).unwrap().with(|menu| menu.carried())
}

/// A blocking handler that runs a closure on the event.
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

/// A furnace-shaped machine: input 0, fuel 1, output 2 in the menu container, then the player
/// inventory, and the four furnace data slots.
#[derive(Default)]
struct Machine {
    log: Log,
    filter: Mutex<Option<ItemStack>>,
}

const OUTPUT: usize = 2;
const FILTER: usize = 1;

impl MenuLogic for Machine {
    fn clicked(
        &self,
        menu: &mut MenuAccess<'_>,
        slot: i32,
        _button: i32,
        input: ContainerInput,
        _player: &Player,
    ) -> bool {
        if usize::try_from(slot) != Ok(FILTER) || input != ContainerInput::Pickup {
            return false;
        }
        *self.filter.lock().unwrap() = Some(menu.carried().copy_with_count(1));
        push(&self.log, "ghost");
        true
    }

    fn quick_move_stack(
        &self,
        menu: &mut MenuAccess<'_>,
        _player: &Player,
        slot: usize,
    ) -> ItemStack {
        let mut stack = menu.get_item(slot);
        if slot < 3 || stack.is_empty() {
            return ItemStack::EMPTY.clone();
        }
        let clicked = stack.clone();
        if !menu.move_item_stack_to(&mut stack, 0, 1, false) {
            return ItemStack::EMPTY.clone();
        }
        menu.set_item(slot, stack);
        clicked
    }

    fn click_button(&self, menu: &mut MenuAccess<'_>, _player: &Player, button: i32) -> bool {
        push(&self.log, format!("button {button}"));
        menu.set_data(0, button);
        if button == 9 {
            menu.close();
        }
        true
    }

    fn slots_changed(&self, menu: &mut MenuAccess<'_>) {
        push(
            &self.log,
            format!("changed {:?}", menu.get_item(0).item_count),
        );
    }

    fn slot_may_place(&self, slot: usize, _stack: &ItemStack) -> bool {
        slot != OUTPUT
    }

    fn slot_on_take(&self, _player: &Player, slot: usize, stack: &ItemStack) {
        push(&self.log, format!("take {slot} {}", stack.item_count));
    }

    fn removed(&self, menu: &mut MenuAccess<'_>, player: &Player) {
        push(&self.log, "removed");
        menu.clear_container(player);
    }
}

fn machine_definition(data: Arc<dyn ContainerData>) -> MenuDefinition {
    MenuDefinition::new(WindowType::Furnace, title())
        .with_container(3)
        .slot(SlotDefinition::new(SlotSource::MenuContainer, 0))
        .slot(SlotDefinition::new(SlotSource::MenuContainer, 1))
        .slot(
            SlotDefinition::new(SlotSource::MenuContainer, OUTPUT)
                .with_place_filter()
                .with_take_callback(),
        )
        .player_inventory()
        .data(data)
}

fn open_machine(player: &Arc<Player>) -> (Arc<Machine>, Arc<SimpleContainerData>, u8) {
    let machine = Arc::new(Machine::default());
    let data = Arc::new(SimpleContainerData::new(4));
    let menu = open_menu(player, machine_definition(data.clone()), machine.clone()).unwrap();
    (machine, data, menu.sync_id())
}

fn slot_id(slot: usize) -> i16 {
    i16::try_from(slot).unwrap()
}

/// The menu slot of the hotbar slot `hotbar` in a menu with `container` slots before the player
/// inventory.
fn hotbar_slot(container: usize, hotbar: usize) -> i16 {
    i16::try_from(container + 27 + hotbar).unwrap()
}

/// Scenario "A vanilla menu type": a `generic_9x3` menu over a container shows a chest screen and
/// `get_open_menu` returns it.
#[test]
fn a_vanilla_menu_type_opens_a_chest_screen() {
    let _serial = support::serial();
    let (player, peer) = support::player_with_peer("ChestViewer", NegotiatedState::default());
    let mut peer = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    let chest: Arc<dyn Inventory> = Arc::new(SimpleInventory::new(27));
    let definition = MenuDefinition::vanilla(
        WindowType::Generic9x3,
        title(),
        SlotSource::Container(chest),
    )
    .unwrap();
    let menu = open_menu(&player, definition, Arc::new(VanillaMenuLogic)).unwrap();

    let (sync_id, window_type) = support::RUNTIME.block_on(async {
        loop {
            let packet = tokio::time::timeout(Duration::from_secs(10), peer.get_raw_packet())
                .await
                .unwrap()
                .unwrap();
            if packet.id == COpenScreen::to_id(CURRENT_MC_VERSION) {
                let mut body = &packet.payload[..];
                break (body.get_var_int().unwrap().0, body.get_var_int().unwrap().0);
            }
        }
    });
    assert_eq!(sync_id, i32::from(menu.sync_id()));
    assert_eq!(window_type, WindowType::Generic9x3 as i32);
    let open = get_open_menu(&player).unwrap();
    assert_eq!(open.sync_id(), menu.sync_id());
    assert!(open.logic_as::<VanillaMenuLogic>().is_some());
    assert_eq!(open.with(|menu| menu.slot_count()), 63);
}

/// A definition that does not match the vanilla layout of its type fails before anything opens.
#[test]
fn a_layout_mismatch_fails_and_opens_nothing() {
    let _serial = support::serial();
    let player = support::player("LayoutChecker");
    let chest: Arc<dyn Inventory> = Arc::new(SimpleInventory::new(27));
    let mut definition = MenuDefinition::new(WindowType::Generic9x1, title());
    for index in 0..27 {
        definition = definition.slot(SlotDefinition::new(
            SlotSource::Container(chest.clone()),
            index,
        ));
    }
    let error = open_menu(
        &player,
        definition.player_inventory(),
        Arc::new(VanillaMenuLogic),
    )
    .unwrap_err();
    assert_eq!(
        error,
        MenuError::Layout {
            window_type: WindowType::Generic9x1,
            expected: 45,
            slots: 63,
            expected_data: 0,
            data_slots: 0,
        }
    );
    let error = open_menu(
        &player,
        machine_definition(Arc::new(SimpleContainerData::new(3))),
        Arc::new(Machine::default()),
    )
    .unwrap_err();
    assert!(matches!(
        error,
        MenuError::Layout {
            expected_data: 4,
            data_slots: 3,
            ..
        }
    ));
    assert!(get_open_menu(&player).is_none());
}

/// A cancel of `InventoryOpenEvent` (`PlayerContainerEvent.Open`) stops the open.
#[test]
fn a_cancelled_open_event_stops_the_open() {
    let _serial = support::serial();
    let player = support::player("OpenCancelled");
    support::server()
        .plugin_manager
        .register_with::<InventoryOpenEvent, _>(
            Arc::new(Blocking(
                |event: &mut InventoryOpenEvent| {
                    if event.player.gameprofile.name == "OpenCancelled" {
                        event.cancelled = true;
                    }
                },
                PhantomData,
            )),
            EventPriority::Normal,
            true,
            false,
        );
    let error = open_menu(
        &player,
        machine_definition(Arc::new(SimpleContainerData::new(4))),
        Arc::new(Machine::default()),
    )
    .unwrap_err();
    assert_eq!(error, MenuError::Cancelled);
    assert!(get_open_menu(&player).is_none());
}

/// Scenario "Shift-click into the machine": the mod's `quick_move_stack` moves the stack into the
/// input slot, and `slots_changed` runs once for the change of the menu container.
#[test]
fn shift_click_moves_the_stack_into_the_machine() {
    let _serial = support::serial();
    let player = support::player("ShiftClicker");
    player.inventory.set_stack(0, stack(40, &Item::COBBLESTONE));
    let (machine, _, sync_id) = open_machine(&player);
    click(
        &player,
        sync_id,
        hotbar_slot(3, 0),
        0,
        SlotActionType::QuickMove,
    );
    // Before `Menu::with`, which calls `slots_changed` for a change it did not see.
    assert_eq!(entries(&machine.log), ["changed 40"]);
    let menu = get_open_menu(&player).unwrap();
    assert_eq!(menu.with(|menu| menu.get_item(0)).item_count, 40);
    assert!(player.inventory.get_stack(0).is_empty());
}

/// Scenario "Ghost slot": `clicked` returns true after it stores the filter, so the cursor keeps
/// its item and the slot stays empty.
#[test]
fn a_ghost_slot_keeps_the_cursor() {
    let _serial = support::serial();
    let player = support::player("GhostClicker");
    let (machine, _, sync_id) = open_machine(&player);
    let menu = get_open_menu(&player).unwrap();
    menu.with(|menu| menu.set_carried(stack(5, &Item::DIAMOND)));
    click(&player, sync_id, slot_id(FILTER), 0, SlotActionType::Pickup);
    assert_eq!(cursor(&player).item_count, 5);
    assert!(menu.with(|menu| menu.get_item(FILTER)).is_empty());
    assert_eq!(
        machine.filter.lock().unwrap().as_ref().unwrap().item.id,
        Item::DIAMOND.id
    );
    assert_eq!(entries(&machine.log), ["ghost"]);
}

/// Scenario "Output slot refuses items": the place filter keeps the item on the cursor, and a
/// take from the slot calls `slot_on_take`.
#[test]
fn the_output_slot_refuses_items_and_reports_takes() {
    let _serial = support::serial();
    let player = support::player("OutputClicker");
    let (machine, _, sync_id) = open_machine(&player);
    let menu = get_open_menu(&player).unwrap();
    menu.with(|menu| menu.set_carried(stack(3, &Item::IRON_INGOT)));
    click(&player, sync_id, slot_id(OUTPUT), 0, SlotActionType::Pickup);
    assert_eq!(cursor(&player).item_count, 3);
    assert!(menu.with(|menu| menu.get_item(OUTPUT)).is_empty());

    menu.with(|menu| {
        menu.set_carried(ItemStack::EMPTY.clone());
        menu.set_item(OUTPUT, stack(2, &Item::IRON_INGOT));
    });
    click(&player, sync_id, slot_id(OUTPUT), 0, SlotActionType::Pickup);
    assert_eq!(cursor(&player).item_count, 2);
    assert!(entries(&machine.log).contains(&"take 2 2".to_owned()));
}

/// A resource handler that records its extracts, and can extract at most `max_extract` per call
/// or refuse every insert.
struct Recording {
    inner: ItemStacksResourceHandler,
    log: Log,
    max_extract: u32,
    refuse_insert: bool,
}

impl Recording {
    fn new(inner: ItemStacksResourceHandler, log: &Log) -> Self {
        Self {
            inner,
            log: log.clone(),
            max_extract: u32::MAX,
            refuse_insert: false,
        }
    }

    /// Fills `index` outside a menu, past the refusals.
    fn fill(&self, index: usize, item: &'static Item, amount: u32) {
        let mut transaction = Transaction::open_root().unwrap();
        self.inner.insert_at(
            index,
            &ItemResource::of_item(item),
            amount,
            &mut transaction,
        );
        transaction.commit();
    }
}

impl ResourceHandler<ItemResource> for Recording {
    fn size(&self) -> usize {
        self.inner.size()
    }

    fn get_resource(&self, index: usize) -> ItemResource {
        self.inner.get_resource(index)
    }

    fn get_amount_as_long(&self, index: usize) -> u64 {
        self.inner.get_amount_as_long(index)
    }

    fn get_capacity_as_long(&self, index: usize, resource: &ItemResource) -> u64 {
        self.inner.get_capacity_as_long(index, resource)
    }

    fn is_valid(&self, index: usize, resource: &ItemResource) -> bool {
        self.inner.is_valid(index, resource)
    }

    fn insert_at(
        &self,
        index: usize,
        resource: &ItemResource,
        amount: u32,
        transaction: &mut TransactionContext,
    ) -> u32 {
        if self.refuse_insert {
            return 0;
        }
        let inserted = self.inner.insert_at(index, resource, amount, transaction);
        push(&self.log, format!("insert {index} {inserted}"));
        inserted
    }

    fn extract_at(
        &self,
        index: usize,
        resource: &ItemResource,
        amount: u32,
        transaction: &mut TransactionContext,
    ) -> u32 {
        let extracted =
            self.inner
                .extract_at(index, resource, amount.min(self.max_extract), transaction);
        push(&self.log, format!("extract {index} {extracted}"));
        extracted
    }
}

/// Scenario "A handler slot": a take extracts from the handler in a transaction that commits, and
/// a place inserts into it. The vanilla `generic_9x1` shift-click moves the rest into the player
/// hotbar, from its end.
#[test]
fn a_handler_slot_extracts_and_inserts_in_transactions() {
    let _serial = support::serial();
    let player = support::player("HandlerClicker");
    let log: Log = Arc::default();
    let commits = log.clone();
    let inner = ItemStacksResourceHandler::new(9, 64)
        .with_on_contents_changed(move |index, _| push(&commits, format!("commit {index}")));
    let handler = Arc::new(Recording::new(inner, &log));
    let mut transaction = Transaction::open_root().unwrap();
    handler.insert_at(
        0,
        &ItemResource::of_item(&Item::REDSTONE),
        20,
        &mut transaction,
    );
    transaction.commit();
    log.lock().unwrap().clear();
    let handler_dyn: Arc<dyn ResourceHandler<ItemResource>> = handler.clone();
    let definition = MenuDefinition::vanilla(
        WindowType::Generic9x1,
        title(),
        SlotSource::Handler(handler_dyn),
    )
    .unwrap();
    let menu = open_menu(&player, definition, Arc::new(VanillaMenuLogic)).unwrap();

    // A right click takes half: `mayPickup` simulates one extract and rolls back, then the take
    // extracts 10 and commits.
    click(&player, menu.sync_id(), 0, 1, SlotActionType::Pickup);
    assert_eq!(cursor(&player).item_count, 10);
    assert_eq!(handler.get_amount_as_long(0), 10);
    assert!(entries(&log).contains(&"extract 0 10".to_owned()));
    assert!(entries(&log).contains(&"commit 0".to_owned()));

    log.lock().unwrap().clear();
    click(&player, menu.sync_id(), 1, 0, SlotActionType::Pickup);
    assert!(cursor(&player).is_empty());
    assert_eq!(handler.get_amount_as_long(1), 10);
    assert!(entries(&log).contains(&"insert 1 10".to_owned()));

    click(&player, menu.sync_id(), 0, 0, SlotActionType::QuickMove);
    assert_eq!(handler.get_amount_as_long(0), 0);
    assert_eq!(player.inventory.get_stack(8).item_count, 10);
}

/// The vanilla shulker box menu refuses a shulker box on a shift-click.
#[test]
fn a_shulker_box_menu_refuses_shulker_boxes() {
    let _serial = support::serial();
    let player = support::player("ShulkerClicker");
    player.inventory.set_stack(0, stack(1, &Item::SHULKER_BOX));
    player.inventory.set_stack(1, stack(1, &Item::STONE));
    let definition =
        MenuDefinition::vanilla(WindowType::ShulkerBox, title(), SlotSource::MenuContainer)
            .unwrap();
    let menu = open_menu(&player, definition, Arc::new(VanillaMenuLogic)).unwrap();
    click(
        &player,
        menu.sync_id(),
        hotbar_slot(27, 0),
        0,
        SlotActionType::QuickMove,
    );
    click(
        &player,
        menu.sync_id(),
        hotbar_slot(27, 1),
        0,
        SlotActionType::QuickMove,
    );
    assert_eq!(player.inventory.get_stack(0).item.id, Item::SHULKER_BOX.id);
    assert!(player.inventory.get_stack(1).is_empty());
    assert_eq!(menu.with(|menu| menu.get_item(0)).item.id, Item::STONE.id);
}

/// Data slots reach the client after the broadcast, 16 bits per value as in vanilla.
#[test]
fn data_slots_reach_the_client_as_16_bits() {
    let _serial = support::serial();
    let (player, peer) = support::player_with_peer("DataViewer", NegotiatedState::default());
    let mut peer = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    // The server binds the sync handler at the join, which the support player skips.
    player
        .screen_handler_sync_handler
        .store_player(player.clone());
    let (_, data, sync_id) = open_machine(&player);
    data.set(3, 70_000);
    get_open_menu(&player).unwrap().with(|menu| {
        menu.broadcast_changes();
    });
    let (window, property, value) = support::RUNTIME.block_on(async {
        loop {
            let packet = tokio::time::timeout(Duration::from_secs(10), peer.get_raw_packet())
                .await
                .unwrap()
                .unwrap();
            if packet.id == CSetContainerProperty::to_id(CURRENT_MC_VERSION) {
                let mut body = &packet.payload[..];
                let window = body.get_var_int().unwrap().0;
                let property = body.get_i16_be().unwrap();
                let value = body.get_i16_be().unwrap();
                if property == 3 && value != 0 {
                    break (window, property, value);
                }
            }
        }
    });
    assert_eq!((window, property), (i32::from(sync_id), 3));
    // 70000 truncated to 16 bits.
    assert_eq!(value, 4464);
}

/// A button runs `click_button`, and a close inside it closes the menu when the button packet
/// returns, after `removed` gave the container back to the player. The cleared container calls
/// `slots_changed`, as a vanilla container that notifies its menu does.
#[test]
fn a_close_inside_a_button_closes_at_once() {
    let _serial = support::serial();
    let player = support::player("ButtonPresser");
    let (machine, data, sync_id) = open_machine(&player);
    get_open_menu(&player)
        .unwrap()
        .with(|menu| menu.set_item(0, stack(7, &Item::COAL)));
    press_button(&player, sync_id, 2);
    assert_eq!(data.get(0), 2);
    assert!(get_open_menu(&player).is_some());
    press_button(&player, sync_id, 9);
    assert!(get_open_menu(&player).is_none());
    let log = entries(&machine.log);
    assert_eq!(
        log,
        ["changed 7", "button 2", "button 9", "removed", "changed 0"]
    );
    assert!(
        (0..36).any(|slot| player.inventory.get_stack(slot).item.id == Item::COAL.id),
        "clear_container gives the stack back"
    );
}

/// A close inside `clicked` closes the menu when the click returns.
#[test]
fn a_close_inside_a_click_closes_at_once() {
    struct Closer;
    impl MenuLogic for Closer {
        fn clicked(
            &self,
            menu: &mut MenuAccess<'_>,
            _slot: i32,
            _button: i32,
            _input: ContainerInput,
            _player: &Player,
        ) -> bool {
            menu.close();
            true
        }
    }
    let _serial = support::serial();
    let player = support::player("ClickCloser");
    let definition =
        MenuDefinition::vanilla(WindowType::Hopper, title(), SlotSource::MenuContainer).unwrap();
    let menu = open_menu(&player, definition, Arc::new(Closer)).unwrap();
    click(&player, menu.sync_id(), 0, 0, SlotActionType::Pickup);
    assert!(get_open_menu(&player).is_none());
    assert!(!menu.is_open());
}

/// The items of `item` that the player inventory holds.
fn player_count(player: &Player, item: &Item) -> u32 {
    (0..36)
        .map(|slot| player.inventory.get_stack(slot))
        .filter(|stack| stack.item.id == item.id)
        .map(|stack| u32::from(stack.item_count))
        .sum()
}

fn handler_menu(player: &Arc<Player>, handler: &Arc<Recording>) -> u8 {
    let handler: Arc<dyn ResourceHandler<ItemResource>> = handler.clone();
    let definition = MenuDefinition::vanilla(
        WindowType::Generic9x1,
        title(),
        SlotSource::Handler(handler),
    )
    .unwrap();
    open_menu(player, definition, Arc::new(VanillaMenuLogic))
        .unwrap()
        .sync_id()
}

/// A handler that extracts at most 16 per call refuses the shift-click of its 64 items: the
/// click rolls back, and the player gets nothing.
#[test]
fn a_capped_extract_rolls_the_shift_click_back() {
    let _serial = support::serial();
    let player = support::player("CappedShifter");
    let log: Log = Arc::default();
    let mut handler = Recording::new(ItemStacksResourceHandler::new(9, 64), &log);
    handler.max_extract = 16;
    handler.fill(0, &Item::REDSTONE, 64);
    let handler = Arc::new(handler);
    let sync_id = handler_menu(&player, &handler);
    click(&player, sync_id, 0, 0, SlotActionType::QuickMove);
    assert_eq!(handler.get_amount_as_long(0), 64);
    assert_eq!(player_count(&player, &Item::REDSTONE), 0);
    assert!(cursor(&player).is_empty());
}

/// A handler that refuses every insert keeps the 5 diamonds of a place on the cursor.
#[test]
fn a_refused_place_keeps_the_cursor() {
    let _serial = support::serial();
    let player = support::player("RefusedPlacer");
    let log: Log = Arc::default();
    let mut handler = Recording::new(ItemStacksResourceHandler::new(9, 64), &log);
    handler.refuse_insert = true;
    let handler = Arc::new(handler);
    let sync_id = handler_menu(&player, &handler);
    get_open_menu(&player)
        .unwrap()
        .with(|menu| menu.set_carried(stack(5, &Item::DIAMOND)));
    click(&player, sync_id, 0, 0, SlotActionType::Pickup);
    assert_eq!(cursor(&player).item_count, 5);
    assert_eq!(handler.get_amount_as_long(0), 0);
}

/// A swap of 1 diamond onto 10 redstone in a handler that refuses inserts rolls back both sides.
#[test]
fn a_refused_swap_keeps_both_stacks() {
    let _serial = support::serial();
    let player = support::player("RefusedSwapper");
    let log: Log = Arc::default();
    let mut handler = Recording::new(ItemStacksResourceHandler::new(9, 64), &log);
    handler.refuse_insert = true;
    handler.fill(0, &Item::REDSTONE, 10);
    let handler = Arc::new(handler);
    let sync_id = handler_menu(&player, &handler);
    get_open_menu(&player)
        .unwrap()
        .with(|menu| menu.set_carried(stack(1, &Item::DIAMOND)));
    click(&player, sync_id, 0, 0, SlotActionType::Pickup);
    let carried = cursor(&player);
    assert_eq!((carried.item.id, carried.item_count), (Item::DIAMOND.id, 1));
    assert_eq!(handler.get_amount_as_long(0), 10);
    assert_eq!(
        handler.get_resource(0),
        ItemResource::of_item(&Item::REDSTONE)
    );
}

/// A root of another thread owns index 1: a place there inserts nothing, so the click rolls
/// back.
#[test]
fn a_place_into_an_index_of_another_root_keeps_the_cursor() {
    let _serial = support::serial();
    let player = support::player("ContendedPlacer");
    let log: Log = Arc::default();
    let handler = Arc::new(Recording::new(ItemStacksResourceHandler::new(9, 64), &log));
    let sync_id = handler_menu(&player, &handler);
    let (claimed, wait_claim) = mpsc::channel();
    let (release, wait_release) = mpsc::channel::<()>();
    let other = handler.clone();
    let holder = std::thread::spawn(move || {
        let mut transaction = Transaction::open_root().unwrap();
        other
            .inner
            .insert_at(1, &ItemResource::of_item(&Item::STONE), 1, &mut transaction);
        claimed.send(()).unwrap();
        wait_release.recv().unwrap();
    });
    wait_claim.recv().unwrap();
    get_open_menu(&player)
        .unwrap()
        .with(|menu| menu.set_carried(stack(5, &Item::DIAMOND)));
    click(&player, sync_id, 1, 0, SlotActionType::Pickup);
    release.send(()).unwrap();
    holder.join().unwrap();
    assert_eq!(cursor(&player).item_count, 5);
    assert_eq!(handler.get_amount_as_long(1), 0);
}

/// A callback runs inside the root of the click: its own root does not open, and it moves
/// resources through `MenuAccess::transaction`, which commits with the click.
#[test]
fn a_callback_moves_resources_in_the_click_root() {
    struct OwnTransfer {
        handler: Arc<Recording>,
        log: Log,
    }
    impl MenuLogic for OwnTransfer {
        fn quick_move_stack(
            &self,
            menu: &mut MenuAccess<'_>,
            _player: &Player,
            _slot: usize,
        ) -> ItemStack {
            push(
                &self.log,
                format!("own root {}", Transaction::open_root().is_ok()),
            );
            let redstone = ItemResource::of_item(&Item::REDSTONE);
            let moved = menu
                .transaction(|root| {
                    let mut transaction = Transaction::open(Some(root)).unwrap();
                    let moved = self.handler.extract_at(0, &redstone, 4, &mut transaction);
                    transaction.commit();
                    moved
                })
                .unwrap();
            let hotbar = menu.slot_count() - 9;
            menu.set_item(hotbar, redstone.to_stack(u8::try_from(moved).unwrap()));
            ItemStack::EMPTY.clone()
        }
    }
    let _serial = support::serial();
    let player = support::player("OwnTransfer");
    let log: Log = Arc::default();
    let handler = Arc::new(Recording::new(ItemStacksResourceHandler::new(9, 64), &log));
    handler.fill(0, &Item::REDSTONE, 20);
    let handler_dyn: Arc<dyn ResourceHandler<ItemResource>> = handler.clone();
    let definition = MenuDefinition::vanilla(
        WindowType::Generic9x1,
        title(),
        SlotSource::Handler(handler_dyn),
    )
    .unwrap();
    let logic = Arc::new(OwnTransfer {
        handler: handler.clone(),
        log: log.clone(),
    });
    let menu = open_menu(&player, definition, logic).unwrap();
    click(&player, menu.sync_id(), 0, 0, SlotActionType::QuickMove);
    assert!(entries(&log).contains(&"own root false".to_owned()));
    assert_eq!(handler.get_amount_as_long(0), 16);
    assert_eq!(player.inventory.get_stack(0).item_count, 4);
}

/// One index of cobblestone past the 255 that a stack shows: its amount lives in an energy
/// store, which is transactional.
struct Hoard(SimpleEnergyHandler);

impl ResourceHandler<ItemResource> for Hoard {
    fn size(&self) -> usize {
        1
    }

    fn get_resource(&self, _index: usize) -> ItemResource {
        if self.0.get_amount_as_long() == 0 {
            ItemResource::empty()
        } else {
            ItemResource::of_item(&Item::COBBLESTONE)
        }
    }

    fn get_amount_as_long(&self, _index: usize) -> u64 {
        self.0.get_amount_as_long()
    }

    fn get_capacity_as_long(&self, _index: usize, _resource: &ItemResource) -> u64 {
        self.0.get_capacity_as_long()
    }

    fn is_valid(&self, _index: usize, resource: &ItemResource) -> bool {
        *resource == ItemResource::of_item(&Item::COBBLESTONE)
    }

    fn insert_at(
        &self,
        _index: usize,
        resource: &ItemResource,
        amount: u32,
        transaction: &mut TransactionContext,
    ) -> u32 {
        if self.is_valid(0, resource) {
            self.0.insert(amount, transaction)
        } else {
            0
        }
    }

    fn extract_at(
        &self,
        _index: usize,
        resource: &ItemResource,
        amount: u32,
        transaction: &mut TransactionContext,
    ) -> u32 {
        if self.is_valid(0, resource) {
            self.0.extract(amount, transaction)
        } else {
            0
        }
    }
}

/// A number key swap of an index with 300 items moves the 255 that the slot shows and keeps the
/// rest in the handler.
#[test]
fn a_swap_from_a_large_index_keeps_the_rest() {
    let _serial = support::serial();
    let player = support::player("HoardSwapper");
    let hoard = Arc::new(Hoard(SimpleEnergyHandler::new(1000, u32::MAX, u32::MAX)));
    hoard.0.set(300);
    let source: Arc<dyn ResourceHandler<ItemResource>> = hoard.clone();
    let mut definition = MenuDefinition::new(WindowType::Hopper, title())
        .with_container(4)
        .slot(SlotDefinition::new(SlotSource::Handler(source), 0));
    for index in 0..4 {
        definition = definition.slot(SlotDefinition::new(SlotSource::MenuContainer, index));
    }
    let menu = open_menu(
        &player,
        definition.player_inventory(),
        Arc::new(VanillaMenuLogic),
    )
    .unwrap();
    click(&player, menu.sync_id(), 0, 0, SlotActionType::Swap);
    let moved = player_count(&player, &Item::COBBLESTONE);
    assert!(moved > 0, "the swap moved nothing");
    assert_eq!(u64::from(moved) + hoard.get_amount_as_long(0), 300);
}

/// Vanilla `handleContainerButtonClick` ignores a button of a spectator, and of a menu that is
/// no longer valid.
#[test]
fn a_button_needs_a_valid_menu_and_no_spectator() {
    struct Gate {
        valid: AtomicBool,
        log: Log,
    }
    impl MenuLogic for Gate {
        fn still_valid(&self, _player: &Player) -> bool {
            self.valid.load(Ordering::Relaxed)
        }

        fn click_button(&self, _menu: &mut MenuAccess<'_>, _player: &Player, button: i32) -> bool {
            push(&self.log, format!("button {button}"));
            true
        }
    }
    let _serial = support::serial();
    let player = support::player("GatedPresser");
    let gate = Arc::new(Gate {
        valid: AtomicBool::new(false),
        log: Arc::default(),
    });
    let definition =
        MenuDefinition::vanilla(WindowType::Hopper, title(), SlotSource::MenuContainer).unwrap();
    let menu = open_menu(&player, definition, gate.clone()).unwrap();
    press_button(&player, menu.sync_id(), 1);
    gate.valid.store(true, Ordering::Relaxed);
    player.gamemode.store(GameMode::Spectator);
    press_button(&player, menu.sync_id(), 2);
    player.gamemode.store(GameMode::Survival);
    press_button(&player, menu.sync_id(), 3);
    assert_eq!(entries(&gate.log), ["button 3"]);
}

/// A second close of the same menu runs nothing: `removed` and `stopOpen` run once.
#[test]
fn a_second_close_runs_nothing() {
    struct Removals(Log);
    impl MenuLogic for Removals {
        fn removed(&self, _menu: &mut MenuAccess<'_>, _player: &Player) {
            push(&self.0, "removed");
        }
    }
    let _serial = support::serial();
    let player = support::player("TwiceCloser");
    let log: Log = Arc::default();
    let definition =
        MenuDefinition::vanilla(WindowType::Hopper, title(), SlotSource::MenuContainer).unwrap();
    open_menu(&player, definition, Arc::new(Removals(log.clone()))).unwrap();
    let handler = player.current_screen_handler.lock().unwrap().clone();
    let mut handler = handler.lock().unwrap();
    assert!(handler.on_closed(player.as_ref()).is_empty());
    assert!(handler.on_closed(player.as_ref()).is_empty());
    assert_eq!(entries(&log), ["removed"]);
}

/// A double click collects through `can_take_item_for_pick_all`: the slot that the logic
/// excludes keeps its stack.
#[test]
fn a_double_click_skips_the_slot_that_the_logic_excludes() {
    struct ResultSlot;
    impl MenuLogic for ResultSlot {
        fn can_take_item_for_pick_all(&self, _carried: &ItemStack, slot: usize) -> bool {
            slot != 1
        }
    }
    let _serial = support::serial();
    let player = support::player("DoubleClicker");
    let definition =
        MenuDefinition::vanilla(WindowType::Hopper, title(), SlotSource::MenuContainer).unwrap();
    let menu = open_menu(&player, definition, Arc::new(ResultSlot)).unwrap();
    menu.with(|menu| {
        menu.set_item(1, stack(10, &Item::STONE));
        menu.set_item(2, stack(10, &Item::STONE));
        menu.set_carried(stack(1, &Item::STONE));
    });
    click(&player, menu.sync_id(), 0, 0, SlotActionType::PickupAll);
    assert_eq!(cursor(&player).item_count, 11);
    assert_eq!(menu.with(|menu| menu.get_item(1)).item_count, 10);
    assert!(menu.with(|menu| menu.get_item(2)).is_empty());
}

/// Reads packets until a data slot packet of `property` with a value other than 0.
fn next_data_value<R: tokio::io::AsyncRead + Unpin>(
    peer: &mut TCPNetworkDecoder<R>,
    property: i16,
) -> i16 {
    support::RUNTIME.block_on(async {
        loop {
            let packet = tokio::time::timeout(Duration::from_secs(10), peer.get_raw_packet())
                .await
                .unwrap()
                .unwrap();
            if packet.id == CSetContainerProperty::to_id(CURRENT_MC_VERSION) {
                let mut body = &packet.payload[..];
                let _window = body.get_var_int().unwrap();
                if body.get_i16_be().unwrap() == property {
                    let value = body.get_i16_be().unwrap();
                    if value != 0 {
                        break value;
                    }
                }
            }
        }
    })
}

/// A button that `click_button` accepts broadcasts the changes, with no `broadcast_changes`
/// call of the mod.
#[test]
fn an_accepted_button_broadcasts_the_changes() {
    let _serial = support::serial();
    let (player, peer) = support::player_with_peer("ButtonViewer", NegotiatedState::default());
    let mut peer = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
    player
        .screen_handler_sync_handler
        .store_player(player.clone());
    let (_, _, sync_id) = open_machine(&player);
    press_button(&player, sync_id, 5);
    assert_eq!(next_data_value(&mut peer, 0), 5);
}

/// `still_valid` returning false closes the menu at the next player tick.
#[test]
fn an_invalid_menu_closes_on_the_tick() {
    struct Expiring {
        valid: AtomicBool,
        log: Log,
    }
    impl MenuLogic for Expiring {
        fn still_valid(&self, _player: &Player) -> bool {
            self.valid.load(Ordering::Relaxed)
        }

        fn removed(&self, _menu: &mut MenuAccess<'_>, _player: &Player) {
            push(&self.log, "removed");
        }
    }
    let _serial = support::serial();
    let player = support::player("ExpiringViewer");
    let logic = Arc::new(Expiring {
        valid: AtomicBool::new(true),
        log: Arc::default(),
    });
    let definition =
        MenuDefinition::vanilla(WindowType::Hopper, title(), SlotSource::MenuContainer).unwrap();
    let menu = open_menu(&player, definition, logic.clone()).unwrap();
    player.tick(support::server());
    assert!(menu.is_open());
    logic.valid.store(false, Ordering::Relaxed);
    player.tick(support::server());
    assert!(!menu.is_open());
    assert_eq!(entries(&logic.log), ["removed"]);
}

/// `still_valid_at` is the vanilla check: the same block, and the eyes within the block
/// interaction range (4.5) plus 4 of the block box.
#[test]
fn still_valid_at_checks_the_block_and_the_range() {
    let _serial = support::serial();
    let player = support::player("RangeChecker");
    // An unloaded chunk reads as air.
    let pos = BlockPos::new(100_000, 65, 100_000);
    let at = |dx: f64| {
        player
            .living_entity
            .entity
            .set_pos(Vector3::new(100_001.0 + dx, 64.0, 100_000.5));
    };
    at(8.4);
    assert!(still_valid_at(&player, &pos, &Block::AIR));
    assert!(!still_valid_at(&player, &pos, &Block::STONE));
    at(8.6);
    assert!(!still_valid_at(&player, &pos, &Block::AIR));
}

/// A container that counts `mark_dirty`, `startOpen` and `stopOpen`.
struct Counting {
    items: SimpleInventory,
    dirty: AtomicUsize,
    opens: AtomicUsize,
    closes: AtomicUsize,
}

impl Counting {
    fn new(size: usize) -> Arc<Self> {
        Arc::new(Self {
            items: SimpleInventory::new(size),
            dirty: AtomicUsize::new(0),
            opens: AtomicUsize::new(0),
            closes: AtomicUsize::new(0),
        })
    }
}

impl Clearable for Counting {
    fn clear(&self) {
        self.items.clear();
    }
}

impl Inventory for Counting {
    fn size(&self) -> usize {
        self.items.size()
    }

    fn is_empty(&self) -> bool {
        self.items.is_empty()
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        self.items.get_stack(slot)
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        self.items.remove_stack(slot)
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        self.items.remove_stack_specific(slot, amount)
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        self.items.set_stack(slot, stack);
    }

    fn change_viewers(&self, opening: bool, _notify: &mut dyn FnMut(&ViewerCountTracker)) {
        let count = if opening { &self.opens } else { &self.closes };
        count.fetch_add(1, Ordering::Relaxed);
    }

    fn mark_dirty(&self) {
        self.dirty.fetch_add(1, Ordering::Relaxed);
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// The `mark_dirty` count of a shift-click of 10 stone out of a vanilla storage menu.
fn dirty_after_shift_click(name: &str, window_type: WindowType) -> usize {
    let player = support::player(name);
    let container = Counting::new(9);
    container.set_stack(0, stack(10, &Item::STONE));
    let source: Arc<dyn Inventory> = container.clone();
    let definition =
        MenuDefinition::vanilla(window_type, title(), SlotSource::Container(source)).unwrap();
    let menu = open_menu(&player, definition, Arc::new(VanillaMenuLogic)).unwrap();
    click(&player, menu.sync_id(), 0, 0, SlotActionType::QuickMove);
    assert!(container.get_stack(0).is_empty());
    assert_eq!(player_count(&player, &Item::STONE), 10);
    container.dirty.load(Ordering::Relaxed)
}

/// `DispenserMenu#quickMoveStack` calls `onTake` after a move, `ChestMenu` does not.
#[test]
fn the_dispenser_shift_click_calls_on_take() {
    let _serial = support::serial();
    let chest = dirty_after_shift_click("ChestShifter", WindowType::Generic9x1);
    let dispenser = dirty_after_shift_click("DispenserShifter", WindowType::Generic3x3);
    assert_eq!(dispenser, chest + 1);
}

/// A vanilla storage menu calls `startOpen` and `stopOpen` of its container source; a custom
/// definition does not.
#[test]
fn a_vanilla_storage_menu_opens_and_closes_its_container() {
    let _serial = support::serial();
    let player = support::player("ContainerOpener");
    let container = Counting::new(5);
    let source: Arc<dyn Inventory> = container.clone();
    let definition = MenuDefinition::vanilla(
        WindowType::Hopper,
        title(),
        SlotSource::Container(source.clone()),
    )
    .unwrap();
    open_menu(&player, definition, Arc::new(VanillaMenuLogic)).unwrap();
    assert_eq!(container.opens.load(Ordering::Relaxed), 1);
    finish_within(&player, |player| player.close_handled_screen());
    assert_eq!(container.closes.load(Ordering::Relaxed), 1);

    let mut definition = MenuDefinition::new(WindowType::Hopper, title());
    for index in 0..5 {
        definition = definition.slot(SlotDefinition::new(
            SlotSource::Container(source.clone()),
            index,
        ));
    }
    open_menu(
        &player,
        definition.player_inventory(),
        Arc::new(VanillaMenuLogic),
    )
    .unwrap();
    finish_within(&player, |player| player.close_handled_screen());
    assert_eq!(container.opens.load(Ordering::Relaxed), 1);
    assert_eq!(container.closes.load(Ordering::Relaxed), 1);
}

/// `ResourceHandlerSlot#mayPickup` simulates one extract: a double click on a handler slot that
/// refuses it collects from the other slots, and on a handler slot that allows it collects
/// nothing and leaves the handler unchanged.
#[test]
fn may_pickup_simulates_one_extract() {
    let _serial = support::serial();
    for (name, max_extract, cursor_after, player_after) in
        [("StuckPicker", 0, 11, 0), ("FreePicker", u32::MAX, 1, 10)]
    {
        let player = support::player(name);
        let log: Log = Arc::default();
        let mut handler = Recording::new(ItemStacksResourceHandler::new(9, 64), &log);
        handler.max_extract = max_extract;
        handler.fill(0, &Item::REDSTONE, 5);
        let handler = Arc::new(handler);
        let sync_id = handler_menu(&player, &handler);
        player.inventory.set_stack(0, stack(10, &Item::REDSTONE));
        get_open_menu(&player)
            .unwrap()
            .with(|menu| menu.set_carried(stack(1, &Item::REDSTONE)));
        click(&player, sync_id, 0, 0, SlotActionType::PickupAll);
        assert_eq!(cursor(&player).item_count, cursor_after, "{name}");
        assert_eq!(
            player_count(&player, &Item::REDSTONE),
            player_after,
            "{name}"
        );
        assert_eq!(handler.get_amount_as_long(0), 5, "{name}");
    }
}

/// `StackCopySlot` as a menu slot: the click reads the stack through the getter and writes each
/// change through the setter.
#[test]
fn a_stack_copy_slot_reads_and_writes_its_callbacks_through_menu_clicks() {
    let _serial = support::serial();
    let player = support::player("StackCopier");
    let cell = Arc::new(Mutex::new(stack(5, &Item::STONE)));
    let (read, write) = (cell.clone(), cell.clone());
    let copy = StackCopyInventory::new(
        move || read.lock().unwrap().clone(),
        move |stack| *write.lock().unwrap() = stack,
    );
    let rest: Arc<dyn Inventory> = Arc::new(SimpleInventory::new(8));
    let mut definition = MenuDefinition::new(WindowType::Generic9x1, title())
        .slot(SlotDefinition::new(SlotSource::Container(copy), 0));
    for index in 0..8 {
        definition = definition.slot(SlotDefinition::new(
            SlotSource::Container(rest.clone()),
            index,
        ));
    }
    let menu = open_menu(
        &player,
        definition.player_inventory(),
        Arc::new(VanillaMenuLogic),
    )
    .unwrap();

    click(&player, menu.sync_id(), 0, 0, SlotActionType::Pickup);
    assert_eq!(cursor(&player).item_count, 5);
    assert!(
        cell.lock().unwrap().is_empty(),
        "the pick-up wrote the setter"
    );

    click(&player, menu.sync_id(), 0, 0, SlotActionType::Pickup);
    assert_eq!(
        cell.lock().unwrap().item_count,
        5,
        "the place wrote the setter"
    );
    assert!(cursor(&player).is_empty());
}

/// A machine that shows its output in a handler slot at each change of its input.
#[derive(Default)]
struct Previewer(AtomicBool);

impl MenuLogic for Previewer {
    fn slots_changed(&self, menu: &mut MenuAccess<'_>) {
        if self.0.load(Ordering::Relaxed) {
            menu.set_item(OUTPUT, stack(1, &Item::DIAMOND));
        }
    }
}

/// The drop key empties the input slot, then the handler refuses the write of `slots_changed`: the
/// action rolls back, and the dropped stack lies in the world.
#[test]
fn a_rolled_back_drop_makes_no_copy() {
    use ironpumpkin_mods::pumpkin_core::entity::item::ItemEntity;
    let _serial = support::serial();
    let player = support::player("RolledBackDrop");
    player.set_client_loaded(true);
    let log: Log = Arc::default();
    let mut handler = Recording::new(ItemStacksResourceHandler::new(1, 64), &log);
    handler.refuse_insert = true;
    let handler: Arc<dyn ResourceHandler<ItemResource>> = Arc::new(handler);
    let shared: Arc<dyn Inventory> = Arc::new(SimpleInventory::new(2));
    let definition = MenuDefinition::new(WindowType::Furnace, title())
        .with_container(1)
        .slot(SlotDefinition::new(SlotSource::MenuContainer, 0))
        .slot(SlotDefinition::new(SlotSource::Container(shared), 1))
        .slot(SlotDefinition::new(SlotSource::Handler(handler), 0))
        .player_inventory()
        .data(Arc::new(SimpleContainerData::new(4)));
    let previewer = Arc::new(Previewer::default());
    let menu = open_menu(&player, definition, previewer.clone()).unwrap();
    // The fill is an action too, so the preview starts after it.
    get_open_menu(&player).unwrap().with(|menu| {
        let container = menu.container().unwrap().clone();
        container.set_stack(0, stack(5, &Item::NETHER_STAR));
    });
    previewer.0.store(true, Ordering::Relaxed);
    let in_slot = || menu.with(|menu| menu.get_item(0)).item_count;
    let dropped = || -> u32 {
        support::world()
            .entities
            .load()
            .iter()
            .filter_map(|entity| {
                entity
                    .cast_any()
                    .downcast_ref::<ItemEntity>()
                    .map(|entity| entity.get_item_stack().lock().unwrap().clone())
            })
            .filter(|stack| stack.item.id == Item::NETHER_STAR.id)
            .map(|stack| u32::from(stack.item_count))
            .sum()
    };
    let before = u32::from(in_slot()) + dropped();
    click(&player, menu.sync_id(), 0, 1, SlotActionType::Throw);
    let after = u32::from(in_slot()) + dropped();
    assert_eq!((before, after), (5, 5), "in the slot {}", in_slot());
}

/// A menu with a preview result in its container and a handler that refuses every insert:
/// `slots_changed` writes the handler once the menu is armed, so the close action is refused.
struct Refusing {
    log: Log,
    armed: AtomicBool,
    /// `removed` writes the handler before `clear_container`.
    refused_first: bool,
    clears: bool,
}

const RESULT: usize = 2;
const TANK: usize = 3;

impl MenuLogic for Refusing {
    fn slots_changed(&self, menu: &mut MenuAccess<'_>) {
        push(&self.log, "changed");
        if self.armed.load(Ordering::Relaxed) {
            menu.set_item(TANK, stack(1, &Item::DIAMOND));
        }
    }

    fn removed(&self, menu: &mut MenuAccess<'_>, player: &Player) {
        push(&self.log, "removed");
        if self.refused_first {
            menu.set_item(TANK, stack(1, &Item::DIAMOND));
        }
        if self.clears {
            // The result is a preview: it does not go back.
            menu.set_item(RESULT, ItemStack::EMPTY.clone());
            menu.clear_container(player);
        }
    }
}

/// A [`Refusing`] menu of 3 container slots, the refusing handler and 5 shared slots.
fn open_refusing(
    player: &Arc<Player>,
    refused_first: bool,
    clears: bool,
) -> (Menu, Arc<Refusing>, Arc<Recording>) {
    let log: Log = Arc::default();
    let mut tank = Recording::new(ItemStacksResourceHandler::new(1, 64), &log);
    tank.refuse_insert = true;
    let tank = Arc::new(tank);
    let shared: Arc<dyn Inventory> = Arc::new(SimpleInventory::new(5));
    let mut definition = MenuDefinition::new(WindowType::Generic9x1, title()).with_container(3);
    for index in 0..3 {
        definition = definition.slot(SlotDefinition::new(SlotSource::MenuContainer, index));
    }
    definition = definition.slot(SlotDefinition::new(SlotSource::Handler(tank.clone()), 0));
    for index in 0..5 {
        definition = definition.slot(SlotDefinition::new(
            SlotSource::Container(shared.clone()),
            index,
        ));
    }
    let logic = Arc::new(Refusing {
        log: Arc::default(),
        armed: AtomicBool::new(false),
        refused_first,
        clears,
    });
    let menu = open_menu(player, definition.player_inventory(), logic.clone()).unwrap();
    (menu, logic, tank)
}

/// 5 nether stars and 3 coal in the container, 2 gold ingots on the cursor.
fn fill_refusing(menu: &Menu) {
    menu.with(|menu| {
        menu.set_item(0, stack(5, &Item::NETHER_STAR));
        menu.set_item(1, stack(3, &Item::COAL));
        menu.set_carried(stack(2, &Item::GOLD_INGOT));
    });
}

/// The counts of the stacks of [`fill_refusing`] that the player holds.
fn filled_in(player: &Arc<Player>) -> [u32; 3] {
    [&Item::NETHER_STAR, &Item::COAL, &Item::GOLD_INGOT].map(|item| player_count(player, item))
}

/// A close from a callback of another menu is no part of that action: a refusal of the action
/// keeps what the close gives, and each stack goes back once.
#[test]
fn a_close_inside_the_action_of_another_menu_gives_the_stacks_once() {
    let _serial = support::serial();
    for (actor_name, closer_name, refused_before, refused_after) in [
        ("NestActorA", "NestCloserA", false, false),
        ("NestActorB", "NestCloserB", true, false),
        ("NestActorC", "NestCloserC", false, true),
    ] {
        let actor = support::player(actor_name);
        let closer = support::player(closer_name);
        let (actor_menu, _, tank) = open_refusing(&actor, false, false);
        let (closer_menu, closer_logic, _) = open_refusing(&closer, false, true);
        fill_refusing(&closer_menu);

        let other = closer.clone();
        finish_within(&actor, move |_| {
            actor_menu.with(|menu| {
                if refused_before {
                    menu.set_item(TANK, stack(1, &Item::DIAMOND));
                }
                other.close_handled_screen();
                if refused_after {
                    menu.set_item(TANK, stack(1, &Item::DIAMOND));
                }
            });
        });
        finish_within(&closer, |player| player.close_handled_screen());

        assert_eq!(filled_in(&closer), [5, 3, 2], "{closer_name}");
        let left = closer_menu.with(|menu| [0, 1].map(|slot| menu.get_item(slot).item_count));
        assert_eq!(left, [0, 0], "{closer_name}");
        assert_eq!(tank.get_amount_as_long(0), 0, "{closer_name}");
        assert_eq!(
            entries(&closer_logic.log),
            ["changed", "removed", "changed"],
            "{closer_name}"
        );
    }
}

/// `removed` panics, after `clear_container` or before any call.
struct Panicking {
    clears: bool,
}

impl MenuLogic for Panicking {
    fn removed(&self, menu: &mut MenuAccess<'_>, player: &Player) {
        if self.clears {
            menu.clear_container(player);
        }
        panic!("removed of a mod fails");
    }
}

/// A panic of a mod in `removed` ends the close all the same: the cursor and the slots that
/// `clear_container` covered go back once, and the menu is closed.
#[test]
fn a_panic_in_removed_gives_the_stacks_back_once() {
    let _serial = support::serial();
    for (name, clears) in [("Panicker", true), ("EarlyPanicker", false)] {
        let player = support::player(name);
        let mut definition = MenuDefinition::new(WindowType::Generic9x1, title()).with_container(9);
        for index in 0..9 {
            definition = definition.slot(SlotDefinition::new(SlotSource::MenuContainer, index));
        }
        let menu = open_menu(
            &player,
            definition.player_inventory(),
            Arc::new(Panicking { clears }),
        )
        .unwrap();
        fill_refusing(&menu);

        for _ in 0..2 {
            finish_within(&player, |player| {
                // The close must not unwind into the caller. The counts below show what it lost.
                let _ = catch_unwind(AssertUnwindSafe(|| player.close_handled_screen()));
            });
        }

        let left = menu.with(|menu| [0, 1].map(|slot| menu.get_item(slot).item_count));
        if clears {
            assert_eq!(filled_in(&player), [5, 3, 2], "{name}");
            assert_eq!(left, [0, 0], "{name}");
        } else {
            assert_eq!(filled_in(&player), [0, 0, 2], "{name}");
            assert_eq!(left, [5, 3], "{name}");
        }
        assert!(get_open_menu(&player).is_none(), "{name}");
    }
}

/// The items of `item` that lie in the world.
fn on_the_ground(item: &'static Item) -> u32 {
    support::world()
        .entities
        .load()
        .iter()
        .filter_map(|entity| entity.get_item_entity())
        .map(|entity| entity.get_item_stack().lock().unwrap().clone())
        .filter(|stack| stack.item.id == item.id)
        .map(|stack| u32::from(stack.item_count))
        .sum()
}

/// `Player.remove` of the respawn closes a mod menu too: `removed` runs once, and what
/// `clear_container` and the cursor give back goes to the ground at the place of death.
#[test]
fn a_respawn_closes_a_mod_menu_and_drops_its_stacks() {
    let _serial = support::serial();
    for (name, refused, item) in [
        ("Respawner", false, &Item::ECHO_SHARD),
        ("RefusedRespawner", true, &Item::NAUTILUS_SHELL),
    ] {
        let player = support::player_with_writer(name);
        let (menu, logic, tank) = open_refusing(&player, false, true);
        menu.with(|menu| {
            menu.set_item(0, stack(5, item));
            menu.set_carried(stack(2, item));
        });
        logic.armed.store(refused, Ordering::Relaxed);
        let before = on_the_ground(item);

        finish_within(&player, |player| {
            support::RUNTIME.block_on(async {
                let world = player.world();
                player.living_entity.health.store(0.0);
                tokio::time::timeout(support::SLOW_RUNNER, world.respawn_player(player, false))
                    .await
                    .unwrap();
            });
        });

        assert!(get_open_menu(&player).is_none(), "{name}");
        assert_eq!(on_the_ground(item) - before, 7, "{name}");
        assert_eq!(player_count(&player, item), 0, "{name}");
        assert_eq!(menu.with(|menu| menu.get_item(0).item_count), 0, "{name}");
        assert_eq!(tank.get_amount_as_long(0), 0, "{name}");
        assert_eq!(
            entries(&logic.log),
            ["changed", "removed", "changed"],
            "{name}"
        );
    }
}

/// The rollback of a refused close leaves nothing behind in the closed menu: the slots that
/// `clear_container` emptied go back to the player once, with the cursor. A preview that the mod
/// removed before the call stays, and a menu that never calls it keeps its stacks.
#[test]
fn a_refused_close_returns_the_cleared_stacks_once() {
    let _serial = support::serial();
    for (name, refused_first, clears, disconnects) in [
        ("RefusedCloser", false, true, false),
        ("EarlyRefusedCloser", true, true, false),
        ("RefusedLeaver", false, true, true),
        ("RefusedKeeper", true, false, false),
    ] {
        let player = support::player(name);
        let (menu, logic, tank) = open_refusing(&player, refused_first, clears);
        menu.with(|menu| {
            menu.set_item(0, stack(5, &Item::NETHER_STAR));
            menu.set_item(1, stack(3, &Item::COAL));
            menu.set_item(RESULT, stack(1, &Item::EMERALD));
            menu.set_carried(stack(2, &Item::GOLD_INGOT));
        });
        logic.armed.store(true, Ordering::Relaxed);

        if disconnects {
            finish_within(&player, |player| {
                support::RUNTIME.block_on(player.remove(true));
            });
        } else {
            finish_within(&player, |player| player.close_handled_screen());
        }
        // Neither a click nor a second close gives anything again.
        click(&player, menu.sync_id(), 0, 0, SlotActionType::Pickup);
        click(&player, menu.sync_id(), 0, 0, SlotActionType::QuickMove);
        finish_within(&player, |player| player.close_handled_screen());

        let held = [
            &Item::NETHER_STAR,
            &Item::COAL,
            &Item::EMERALD,
            &Item::GOLD_INGOT,
            &Item::DIAMOND,
        ]
        .map(|item| player_count(&player, item));
        let left = menu.with(|menu| [0, 1, RESULT].map(|slot| menu.get_item(slot).item_count));
        if clears {
            assert_eq!(held, [5, 3, 0, 2, 0], "{name}");
            assert_eq!(left, [0, 0, 1], "{name}");
        } else {
            assert_eq!(held, [0, 0, 0, 2, 0], "{name}");
            assert_eq!(left, [5, 3, 1], "{name}");
        }
        assert_eq!(tank.get_amount_as_long(0), 0, "{name}");
        // The fill, then the close. `slots_changed` runs no second time for the close.
        let expected: &[&str] = if refused_first {
            &["changed", "removed"]
        } else {
            &["changed", "removed", "changed"]
        };
        assert_eq!(entries(&logic.log), expected, "{name}");
    }
}

/// A menu of a mod has no block position, so nothing unpacked its container before the first sync,
/// which runs under the lock of the new menu.
#[test]
fn a_menu_over_a_packed_barrel_rolls_before_the_menu_is_locked() {
    let _serial = support::serial();
    let player = support::player("LootViewer");
    let world = support::world();
    let pos = BlockPos::new(70 * 16, 150, 0);
    let chunk = pos.chunk_position();
    let mut loading = world.level.chunk_loading.lock().unwrap();
    loading.add_force_ticket(chunk);
    loading.send_change();
    drop(loading);
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !world.level.is_chunk_loaded(&chunk) {
        assert!(Instant::now() < deadline, "the chunk of {pos} did not load");
        std::thread::sleep(Duration::from_millis(10));
    }
    world.set_block_state(&pos, Block::BARREL.default_state.id, BlockFlags::empty());
    let barrel = world.get_block_entity(&pos).unwrap();
    barrel
        .container_loot()
        .unwrap()
        .set("minecraft:chests/jungle_temple_dispenser".to_string(), 42);
    let under_menu: Arc<Mutex<Vec<bool>>> = Arc::default();
    let seen = under_menu.clone();
    support::server()
        .plugin_manager
        .register::<LootGenerateEvent, _>(
            Arc::new(Blocking(
                move |_: &mut LootGenerateEvent| {
                    seen.lock().unwrap().push(MenuScope::is_entered());
                },
                PhantomData,
            )),
            EventPriority::Normal,
            true,
        );
    let inventory = barrel.clone().get_inventory().unwrap();
    let definition = MenuDefinition::vanilla(
        WindowType::Generic9x3,
        title(),
        SlotSource::Container(inventory),
    )
    .unwrap();

    open_menu(&player, definition, Arc::new(VanillaMenuLogic)).unwrap();

    assert!(!barrel.has_loot_table());
    assert_eq!(*under_menu.lock().unwrap(), [false]);
}
