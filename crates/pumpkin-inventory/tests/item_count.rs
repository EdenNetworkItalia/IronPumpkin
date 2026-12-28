//! Counts the items over the menu paths: a click, a close or a second player in the same tick never
//! makes a second copy and never loses one.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

use std::{
    any::Any,
    borrow::Cow,
    sync::{
        Arc, Mutex,
        atomic::{AtomicU32, Ordering},
    },
};

use pumpkin_data::{
    Enchantment,
    data_component_impl::{BundleContentsImpl, MapIdImpl},
    dynamic::ContentIds,
    item::Item,
    item_stack::ItemStack,
    screen::WindowType,
    tag::{self, Taggable},
};
use pumpkin_inventory::{
    anvil::AnvilScreenHandler,
    beacon_screen_handler::{BeaconAccess, create_beacon_handler},
    brewing::brewing_screen_handler::BrewingScreenHandler,
    build_equipment_slots,
    cartography_table_screen_handler::CartographyTableScreenHandler,
    crafter_screen_handler::CrafterScreenHandler,
    crafting::{
        crafting_inventory::CraftingInventory, crafting_screen_handler::CraftingTableScreenHandler,
    },
    enchanting::enchanting_screen_handler::EnchantingTableScreenHandler,
    entity_equipment::EntityEquipment,
    furnace_like::furnace_like_screen_handler::FurnaceLikeScreenHandler,
    generic_container_screen_handler::{create_generic_3x3, create_generic_9x3, create_hopper},
    grindstone_screen_handler::GrindstoneScreenHandler,
    inventory::{Clearable, Inventory, SimpleInventory},
    loom_screen_handler::LoomScreenHandler,
    merchant::merchant_screen_handler::MerchantScreenHandler,
    player::{player_inventory::PlayerInventory, player_screen_handler::PlayerScreenHandler},
    screen_handler::{InventoryPlayer, ScreenHandler, offer_or_drop_stack},
    smithing_table_screen_handler::SmithingTableScreenHandler,
    stonecutter_screen_handler::StonecutterScreenHandler,
    window_property::{ExperienceContainer, PropertyDelegate},
};
use pumpkin_nbt::snbt::parse_snbt;
use pumpkin_protocol::{
    codec::item_stack_seralizer::ItemStackSerializer,
    java::{
        client::play::{
            CSetContainerContent, CSetContainerProperty, CSetContainerSlot, CSetCursorItem,
            CSetPlayerInventory, CSetSelectedSlot, MerchantOffer,
        },
        server::play::SlotActionType,
    },
};

struct TestPlayer {
    inventory: Arc<PlayerInventory>,
    drops: Mutex<Vec<ItemStack>>,
    creative: bool,
    /// The calls of `Item.onCraftedBy`, which gives a crafted map its data.
    crafted: AtomicU32,
}

impl TestPlayer {
    fn new() -> Self {
        Self {
            inventory: Arc::new(PlayerInventory::new(
                Arc::new(Mutex::new(EntityEquipment::new())),
                Arc::new(build_equipment_slots()),
            )),
            drops: Mutex::new(Vec::new()),
            creative: false,
            crafted: AtomicU32::new(0),
        }
    }
}

impl InventoryPlayer for TestPlayer {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn on_crafted_post_process(&self, _stack: &mut ItemStack) {
        self.crafted.fetch_add(1, Ordering::Relaxed);
    }

    fn drop_item(&self, item: ItemStack, _retain_ownership: bool) {
        self.drops.lock().unwrap().push(item);
    }

    fn get_inventory(&self) -> Arc<PlayerInventory> {
        self.inventory.clone()
    }

    fn has_infinite_materials(&self) -> bool {
        self.creative
    }

    fn is_creative(&self) -> bool {
        self.creative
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

fn set_cursor(menu: &dyn ScreenHandler, stack: ItemStack) {
    *menu.get_behaviour().cursor_stack.lock().unwrap() = stack;
}

type Action = Box<dyn FnOnce() + Send>;

/// Where another thread runs.
#[derive(Clone, Copy, Debug)]
enum When {
    /// Between the read of the clicked stack and the first change of the container.
    Before,
    /// Right after the first change.
    After,
}

/// A container that runs an action of another thread at its next change.
struct GatedInventory {
    inner: SimpleInventory,
    gate: Mutex<Option<(When, Action)>>,
}

impl GatedInventory {
    fn new(size: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: SimpleInventory::new(size),
            gate: Mutex::new(None),
        })
    }

    fn change<R>(&self, change: impl FnOnce() -> R) -> R {
        let gate = self.gate.lock().unwrap().take();
        let after = match gate {
            Some((When::Before, action)) => {
                action();
                None
            }
            Some((When::After, action)) => Some(action),
            None => None,
        };
        let result = change();
        if let Some(action) = after {
            action();
        }
        result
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
        self.change(|| self.inner.remove_stack(slot))
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        self.change(|| self.inner.remove_stack_specific(slot, amount))
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        self.change(|| self.inner.set_stack(slot, stack));
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        self.change(|| self.inner.update_stack(slot, update))
    }

    /// As a shulker box.
    fn is_valid_slot_for(&self, _slot: usize, stack: &ItemStack) -> bool {
        !stack.item.has_tag(&tag::Item::MINECRAFT_SHULKER_BOXES)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// A command, a plugin task or a second player changes the clicked chest slot in the middle of each
/// type of click.
#[test]
#[expect(clippy::too_many_lines, reason = "one table over all types of click")]
fn a_change_of_another_thread_during_a_click_makes_no_copy() {
    use SlotActionType::{Pickup, PickupAll, QuickCraft, QuickMove, Swap, Throw};
    type Clicks = Vec<(i32, i32, SlotActionType)>;

    let diamonds = |count| ItemStack::new(count, &Item::DIAMOND);
    let feathers = |count| ItemStack::new(count, &Item::FEATHER);
    let none = || ItemStack::EMPTY.clone();
    // The name, the cursor, hotbar slot 3, the first slot of the main inventory, the clicks.
    let cases: Vec<(&str, ItemStack, ItemStack, ItemStack, Clicks)> = vec![
        (
            "shift click",
            none(),
            none(),
            none(),
            vec![(0, 0, QuickMove)],
        ),
        ("number key", none(), none(), none(), vec![(0, 3, Swap)]),
        (
            "number key on a stack",
            none(),
            feathers(5),
            none(),
            vec![(0, 3, Swap)],
        ),
        ("left click", none(), none(), none(), vec![(0, 0, Pickup)]),
        ("right click", none(), none(), none(), vec![(0, 1, Pickup)]),
        (
            "swap with the cursor",
            feathers(5),
            none(),
            none(),
            vec![(0, 0, Pickup)],
        ),
        (
            "add to the stack",
            diamonds(5),
            none(),
            none(),
            vec![(0, 0, Pickup)],
        ),
        (
            "double click",
            diamonds(1),
            none(),
            none(),
            vec![(5, 0, PickupAll)],
        ),
        ("drop key", none(), none(), none(), vec![(0, 1, Throw)]),
        (
            "bundle on the stack",
            full_bundle(),
            none(),
            none(),
            vec![(0, 0, Pickup)],
        ),
        (
            "shift click into the chest",
            none(),
            none(),
            diamonds(40),
            vec![(27, 0, QuickMove)],
        ),
        (
            "drag",
            diamonds(10),
            none(),
            none(),
            vec![
                (-999, 0, QuickCraft),
                (0, 1, QuickCraft),
                (1, 1, QuickCraft),
                (-999, 2, QuickCraft),
            ],
        ),
    ];
    // What the other player does: takes the stack, adds to it, puts another one there.
    let others = [(0, 0, QuickMove), (28, 0, QuickMove), (0, 0, Swap)];
    for (name, cursor_stack, hotbar, main, clicks) in cases {
        for (slot, button, mode) in &others {
            for when in [When::Before, When::After] {
                let chest = GatedInventory::new(27);
                chest.set_stack(0, diamonds(32));
                let first = TestPlayer::new();
                first.inventory.set_stack(3, hotbar.clone());
                first.inventory.set_stack(9, main.clone());
                let second = Arc::new(TestPlayer::new());
                second.inventory.set_stack(0, feathers(7));
                second.inventory.set_stack(10, diamonds(20));
                let shared: Arc<dyn Inventory> = chest.clone();
                let mut menu = create_generic_9x3(1, &first.inventory, shared.clone(), &first);
                set_cursor(&menu, cursor_stack.clone());
                let other_menu = Arc::new(Mutex::new(create_generic_9x3(
                    1,
                    &second.inventory,
                    shared,
                    second.as_ref(),
                )));
                let total = || {
                    let chest: u32 = (0..27).map(|slot| items(&chest.get_stack(slot))).sum();
                    chest + held(&first) + held(&second)
                };
                let before = total() + items(&cursor(&menu));
                let (player, other, slot, button, mode) = (
                    second.clone(),
                    other_menu.clone(),
                    *slot,
                    *button,
                    mode.clone(),
                );
                *chest.gate.lock().unwrap() = Some((
                    when,
                    Box::new(move || {
                        click(&mut *other.lock().unwrap(), &player, slot, button, mode);
                    }),
                ));
                for (slot, button, mode) in &clicks {
                    click(&mut menu, &first, *slot, *button, mode.clone());
                }
                let after = total() + items(&cursor(&menu));
                let after = after + items(&cursor(&*other_menu.lock().unwrap()));
                assert_eq!(after, before, "{name}, the other clicks {slot} {when:?}");
                assert!(
                    chest.gate.lock().unwrap().is_none(),
                    "{name} changed the chest"
                );
            }
        }
    }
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
            set_cursor(&menu, books);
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

/// A menu that shows a result. One take uses all of its inputs up.
struct Offer {
    name: &'static str,
    menu: Box<dyn ScreenHandler>,
    result: usize,
    inputs: std::ops::Range<usize>,
    count: u8,
}

impl Offer {
    fn result(&self) -> ItemStack {
        self.menu.get_behaviour().slots[self.result].get_cloned_stack()
    }
}

fn fill(menu: &dyn ScreenHandler, inputs: &[(usize, ItemStack)]) {
    for (slot, stack) in inputs {
        menu.get_behaviour().slots[*slot].set_stack(stack.clone());
    }
}

/// Each menu with a result slot, with inputs for one result.
fn offers(player: &TestPlayer) -> Vec<Offer> {
    let one = |item| ItemStack::new(1, item);
    let simple = |size| -> Arc<dyn Inventory> { Arc::new(SimpleInventory::new(size)) };
    let inventory = &player.inventory;
    let mut offers = Vec::new();
    let mut offer = |name, menu: Box<dyn ScreenHandler>, result, inputs, count| {
        let offer = Offer {
            name,
            menu,
            result,
            inputs,
            count,
        };
        assert_eq!(offer.result().item_count, count, "{name} shows its result");
        offers.push(offer);
    };

    let mut menu = CraftingTableScreenHandler::new(1, inventory, None);
    fill(&menu, &[(1, one(&Item::OAK_LOG))]);
    menu.send_content_updates();
    offer("crafting table", Box::new(menu), 0, 1..10, 4);

    let mut menu = PlayerScreenHandler::new(inventory, None, 0, None);
    fill(&menu, &[(1, one(&Item::OAK_LOG))]);
    menu.send_content_updates();
    offer("inventory", Box::new(menu), 0, 1..5, 4);

    let mut menu = AnvilScreenHandler::new(1, inventory, simple(3));
    fill(&menu, &[(0, ItemStack::new(64, &Item::DIAMOND))]);
    menu.set_item_name("gem", false);
    offer("anvil", Box::new(menu), 2, 0..2, 64);

    let mut menu = GrindstoneScreenHandler::new(1, inventory, simple(3));
    let mut sword = one(&Item::DIAMOND_SWORD);
    sword.enchant(&Enchantment::UNBREAKING, 1);
    fill(&menu, &[(0, sword)]);
    menu.create_result();
    offer("grindstone", Box::new(menu), 2, 0..2, 1);

    let mut menu = StonecutterScreenHandler::new(1, inventory, ContentIds::Real);
    set_cursor(&menu, one(&Item::STONE));
    click(&mut menu, player, 0, 0, SlotActionType::Pickup);
    let slabs = (0..menu.get_available_recipes(&one(&Item::STONE)).len()).find(|&index| {
        menu.on_button_click(player, i32::try_from(index).unwrap());
        menu.output_inventory.get_stack(0).item_count == 2
    });
    assert!(slabs.is_some(), "a stone gives two slabs");
    offer("stonecutter", Box::new(menu), 1, 0..1, 2);

    let mut menu = LoomScreenHandler::new(1, inventory);
    fill(
        &menu,
        &[(0, one(&Item::WHITE_BANNER)), (1, one(&Item::RED_DYE))],
    );
    menu.slots_changed();
    menu.on_button_click(player, 0);
    offer("loom", Box::new(menu), 3, 0..3, 1);

    let menu = SmithingTableScreenHandler::new(1, inventory, None);
    let template = one(&Item::NETHERITE_UPGRADE_SMITHING_TEMPLATE);
    let (sword, ingot) = (one(&Item::DIAMOND_SWORD), one(&Item::NETHERITE_INGOT));
    fill(&menu, &[(0, template), (1, sword), (2, ingot)]);
    menu.update_output();
    offer("smithing table", Box::new(menu), 3, 0..3, 1);

    let mut menu = CartographyTableScreenHandler::new(1, inventory);
    let mut map = one(&Item::FILLED_MAP);
    map.set_data_component(MapIdImpl { id: 7 });
    fill(&menu, &[(0, map), (1, one(&Item::MAP))]);
    menu.slots_changed();
    offer("cartography table", Box::new(menu), 2, 0..2, 2);

    let trade = MerchantOffer {
        base_cost_a: ItemStackSerializer(Cow::Owned(ItemStack::new(9, &Item::EMERALD))),
        output: ItemStackSerializer(Cow::Owned(one(&Item::BOOKSHELF))),
        cost_b: None,
        reward_exp: true,
        uses: 0,
        max_uses: 12,
        xp: 2,
        special_price: 0,
        price_multiplier: 0.05,
        demand: 0,
    };
    let mut menu = MerchantScreenHandler::new(1, inventory, simple(3), vec![trade]);
    fill(&menu, &[(0, ItemStack::new(9, &Item::EMERALD))]);
    menu.update_result_slot();
    offer("merchant", Box::new(menu), 2, 0..2, 1);
    offers
}

const NUMBER_OF_OFFERS: usize = 9;

/// `AbstractContainerMenu.doClick`: the drop key with Control drops each result that the inputs give.
#[test]
fn the_drop_key_with_control_drops_every_result() {
    let mut tested = 0;
    for index in 0..NUMBER_OF_OFFERS {
        let player = TestPlayer::new();
        let mut offer = offers(&player).swap_remove(index);
        if ["anvil", "grindstone", "smithing table", "merchant"].contains(&offer.name) {
            // Their inputs give one result, or do not stack.
            continue;
        }
        for slot in offer.inputs.clone() {
            let slot = &offer.menu.get_behaviour().slots[slot];
            let inventory = slot.get_inventory();
            let one = inventory.get_stack(slot.get_index());
            inventory.set_stack(slot.get_index(), one.copy_with_count(3 * one.item_count));
        }
        let slot = i32::try_from(offer.result).unwrap();
        click(offer.menu.as_mut(), &player, slot, 1, SlotActionType::Throw);
        let rest = in_menu(offer.menu.as_ref(), &player);
        let expected = (3 * u32::from(offer.count), 0);
        assert_eq!((held(&player), rest), expected, "{}", offer.name);
        tested += 1;
    }
    assert_eq!(tested, 5);
}

/// Vanilla `CartographyTableMenu` calls `onCraftedBy` for each way to take the map.
#[test]
fn each_click_on_a_new_map_finishes_it() {
    for (button, mode) in [
        (0, SlotActionType::Pickup),
        (0, SlotActionType::QuickMove),
        (0, SlotActionType::Throw),
        (3, SlotActionType::Swap),
    ] {
        let player = TestPlayer::new();
        let mut offer = offers(&player)
            .into_iter()
            .find(|offer| offer.name == "cartography table")
            .unwrap();
        let slot = i32::try_from(offer.result).unwrap();
        player.crafted.store(0, Ordering::Relaxed);
        click(offer.menu.as_mut(), &player, slot, button, mode.clone());
        assert_eq!(player.crafted.load(Ordering::Relaxed), 1, "{mode:?}");
    }
}

/// Vanilla `ResultContainer.removeItem` gives the whole stack for each amount.
#[test]
fn each_click_on_a_result_gives_the_whole_result_once() {
    let clicks = [
        (0, SlotActionType::Pickup),
        (1, SlotActionType::Pickup),
        (0, SlotActionType::QuickMove),
        (0, SlotActionType::Throw),
        (1, SlotActionType::Throw),
        (3, SlotActionType::Swap),
    ];
    for (button, mode) in clicks {
        for index in 0..NUMBER_OF_OFFERS {
            let player = TestPlayer::new();
            let mut offer = offers(&player).swap_remove(index);
            let slot = i32::try_from(offer.result).unwrap();
            click(offer.menu.as_mut(), &player, slot, button, mode.clone());
            let taken = held(&player) + items(&cursor(offer.menu.as_ref()));
            let rest = in_menu(offer.menu.as_ref(), &player) - items(&cursor(offer.menu.as_ref()));
            let count = u32::from(offer.count);
            assert_eq!(
                (taken, rest),
                (count, 0),
                "{} {button} {mode:?}",
                offer.name
            );
        }
    }
}

/// The close gives the inputs back. A click that comes after it, for example from the tick thread
/// after the connection ended, does nothing.
#[test]
fn a_closed_menu_has_no_result_and_takes_no_click() {
    for index in 0..NUMBER_OF_OFFERS {
        let player = TestPlayer::new();
        let mut offer = offers(&player).swap_remove(index);
        let name = offer.name;
        let menu = offer.menu.as_mut();
        for stack in menu.on_closed(&player) {
            offer_or_drop_stack(&player, stack);
        }
        let main = || -> Vec<ItemStack> {
            (0..PlayerInventory::MAIN_SIZE)
                .map(|slot| player.inventory.get_stack(slot))
                .collect()
        };
        let (before, total) = (main(), held(&player));
        assert_eq!(in_menu(menu, &player), 0, "{name} keeps nothing");
        let slots = i32::try_from(menu.get_behaviour().slots.len()).unwrap();
        for slot in 0..slots {
            for (button, mode) in [
                (0, SlotActionType::Pickup),
                (0, SlotActionType::QuickMove),
                (8, SlotActionType::Swap),
            ] {
                click(menu, &player, slot, button, mode);
                let now = held(&player) + in_menu(menu, &player);
                assert_eq!(now, total, "{name}, slot {slot}");
            }
        }
        // The player has its own screen open again after the close.
        if name != "inventory" {
            let same = main()
                .iter()
                .zip(&before)
                .all(|(after, before)| after.are_equal(before));
            assert!(same, "{name} moved items after the close");
        }
    }
}

/// A plugin takes the inputs out of the menu, so the result that the menu still shows is not true.
#[test]
fn a_result_without_its_inputs_gives_nothing() {
    for mode in [SlotActionType::Pickup, SlotActionType::QuickMove] {
        for index in 0..NUMBER_OF_OFFERS {
            let player = TestPlayer::new();
            let mut offer = offers(&player).swap_remove(index);
            for slot in offer.inputs.clone() {
                let slot = &offer.menu.get_behaviour().slots[slot];
                slot.get_inventory().remove_stack(slot.get_index());
            }
            let slot = i32::try_from(offer.result).unwrap();
            click(offer.menu.as_mut(), &player, slot, 0, mode.clone());
            let total = held(&player) + in_menu(offer.menu.as_ref(), &player);
            assert_eq!(total, 0, "{} {mode:?}", offer.name);
        }
    }
}

struct Properties;

impl PropertyDelegate for Properties {
    fn get_property(&self, _index: i32) -> i32 {
        0
    }

    fn set_property(&self, _index: i32, _value: i32) {}

    fn get_properties_size(&self) -> i32 {
        10
    }
}

impl ExperienceContainer for Properties {
    fn extract_experience(&self) -> i32 {
        0
    }
}

impl BeaconAccess for Properties {
    fn still_valid(&self, _player: &dyn InventoryPlayer) -> bool {
        true
    }

    fn select_effects(
        &self,
        _player: &dyn InventoryPlayer,
        _primary: Option<i32>,
        _secondary: Option<i32>,
    ) -> bool {
        false
    }
}

/// The limit and the rule of each slot (`getMaxStackSize` and `mayPlace` of the vanilla menus).
#[test]
#[expect(clippy::too_many_lines, reason = "one table over all menus")]
fn the_slots_take_what_the_vanilla_slots_take() {
    // The slots, the number of items in a full slot, one item it takes, items it refuses.
    type Rule = (
        std::ops::Range<usize>,
        u8,
        Option<&'static Item>,
        &'static [&'static Item],
    );
    const ANY: &[&Item] = &[];
    const DIRT: &[&Item] = &[&Item::DIRT];
    const NOTHING: &[&Item] = &[&Item::DIRT, &Item::DIAMOND_SWORD, &Item::EMERALD];

    let player = TestPlayer::new();
    let inventory = &player.inventory;
    let simple = |size| -> Arc<dyn Inventory> { Arc::new(SimpleInventory::new(size)) };
    let properties: Arc<dyn PropertyDelegate> = Arc::new(Properties);
    let menus: Vec<(&str, Box<dyn ScreenHandler>, Vec<Rule>)> = vec![
        (
            "chest",
            Box::new(create_generic_9x3(1, inventory, simple(27), &player)),
            vec![(0..27, 64, Some(&Item::DIRT), ANY)],
        ),
        (
            "shulker box",
            Box::new(create_generic_9x3(
                1,
                inventory,
                GatedInventory::new(27),
                &player,
            )),
            vec![(0..27, 64, Some(&Item::DIRT), &[&Item::SHULKER_BOX])],
        ),
        (
            "inventory",
            Box::new(PlayerScreenHandler::new(inventory, None, 0, None)),
            vec![
                (0..1, 0, None, NOTHING),
                (1..5, 64, Some(&Item::DIRT), ANY),
                (5..6, 1, Some(&Item::CARVED_PUMPKIN), DIRT),
                (
                    6..7,
                    1,
                    Some(&Item::DIAMOND_CHESTPLATE),
                    &[&Item::DIAMOND_HELMET],
                ),
                (7..8, 1, Some(&Item::DIAMOND_LEGGINGS), DIRT),
                (8..9, 1, Some(&Item::DIAMOND_BOOTS), DIRT),
                (9..46, 64, Some(&Item::DIRT), ANY),
            ],
        ),
        (
            "crafting table",
            Box::new(CraftingTableScreenHandler::new(1, inventory, None)),
            vec![
                (0..1, 0, None, NOTHING),
                (1..10, 64, Some(&Item::DIRT), ANY),
            ],
        ),
        (
            "crafter",
            Box::new(CrafterScreenHandler::new(
                1,
                inventory,
                Arc::new(CraftingInventory::new(3, 3)),
                properties.clone(),
                None,
                false,
            )),
            vec![
                (0..9, 64, Some(&Item::DIRT), ANY),
                (45..46, 0, None, NOTHING),
            ],
        ),
        (
            "furnace",
            Box::new(FurnaceLikeScreenHandler::new(
                1,
                inventory,
                simple(3),
                &properties,
                Arc::new(Properties),
                WindowType::Furnace,
            )),
            vec![
                (0..1, 64, Some(&Item::DIRT), ANY),
                (1..2, 64, Some(&Item::COAL), DIRT),
                (1..2, 1, Some(&Item::BUCKET), DIRT),
                (2..3, 0, None, NOTHING),
            ],
        ),
        (
            "brewing stand",
            Box::new(BrewingScreenHandler::new(
                1,
                inventory,
                simple(5),
                &properties,
            )),
            vec![
                (0..3, 1, Some(&Item::GLASS_BOTTLE), DIRT),
                (3..4, 64, Some(&Item::NETHER_WART), DIRT),
                (4..5, 64, Some(&Item::BLAZE_POWDER), DIRT),
            ],
        ),
        (
            "beacon",
            Box::new(create_beacon_handler(1, inventory, Arc::new(Properties))),
            vec![(0..1, 1, Some(&Item::EMERALD), DIRT)],
        ),
        (
            "enchanting table",
            Box::new(EnchantingTableScreenHandler::new(
                1,
                inventory,
                &simple(2),
                0,
                15,
            )),
            vec![
                (0..1, 1, Some(&Item::BOOK), ANY),
                (1..2, 64, Some(&Item::LAPIS_LAZULI), DIRT),
            ],
        ),
        (
            "anvil",
            Box::new(AnvilScreenHandler::new(1, inventory, simple(3))),
            vec![(0..2, 64, Some(&Item::DIRT), ANY), (2..3, 0, None, NOTHING)],
        ),
        (
            "grindstone",
            Box::new(GrindstoneScreenHandler::new(1, inventory, simple(3))),
            vec![
                (
                    0..2,
                    1,
                    Some(&Item::DIAMOND_SWORD),
                    &[&Item::DIRT, &Item::BOOK],
                ),
                (2..3, 0, None, NOTHING),
            ],
        ),
        (
            "stonecutter",
            Box::new(StonecutterScreenHandler::new(
                1,
                inventory,
                ContentIds::Real,
            )),
            vec![
                (0..1, 64, Some(&Item::STONE), ANY),
                (1..2, 0, None, NOTHING),
            ],
        ),
        (
            "loom",
            Box::new(LoomScreenHandler::new(1, inventory)),
            vec![
                (0..1, 16, Some(&Item::WHITE_BANNER), DIRT),
                (
                    1..2,
                    64,
                    Some(&Item::RED_DYE),
                    &[&Item::DIRT, &Item::WHITE_BANNER],
                ),
                (2..3, 1, Some(&Item::FLOWER_BANNER_PATTERN), DIRT),
                (3..4, 0, None, NOTHING),
            ],
        ),
        (
            "smithing table",
            Box::new(SmithingTableScreenHandler::new(1, inventory, None)),
            vec![
                (
                    0..1,
                    64,
                    Some(&Item::NETHERITE_UPGRADE_SMITHING_TEMPLATE),
                    DIRT,
                ),
                (1..2, 1, Some(&Item::DIAMOND_SWORD), DIRT),
                (2..3, 64, Some(&Item::NETHERITE_INGOT), DIRT),
                (3..4, 0, None, NOTHING),
            ],
        ),
        (
            "cartography table",
            Box::new(CartographyTableScreenHandler::new(1, inventory)),
            vec![
                // A map without a map id is no map.
                (0..1, 0, None, &[&Item::DIRT, &Item::MAP, &Item::FILLED_MAP]),
                (1..2, 64, Some(&Item::PAPER), DIRT),
                (1..2, 64, Some(&Item::GLASS_PANE), DIRT),
                (2..3, 0, None, NOTHING),
            ],
        ),
        (
            "merchant",
            Box::new(MerchantScreenHandler::new(
                1,
                inventory,
                simple(3),
                Vec::new(),
            )),
            vec![(0..2, 64, Some(&Item::DIRT), ANY), (2..3, 0, None, NOTHING)],
        ),
    ];
    for (name, mut menu, rules) in menus {
        for (slots, limit, takes, refuses) in rules {
            for slot in slots {
                let index = i32::try_from(slot).unwrap();
                let mut put = |item: &'static Item| {
                    let max = ItemStack::new(1, item).get_max_stack_size();
                    set_cursor(menu.as_ref(), ItemStack::new(max, item));
                    menu.internal_on_slot_click(index, 0, SlotActionType::Pickup, &player);
                    let slot = menu.get_behaviour().slots[slot].clone();
                    let count = slot.get_cloned_stack().item_count;
                    let left = cursor(menu.as_ref()).item_count;
                    assert_eq!(count + left, max, "{name}, slot {index}");
                    if count > 0 {
                        slot.get_inventory().remove_stack(slot.get_index());
                    }
                    count
                };
                if let Some(item) = takes {
                    let count = put(item);
                    assert_eq!(count, limit, "{name}, {} in slot {slot}", item.registry_key);
                }
                for item in refuses {
                    assert_eq!(put(item), 0, "{name}, {} in slot {slot}", item.registry_key);
                }
            }
        }
    }
}

/// The container slots of a hopper and a dispenser are not a multiple of nine.
#[test]
fn a_shift_click_moves_into_a_hopper_and_a_dispenser() {
    let player = TestPlayer::new();
    let container: Arc<dyn Inventory> = Arc::new(SimpleInventory::new(9));
    let mut hopper = create_hopper(1, &player.inventory, container.clone(), &player);
    let mut dispenser = create_generic_3x3(1, &player.inventory, container.clone(), &player);
    let menus: [(&mut dyn ScreenHandler, i32); 2] = [(&mut hopper, 5), (&mut dispenser, 9)];
    for (menu, first) in menus {
        for slot in first..first + 36 {
            let source = menu.get_behaviour().slots[usize::try_from(slot).unwrap()].clone();
            source.set_stack(ItemStack::new(64, &Item::DIRT));
            click(menu, &player, slot, 0, SlotActionType::QuickMove);
            assert_eq!(container.get_stack(0).item_count, 64, "from slot {slot}");
            click(menu, &player, 0, 0, SlotActionType::QuickMove);
            assert_eq!(held(&player), 64, "to the player from slot {slot}");
            player.inventory.clear();
        }
    }
}

/// A copy gets nothing of the data that the server cannot read, as with the middle click.
#[test]
fn a_creative_middle_drag_copies_no_raw_part() {
    let player = TestPlayer {
        creative: true,
        ..TestPlayer::new()
    };
    let tag = parse_snbt(r#"{id:"minecraft:stone",count:2,components:{"gone:charge":1}}"#).unwrap();
    let raw = ItemStack::read_item_stack(tag.extract_compound().unwrap()).unwrap();
    let mut menu = PlayerScreenHandler::new(&player.inventory, None, 0, None);
    set_cursor(&menu, raw.clone());
    menu.on_slot_click(-999, 8, SlotActionType::QuickCraft, &player);
    for slot in 9..14 {
        menu.on_slot_click(slot, 9, SlotActionType::QuickCraft, &player);
    }
    menu.on_slot_click(-999, 10, SlotActionType::QuickCraft, &player);
    let stacks: Vec<ItemStack> = (9..14)
        .map(|slot| player.inventory.get_stack(slot))
        .collect();
    assert!(
        stacks[0].are_equal(&raw),
        "one slot gets the stack of the cursor"
    );
    for copy in &stacks[1..] {
        assert!(copy.are_equal(&ItemStack::new(64, &Item::STONE)));
    }
    assert!(cursor(&menu).is_empty());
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
    set_cursor(&menu, full_bundle());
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
    bundles: bool,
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
            2 if bundles => ItemStack::new(1, &Item::BUNDLE),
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
    for stack in menu.on_closed(player) {
        offer_or_drop_stack(player, stack);
    }
    let after = held(player) + in_menu(menu, player);
    assert_eq!(after, total, "{name}, seed {seed}, after the close");
}

#[test]
fn random_clicks_keep_the_number_of_items() {
    random_clicks_in_every_menu(false);
}

#[test]
fn random_clicks_with_bundles_keep_the_number_of_items() {
    random_clicks_in_every_menu(true);
}

fn random_clicks_in_every_menu(bundles: bool) {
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

/// A container that runs an action of another thread before its change number `nth`, counted from
/// zero. [`GatedInventory`] reaches only the first change.
struct NthGate {
    inner: SimpleInventory,
    gate: Mutex<Option<(usize, Action)>>,
}

impl NthGate {
    fn new(size: usize) -> Arc<Self> {
        Arc::new(Self {
            inner: SimpleInventory::new(size),
            gate: Mutex::new(None),
        })
    }

    fn before_change(&self) {
        let action = {
            let mut gate = self.gate.lock().unwrap();
            match gate.take() {
                Some((0, action)) => Some(action),
                Some((nth, action)) => {
                    *gate = Some((nth - 1, action));
                    None
                }
                None => None,
            }
        };
        if let Some(action) = action {
            action();
        }
    }
}

impl Clearable for NthGate {
    fn clear(&self) {
        self.inner.clear();
    }
}

impl Inventory for NthGate {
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
        self.before_change();
        self.inner.remove_stack(slot)
    }

    fn remove_stack_specific(&self, slot: usize, amount: u8) -> ItemStack {
        self.before_change();
        self.inner.remove_stack_specific(slot, amount)
    }

    fn set_stack(&self, slot: usize, stack: ItemStack) {
        self.before_change();
        self.inner.set_stack(slot, stack);
    }

    fn update_stack(&self, slot: usize, update: &mut dyn FnMut(&mut ItemStack) -> bool) -> bool {
        self.before_change();
        self.inner.update_stack(slot, update)
    }

    fn as_any(&self) -> &dyn Any {
        self
    }
}

/// Moves one item between a hopper and a slot of `chest`, each side in one step.
fn hopper_step(chest: &SimpleInventory, hopper: &Mutex<ItemStack>, slot: usize, push: bool) {
    let mut own = hopper.lock().unwrap();
    chest.update_stack(slot, &mut |stack| {
        let (from, to) = if push {
            (&mut *own, stack)
        } else {
            (stack, &mut *own)
        };
        if from.is_empty() {
            return false;
        }
        if to.is_empty() {
            *to = from.split(1);
        } else if to.are_items_and_components_equal(from) && to.item_count < to.get_max_stack_size()
        {
            from.decrement(1);
            to.increment(1);
        } else {
            return false;
        }
        true
    });
}

/// A hopper puts an item in the clicked slot, or takes one, before each step of a click.
#[test]
fn a_hopper_before_each_step_of_a_click_changes_no_count() {
    use SlotActionType::{Pickup, PickupAll, QuickMove, Swap, Throw};
    let clicks = [
        (0, Pickup),
        (1, Pickup),
        (0, Throw),
        (1, Throw),
        (3, Swap),
        (40, Swap),
        (0, QuickMove),
        (0, PickupAll),
    ];
    let mut wrong = Vec::new();
    for (button, mode) in clicks {
        for count in [1, 5] {
            for carried in [0, 2] {
                for nth in 0..5 {
                    for push in [true, false] {
                        let chest = NthGate::new(27);
                        chest
                            .inner
                            .set_stack(0, ItemStack::new(count, &Item::FEATHER));
                        let hopper = Arc::new(Mutex::new(ItemStack::new(3, &Item::FEATHER)));
                        let player = TestPlayer::new();
                        let shared: Arc<dyn Inventory> = chest.clone();
                        let mut menu = create_generic_9x3(1, &player.inventory, shared, &player);
                        if carried > 0 {
                            set_cursor(&menu, ItemStack::new(carried, &Item::FEATHER));
                        }
                        let total = |menu: &dyn ScreenHandler| {
                            held(&player) + in_menu(menu, &player) + items(&hopper.lock().unwrap())
                        };
                        let before = total(&menu);
                        let (inner, own) = (chest.clone(), hopper.clone());
                        *chest.gate.lock().unwrap() = Some((
                            nth,
                            Box::new(move || hopper_step(&inner.inner, &own, 0, push)),
                        ));
                        click(&mut menu, &player, 0, button, mode.clone());
                        let after = total(&menu);
                        chest.gate.lock().unwrap().take();
                        if after != before {
                            wrong.push(format!(
                                "{mode:?} {button}, {count} in the slot, {carried} on the \
                                 cursor, hopper push {push} before change {nth}: {before} -> \
                                 {after}"
                            ));
                        }
                    }
                }
            }
        }
    }
    assert!(wrong.is_empty(), "{}", wrong.join("\n"));
}

/// Random clicks in a chest, with a step of a hopper at a random point of each click.
#[test]
fn random_clicks_beside_a_hopper_keep_the_number_of_items() {
    use SlotActionType::{Pickup, PickupAll, QuickCraft, QuickMove, Swap, Throw};
    let mut wrong = Vec::new();
    'seeds: for seed in 1..=200 {
        let mut random = Random(seed * 7919 + 1);
        let chest = NthGate::new(27);
        let hopper = Arc::new(Mutex::new(ItemStack::new(20, &Item::FEATHER)));
        let player = TestPlayer::new();
        for slot in 0..27 {
            if random.below(2) == 0 {
                let count = 1 + u8::try_from(random.below(64)).unwrap();
                chest
                    .inner
                    .set_stack(slot, ItemStack::new(count, &Item::FEATHER));
            }
        }
        let shared: Arc<dyn Inventory> = chest.clone();
        let mut menu = create_generic_9x3(1, &player.inventory, shared, &player);
        let total = |menu: &dyn ScreenHandler| {
            held(&player) + in_menu(menu, &player) + items(&hopper.lock().unwrap())
        };
        let before = total(&menu);
        for step in 0..200 {
            let slot = random.below(63);
            let button = i32::try_from(random.below(2)).unwrap();
            let mode =
                [Pickup, QuickMove, Swap, Throw, PickupAll, QuickCraft][random.below(6)].clone();
            let (inner, own) = (chest.clone(), hopper.clone());
            let (at, push) = (slot.min(26), random.below(2) == 0);
            *chest.gate.lock().unwrap() = Some((
                random.below(4),
                Box::new(move || hopper_step(&inner.inner, &own, at, push)),
            ));
            let id = i32::try_from(slot).unwrap();
            if matches!(mode, QuickCraft) {
                let kind = button << 2;
                click(&mut menu, &player, -999, kind, QuickCraft);
                for over in 0..3 {
                    click(&mut menu, &player, (id + over) % 63, kind | 1, QuickCraft);
                }
                click(&mut menu, &player, -999, kind | 2, QuickCraft);
            } else {
                click(&mut menu, &player, id, button, mode.clone());
            }
            chest.gate.lock().unwrap().take();
            let after = total(&menu);
            if after != before {
                wrong.push(format!(
                    "seed {seed}, step {step}, {mode:?} {button} on {slot}: {before} -> {after}"
                ));
                continue 'seeds;
            }
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of 200 seeds: {}",
        wrong.len(),
        wrong[..wrong.len().min(6)].join("\n")
    );
}

/// The console gives feathers while the player puts its diamond in the only slot with room.
#[test]
fn a_give_beside_a_click_keeps_the_kind_of_each_item() {
    const ROUNDS: u32 = 60_000;
    let player = TestPlayer::new();
    let mut menu = create_generic_9x3(
        1,
        &player.inventory,
        Arc::new(SimpleInventory::new(27)),
        &player,
    );
    let slots = menu.get_behaviour().slots.len();
    let hotbar = i32::try_from(slots - 9).unwrap();
    let mut wrong = Vec::new();
    let start = std::sync::Barrier::new(2);
    let end = std::sync::Barrier::new(2);
    std::thread::scope(|scope| {
        for offers in [false, true] {
            for slot in 1..PlayerInventory::MAIN_SIZE {
                player
                    .inventory
                    .set_stack(slot, ItemStack::new(64, &Item::STONE));
            }
            let (shared, begin, done) = (&player, &start, &end);
            let give = scope.spawn(move || {
                for _ in 0..ROUNDS {
                    begin.wait();
                    let mut feathers = ItemStack::new(5, &Item::FEATHER);
                    if offers {
                        shared.inventory.offer(feathers, false, shared);
                    } else {
                        shared.inventory.insert_stack_anywhere(&mut feathers);
                        if !feathers.is_empty() {
                            shared.drop_item(feathers, false);
                        }
                    }
                    done.wait();
                }
            });
            for round in 0..ROUNDS {
                player
                    .inventory
                    .set_stack(0, ItemStack::new(1, &Item::FEATHER));
                set_cursor(&menu, ItemStack::new(1, &Item::DIAMOND));
                player.drops.lock().unwrap().clear();
                start.wait();
                for _ in 0..(round % 200) {
                    std::hint::spin_loop();
                }
                menu.on_slot_click(hotbar, 0, SlotActionType::Pickup, &player);
                end.wait();
                let mut all = vec![player.inventory.get_stack(0), cursor(&menu)];
                all.extend(player.drops.lock().unwrap().iter().cloned());
                let number = |item: &Item| -> u32 {
                    all.iter()
                        .filter(|stack| stack.item.id == item.id)
                        .map(items)
                        .sum()
                };
                let found = (number(&Item::DIAMOND), number(&Item::FEATHER));
                if found != (1, 6) {
                    wrong.push((offers, round, found));
                }
            }
            give.join().unwrap();
        }
    });
    assert!(
        wrong.is_empty(),
        "{} rounds, first (offer, round, (diamonds, feathers)) {:?}",
        wrong.len(),
        &wrong[..wrong.len().min(8)]
    );
}

/// The menus that [`random_clicks_in_every_menu`] leaves out.
#[test]
fn random_clicks_in_the_other_menus_keep_the_number_of_items() {
    fn simple(size: usize) -> Arc<dyn Inventory> {
        Arc::new(SimpleInventory::new(size))
    }
    let mut failures = Vec::new();
    for name in ["furnace", "brewing stand", "crafter", "merchant", "beacon"] {
        for seed in 1..=60 {
            let run = std::panic::catch_unwind(|| {
                let player = TestPlayer::new();
                let own = &player.inventory;
                let properties: Arc<dyn PropertyDelegate> = Arc::new(Properties);
                let mut menu: Box<dyn ScreenHandler> = match name {
                    "furnace" => Box::new(FurnaceLikeScreenHandler::new(
                        1,
                        own,
                        simple(3),
                        &properties,
                        Arc::new(Properties),
                        WindowType::Furnace,
                    )),
                    "brewing stand" => {
                        Box::new(BrewingScreenHandler::new(1, own, simple(5), &properties))
                    }
                    "crafter" => Box::new(CrafterScreenHandler::new(
                        1,
                        own,
                        Arc::new(CraftingInventory::new(3, 3)),
                        properties,
                        None,
                        false,
                    )),
                    "merchant" => {
                        Box::new(MerchantScreenHandler::new(1, own, simple(3), Vec::new()))
                    }
                    _ => Box::new(create_beacon_handler(1, own, Arc::new(Properties))),
                };
                random_clicks(name, seed, seed % 2 == 0, menu.as_mut(), &player);
            });
            if let Err(error) = run {
                failures.push(
                    error
                        .downcast_ref::<String>()
                        .cloned()
                        .unwrap_or_else(|| "a panic without text".to_owned()),
                );
                break;
            }
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
