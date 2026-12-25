//! Counts the items over the menu paths: a click, a close or a second player in the same tick never
//! makes a second copy and never loses one.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

use std::{
    any::Any,
    sync::{Arc, Mutex},
};

use pumpkin_data::{
    data_component_impl::{BundleContentsImpl, MapIdImpl},
    dynamic::ContentIds,
    item::Item,
    item_stack::ItemStack,
    screen::WindowType,
};
use pumpkin_inventory::{
    anvil::AnvilScreenHandler,
    build_equipment_slots,
    cartography_table_screen_handler::CartographyTableScreenHandler,
    crafting::crafting_screen_handler::CraftingTableScreenHandler,
    enchanting::enchanting_screen_handler::EnchantingTableScreenHandler,
    entity_equipment::EntityEquipment,
    generic_container_screen_handler::{create_generic_9x3, create_hopper},
    grindstone_screen_handler::GrindstoneScreenHandler,
    inventory::{Clearable, Inventory, SimpleInventory},
    loom_screen_handler::LoomScreenHandler,
    player::{player_inventory::PlayerInventory, player_screen_handler::PlayerScreenHandler},
    screen_handler::{InventoryPlayer, ScreenHandler},
    smithing_table_screen_handler::SmithingTableScreenHandler,
    stonecutter_screen_handler::StonecutterScreenHandler,
};
use pumpkin_protocol::java::{
    client::play::{
        CSetContainerContent, CSetContainerProperty, CSetContainerSlot, CSetCursorItem,
        CSetPlayerInventory, CSetSelectedSlot,
    },
    server::play::SlotActionType,
};

struct TestPlayer {
    inventory: Arc<PlayerInventory>,
    drops: Mutex<Vec<ItemStack>>,
}

impl TestPlayer {
    fn new() -> Self {
        Self {
            inventory: Arc::new(PlayerInventory::new(
                Arc::new(Mutex::new(EntityEquipment::new())),
                Arc::new(build_equipment_slots()),
            )),
            drops: Mutex::new(Vec::new()),
        }
    }
}

impl InventoryPlayer for TestPlayer {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn drop_item(&self, item: ItemStack, _retain_ownership: bool) {
        self.drops.lock().unwrap().push(item);
    }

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
        30
    }

    fn add_experience_levels(&self, _levels: i32) {}

    fn enchantment_seed(&self) -> i32 {
        30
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
    }

    fn enqueue_cursor_packet(&self, _packet: &CSetCursorItem) {}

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

/// The items of `stack`, with the content of a bundle.
fn items(stack: &ItemStack) -> u32 {
    if stack.is_empty() {
        return 0;
    }
    let content: u32 = stack
        .get_data_component::<BundleContentsImpl>()
        .map_or(0, |bundle| bundle.items.iter().map(items).sum());
    u32::from(stack.item_count) * (1 + content)
}

/// The items of the player: main slots, equipment, drops.
fn held(player: &TestPlayer) -> u32 {
    let inventory: &dyn Inventory = player.inventory.as_ref();
    let slots: u32 = (0..inventory.size())
        .map(|slot| items(&inventory.get_stack(slot)))
        .sum();
    slots + player.drops.lock().unwrap().iter().map(items).sum::<u32>()
}

fn cursor(menu: &dyn ScreenHandler) -> ItemStack {
    menu.get_behaviour().cursor_stack.lock().unwrap().clone()
}

/// The items of the slots of `menu` that are not slots of the player, and of the cursor.
fn in_menu(menu: &dyn ScreenHandler, player: &TestPlayer) -> u32 {
    let own = Arc::as_ptr(&player.inventory).cast::<()>();
    let slots: u32 = menu
        .get_behaviour()
        .slots
        .iter()
        .filter(|slot| Arc::as_ptr(&slot.get_inventory()).cast::<()>() != own)
        .map(|slot| items(&slot.get_cloned_stack()))
        .sum();
    slots + items(&cursor(menu))
}

fn click(
    menu: &mut dyn ScreenHandler,
    player: &TestPlayer,
    slot: i32,
    button: i32,
    mode: SlotActionType,
) {
    menu.on_slot_click(slot, button, mode, player);
    menu.send_content_updates();
}

/// An inventory that runs an action once, before the first write of an empty stack: the place where
/// another thread can run while a click moves the stack out.
struct GatedInventory {
    inner: SimpleInventory,
    before_clear: Mutex<Option<Box<dyn FnOnce() + Send>>>,
}

impl GatedInventory {
    fn new(size: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: SimpleInventory::new(size),
            before_clear: Mutex::new(None),
        })
    }
}

impl Clearable for GatedInventory {
    fn clear(&self) {
        self.inner.clear();
    }
}

impl Inventory for GatedInventory {
    fn size(&self) -> usize {
        self.inner.size()
    }

    fn is_empty(&self) -> bool {
        self.inner.is_empty()
    }

    fn get_stack(&self, slot: usize) -> ItemStack {
        self.inner.get_stack(slot)
    }

    fn remove_stack(&self, slot: usize) -> ItemStack {
        self.inner.remove_stack(slot)
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        self.inner.remove_stack_specific(slot, amount)
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        if stack.is_empty() {
            let action = self.before_clear.lock().unwrap().take();
            if let Some(action) = action {
                action();
            }
        }
        self.inner.set_stack(slot, stack);
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        self.inner.update_stack(slot, update)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Two players have one chest open and click the same stack in the same tick, each on its thread
/// (`World::tick` runs `process_inbound_packets` with `par_iter`). The second click runs where the
/// first one has the items in the player inventory and the chest slot still has its stack.
fn two_players_take_one_stack(slot: i32, button: i32, mode: SlotActionType) -> u32 {
    let chest = GatedInventory::new(27);
    chest.set_stack(0, ItemStack::new(64, &Item::DIAMOND));
    let first = TestPlayer::new();
    let second = Arc::new(TestPlayer::new());
    let shared: Arc<dyn Inventory> = chest.clone();
    let mut first_menu = create_generic_9x3(1, &first.inventory, shared.clone(), &first);
    let second_menu = Arc::new(Mutex::new(create_generic_9x3(
        1,
        &second.inventory,
        shared,
        second.as_ref(),
    )));
    let (other, other_menu, other_mode) = (second.clone(), second_menu.clone(), mode.clone());
    *chest.before_clear.lock().unwrap() = Some(Box::new(move || {
        let mut menu = other_menu.lock().unwrap();
        click(&mut *menu, &other, slot, button, other_mode);
    }));
    click(&mut first_menu, &first, slot, button, mode);
    let in_chest: u32 = (0..27).map(|slot| items(&chest.get_stack(slot))).sum();
    let cursors = items(&cursor(&first_menu)) + items(&cursor(&*second_menu.lock().unwrap()));
    in_chest + cursors + held(&first) + held(&second)
}

#[test]
fn two_shift_clicks_on_one_chest_slot_give_one_stack() {
    assert_eq!(
        two_players_take_one_stack(0, 0, SlotActionType::QuickMove),
        64
    );
}

#[test]
fn two_number_keys_on_one_chest_slot_give_one_stack() {
    assert_eq!(two_players_take_one_stack(0, 3, SlotActionType::Swap), 64);
}

/// Vanilla `EnchantmentMenu` slot 0 has `getMaxStackSize` 1.
#[test]
fn an_enchanting_table_takes_one_item_of_a_stack() {
    for mode in [SlotActionType::Pickup, SlotActionType::QuickMove] {
        let player = TestPlayer::new();
        let table: Arc<dyn Inventory> = Arc::new(SimpleInventory::new(2));
        let mut menu = EnchantingTableScreenHandler::new(1, &player.inventory, &table, 0, 15);
        let books = ItemStack::new(64, &Item::BOOK);
        let slot = if matches!(mode, SlotActionType::Pickup) {
            *menu.get_behaviour().cursor_stack.lock().unwrap() = books;
            0
        } else {
            player.inventory.set_stack(9, books);
            2
        };
        click(&mut menu, &player, slot, 0, mode);
        assert_eq!(table.get_stack(0).item_count, 1);
        assert_eq!(held(&player) + in_menu(&menu, &player), 64);
    }
}

/// Vanilla `ResultContainer.removeItem` gives the whole stack for each amount.
#[test]
fn a_right_click_on_a_renamed_stack_gives_the_whole_stack() {
    let player = TestPlayer::new();
    let anvil: Arc<dyn Inventory> = Arc::new(SimpleInventory::new(3));
    let mut menu = AnvilScreenHandler::new(1, &player.inventory, anvil.clone());
    anvil.set_stack(0, ItemStack::new(64, &Item::DIAMOND));
    menu.set_item_name("gem", false);
    assert_eq!(anvil.get_stack(2).item_count, 64);
    click(&mut menu, &player, 2, 1, SlotActionType::Pickup);
    assert_eq!(held(&player) + in_menu(&menu, &player), 64);
}

#[test]
fn a_right_click_or_a_drop_key_on_a_cut_stack_gives_the_whole_stack() {
    for (button, mode) in [(1, SlotActionType::Pickup), (0, SlotActionType::Throw)] {
        let player = TestPlayer::new();
        let mut menu = StonecutterScreenHandler::new(1, &player.inventory, ContentIds::Real);
        *menu.get_behaviour().cursor_stack.lock().unwrap() = ItemStack::new(1, &Item::STONE);
        click(&mut menu, &player, 0, 0, SlotActionType::Pickup);
        let recipes = menu.get_available_recipes(&ItemStack::new(1, &Item::STONE));
        let mut made = 0;
        for index in 0..recipes.len() {
            menu.on_button_click(&player, i32::try_from(index).unwrap());
            made = menu.output_inventory.get_stack(0).item_count;
            if made > 1 {
                break;
            }
        }
        assert_eq!(made, 2, "a stone gives two slabs");
        click(&mut menu, &player, 1, button, mode);
        assert_eq!(held(&player) + in_menu(&menu, &player), 2);
    }
}

/// The copy of a map gives two maps.
#[test]
fn a_right_click_on_copied_maps_gives_both() {
    let player = TestPlayer::new();
    let mut menu = CartographyTableScreenHandler::new(1, &player.inventory);
    let mut map = ItemStack::new(1, &Item::FILLED_MAP);
    map.set_data_component(MapIdImpl { id: 7 });
    menu.get_behaviour().slots[0].set_stack(map);
    menu.get_behaviour().slots[1].set_stack(ItemStack::new(1, &Item::MAP));
    menu.slots_changed();
    assert_eq!(menu.output_inventory.get_stack(0).item_count, 2);
    click(&mut menu, &player, 2, 1, SlotActionType::Pickup);
    assert_eq!(held(&player) + in_menu(&menu, &player), 2);
}

/// The close gives the ingredients back. Player A closes a crafting table (or its own screen) and
/// the menu must not offer the result any more.
#[test]
fn a_closed_crafting_menu_has_no_result() {
    let player = TestPlayer::new();
    let mut table = CraftingTableScreenHandler::new(1, &player.inventory, None);
    let mut own = PlayerScreenHandler::new(&player.inventory, None, 0, None);
    let menus: [&mut dyn ScreenHandler; 2] = [&mut table, &mut own];
    for menu in menus {
        menu.get_behaviour().slots[1].set_stack(ItemStack::new(1, &Item::OAK_LOG));
        menu.send_content_updates();
        assert_eq!(
            menu.get_behaviour().slots[0].get_cloned_stack().item_count,
            4
        );
        menu.on_closed(&player);
        assert_eq!(
            menu.get_behaviour().slots[0].get_cloned_stack().item_count,
            0
        );
    }
}

fn describe(stack: &ItemStack) -> String {
    let content: Vec<String> = stack
        .get_data_component::<BundleContentsImpl>()
        .map(|bundle| bundle.items.iter().map(describe).collect())
        .unwrap_or_default();
    format!(
        "{} {} {content:?}",
        stack.item_count, stack.item.registry_key
    )
}

/// A bundle with 40 diamonds.
fn full_bundle() -> ItemStack {
    let mut bundle = ItemStack::new(1, &Item::BUNDLE);
    bundle.set_data_component(BundleContentsImpl::new(vec![ItemStack::new(
        40,
        &Item::DIAMOND,
    )]));
    bundle
}

/// The clicks of a vanilla client: a right click outside the window drops the bundle, a right
/// click on an empty slot follows. A vanilla stack with the count 0 has no components.
#[test]
fn a_bundle_dropped_from_the_cursor_leaves_no_content() {
    let player = TestPlayer::new();
    let mut menu = PlayerScreenHandler::new(&player.inventory, None, 0, None);
    *menu.get_behaviour().cursor_stack.lock().unwrap() = full_bundle();
    click(&mut menu, &player, -999, 1, SlotActionType::Pickup);
    assert_eq!(held(&player), 41, "the bundle lies on the ground");
    click(&mut menu, &player, 9, 1, SlotActionType::Pickup);
    assert_eq!(held(&player) + in_menu(&menu, &player), 41);
}

/// A hopper takes the bundle out of the chest with `update_stack`, a copper golem with
/// `remove_stack_specific`. A right click on the slot that is empty for the client follows.
#[test]
fn a_bundle_that_left_a_chest_slot_leaves_no_content() {
    for hopper in [true, false] {
        let player = TestPlayer::new();
        let chest: Arc<dyn Inventory> = Arc::new(SimpleInventory::new(27));
        let mut menu = create_generic_9x3(1, &player.inventory, chest.clone(), &player);
        chest.set_stack(0, full_bundle());
        let mut taken = ItemStack::EMPTY.clone();
        if hopper {
            chest.update_stack(0, &mut |stack| {
                taken = stack.split(1);
                true
            });
        } else {
            taken = chest.remove_stack_specific(0, 1);
        }
        click(&mut menu, &player, 0, 1, SlotActionType::Pickup);
        let total = items(&taken) + held(&player) + in_menu(&menu, &player);
        assert_eq!(total, 41, "hopper {hopper}");
    }
}

/// Removes the stacks with the count 0 that still have an item.
fn clear_spent_stacks(menu: &dyn ScreenHandler) {
    let spent = |stack: &ItemStack| stack.item_count == 0 && stack.item.id != Item::AIR.id;
    let behaviour = menu.get_behaviour();
    let mut cursor = behaviour.cursor_stack.lock().unwrap();
    if spent(&cursor) {
        *cursor = ItemStack::EMPTY.clone();
    }
    for slot in &behaviour.slots {
        if spent(&slot.get_cloned_stack()) {
            slot.get_inventory()
                .set_stack(slot.get_index(), ItemStack::EMPTY.clone());
        }
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Bundles {
    None,
    Some,
    /// With [`clear_spent_stacks`] after each click: finds the faults that do not come from them.
    SomeWithoutSpentStacks,
}

struct Random(u64);

impl Random {
    fn below(&mut self, bound: usize) -> usize {
        self.0 ^= self.0 << 13;
        self.0 ^= self.0 >> 7;
        self.0 ^= self.0 << 17;
        usize::try_from(self.0 % bound as u64).unwrap()
    }
}

/// Sends clicks of every type, with drags that end, drags that do not and clicks outside.
fn random_clicks(
    name: &str,
    seed: u64,
    bundles: Bundles,
    menu: &mut dyn ScreenHandler,
    player: &TestPlayer,
) {
    let mut random = Random(seed * 7919 + 1);
    let slots = menu.get_behaviour().slots.len();
    for slot in 0..PlayerInventory::MAIN_SIZE {
        // Items that no recipe takes alone or with one another.
        let stack = match random.below(6) {
            0 => ItemStack::new(1 + u8::try_from(random.below(64)).unwrap(), &Item::FEATHER),
            1 => ItemStack::new(
                1 + u8::try_from(random.below(16)).unwrap(),
                &Item::ENDER_PEARL,
            ),
            2 if bundles != Bundles::None => ItemStack::new(1, &Item::BUNDLE),
            3 => ItemStack::new(64, &Item::FEATHER),
            _ => continue,
        };
        player.inventory.set_stack(slot, stack);
    }
    let total = held(player) + in_menu(menu, player);
    let mut log = Vec::new();
    for _ in 0..400 {
        let slot = i32::try_from(random.below(slots)).unwrap();
        let mut clicks = Vec::new();
        match random.below(9) {
            0 | 1 => clicks.push((slot, random.below(2), SlotActionType::Pickup)),
            2 => clicks.push((slot, random.below(2), SlotActionType::QuickMove)),
            3 => {
                let key = [0, 1, 2, 3, 4, 5, 6, 7, 8, 40][random.below(10)];
                clicks.push((slot, key, SlotActionType::Swap));
            }
            4 => clicks.push((slot, random.below(2), SlotActionType::Throw)),
            5 => clicks.push((slot, random.below(2), SlotActionType::PickupAll)),
            6 => clicks.push((slot, 2, SlotActionType::Clone)),
            7 => {
                let kind = random.below(3) << 2;
                clicks.push((-999, kind, SlotActionType::QuickCraft));
                for _ in 0..random.below(5) {
                    let over = i32::try_from(random.below(slots)).unwrap();
                    clicks.push((over, kind | 1, SlotActionType::QuickCraft));
                }
                if random.below(4) > 0 {
                    clicks.push((-999, kind | 2, SlotActionType::QuickCraft));
                }
            }
            _ if random.below(8) == 0 => {
                clicks.push((-999, random.below(2), SlotActionType::Pickup));
            }
            _ => {}
        }
        for (slot, button, mode) in clicks {
            let state = |menu: &dyn ScreenHandler| {
                let clicked = usize::try_from(slot).map_or_else(
                    |_| String::new(),
                    |slot| describe(&menu.get_behaviour().slots[slot].get_cloned_stack()),
                );
                format!("slot {clicked}, cursor {}", describe(&cursor(menu)))
            };
            let before = state(menu);
            log.push(format!("{slot} {button} {mode:?}"));
            click(menu, player, slot, i32::try_from(button).unwrap(), mode);
            if bundles == Bundles::SomeWithoutSpentStacks {
                clear_spent_stacks(menu);
            }
            let now = held(player) + in_menu(menu, player);
            assert_eq!(
                now,
                total,
                "{name}, seed {seed}, after {:?}: before {before}; after {}",
                &log[log.len().saturating_sub(3)..],
                state(menu)
            );
        }
    }
    menu.on_closed(player);
    let after = held(player) + in_menu(menu, player);
    assert_eq!(after, total, "{name}, seed {seed}, after the close");
}

#[test]
fn random_clicks_keep_the_number_of_items() {
    random_clicks_in_every_menu(Bundles::None);
}

#[test]
fn random_clicks_with_bundles_keep_the_number_of_items() {
    random_clicks_in_every_menu(Bundles::Some);
}

#[test]
fn random_clicks_without_spent_stacks_keep_the_number_of_items() {
    random_clicks_in_every_menu(Bundles::SomeWithoutSpentStacks);
}

fn random_clicks_in_every_menu(bundles: Bundles) {
    type Menu = Box<dyn ScreenHandler>;
    type Build = fn(&TestPlayer) -> Menu;
    fn simple(size: usize) -> Arc<dyn Inventory> {
        Arc::new(SimpleInventory::new(size))
    }
    let menus: [(&str, Build); 11] = [
        ("chest", |p| {
            Box::new(create_generic_9x3(1, &p.inventory, simple(27), p))
        }),
        ("hopper", |p| {
            Box::new(create_hopper(1, &p.inventory, simple(5), p))
        }),
        ("inventory", |p| {
            Box::new(PlayerScreenHandler::new(&p.inventory, None, 0, None))
        }),
        ("crafting table", |p| {
            Box::new(CraftingTableScreenHandler::new(1, &p.inventory, None))
        }),
        ("anvil", |p| {
            Box::new(AnvilScreenHandler::new(1, &p.inventory, simple(3)))
        }),
        ("grindstone", |p| {
            Box::new(GrindstoneScreenHandler::new(1, &p.inventory, simple(3)))
        }),
        ("stonecutter", |p| {
            Box::new(StonecutterScreenHandler::new(
                1,
                &p.inventory,
                ContentIds::Real,
            ))
        }),
        ("loom", |p| {
            Box::new(LoomScreenHandler::new(1, &p.inventory))
        }),
        ("smithing table", |p| {
            Box::new(SmithingTableScreenHandler::new(1, &p.inventory, None))
        }),
        ("cartography table", |p| {
            Box::new(CartographyTableScreenHandler::new(1, &p.inventory))
        }),
        ("enchanting table", |p| {
            Box::new(EnchantingTableScreenHandler::new(
                1,
                &p.inventory,
                &simple(2),
                0,
                15,
            ))
        }),
    ];
    let mut failures = Vec::new();
    for (name, build) in menus {
        for seed in 1..=60 {
            let run = std::panic::catch_unwind(|| {
                let player = TestPlayer::new();
                let mut menu = build(&player);
                random_clicks(name, seed, bundles, menu.as_mut(), &player);
            });
            if let Err(error) = run {
                let text = error
                    .downcast_ref::<String>()
                    .cloned()
                    .unwrap_or_else(|| "a panic without text".to_owned());
                failures.push(text);
                break;
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
