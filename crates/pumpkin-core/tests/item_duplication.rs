//! Counts the items over the packets of players: the crafting result after a close, two players on
//! one container, and a save, a death or an event handler between the two steps of a move.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    any::Any,
    marker::PhantomData,
    sync::{
        Arc, Barrier, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use pumpkin_core::{
    entity::{EntityBase, item::ItemEntity, player::Player, r#type::from_type},
    net::java::JavaClient,
    plugin::{
        BoxFuture, Cancellable, EventHandler, EventPriority, Payload,
        block::block_place::BlockPlaceEvent,
        enchantment::PlayerEnchantItemEvent,
        inventory::{
            grindstone_take::GrindstoneEventOnTakeItem, inventory_open::InventoryOpenEvent,
        },
        living::DamageSource,
        player::{
            InventoryCloseEvent, PlayerInteractEntityEvent, PlayerInteractEvent,
            anvil_craft::{AnvilCraftEventPost, AnvilCraftEventPre},
            player_drop_item::PlayerDropItemEvent,
            player_edit_book::PlayerEditBookEvent,
            player_item_damage::PlayerItemDamageEvent,
            player_item_mend::PlayerItemMendEvent,
            player_level_change::PlayerLevelChangeEvent,
        },
    },
    server::Server,
};
use pumpkin_data::{
    Block, Enchantment,
    damage::DamageType,
    data_component::DataComponent,
    data_component_impl::{BundleContentsImpl, EquipmentSlot, StoredEnchantmentsImpl},
    entity::EntityType,
    item::Item,
    item_stack::ItemStack,
    recipes::CraftingRecipeTypes,
};
use pumpkin_inventory::{
    Clearable, SimpleInventory,
    anvil::AnvilScreenHandler,
    crafting::crafting_screen_handler::CraftingTableScreenHandler,
    enchanting::enchanting_screen_handler::EnchantingTableScreenHandler,
    generic_container_screen_handler::create_generic_9x3,
    grindstone_screen_handler::GrindstoneScreenHandler,
    inventory::Inventory,
    player::player_inventory::PlayerInventory,
    screen_handler::{
        InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour, ScreenHandlerFactory,
        SharedScreenHandler,
    },
    slot::NormalSlot,
};
use pumpkin_protocol::{
    codec::{
        item_stack_seralizer::OptionalItemStackHash, recipe_book::BookRecipe, var_int::VarInt,
    },
    java::server::play::{
        SClickSlot, SContainerButtonClick, SEditBook, SInteract, SPlaceRecipe, SUseItem,
        SUseItemOn, SlotActionType,
    },
};
use pumpkin_util::{
    math::{position::BlockPos, vector3::Vector3},
    permission::PermissionLvl,
    text::TextComponent,
};
use pumpkin_world::world::BlockFlags;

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

/// Registers a blocking handler for `E` with priority `Normal`.
fn on<E, F>(handler: F)
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync + 'static,
{
    support::server().plugin_manager.register_with::<E, _>(
        Arc::new(Blocking(handler, PhantomData)),
        EventPriority::Normal,
        true,
        false,
    );
}

fn named(player: &Player, name: &str) -> bool {
    player.gameprofile.name == name
}

/// Joins a player at its own spot, away from the drops of the other tests.
fn player_at(name: &str, x: f64) -> Arc<Player> {
    let player = support::player(name);
    player.set_client_loaded(true);
    player
        .living_entity
        .entity
        .set_pos(Vector3::new(x, 120.0, 0.0));
    player
}

fn click(player: &Arc<Player>, sync_id: i32, slot: i16, button: i8, mode: SlotActionType) {
    let packet = SClickSlot {
        sync_id: VarInt(sync_id),
        revision: VarInt(0),
        slot,
        button,
        mode,
        length_of_array: VarInt(0),
        array_of_changed_slots: Vec::new(),
        carried_item: OptionalItemStackHash(None),
    };
    player.on_slot_click(packet, support::server());
}

/// The number of `item` in the stack, with the content of a bundle.
fn count(stack: &ItemStack, item: &Item) -> u32 {
    if stack.is_empty() {
        0
    } else if let Some(bundle) = stack.get_data_component::<BundleContentsImpl>()
        && !bundle.items.is_empty()
    {
        bundle.items.iter().map(|stack| count(stack, item)).sum()
    } else if stack.get_item().id == item.id {
        u32::from(stack.item_count)
    } else {
        0
    }
}

/// The items on the inventory slots, on the cursor and in the crafting grid of the player.
fn carried(player: &Player, item: &Item) -> u32 {
    let inventory: &dyn Inventory = player.inventory.as_ref();
    let slots: u32 = (0..inventory.size())
        .map(|slot| count(&inventory.get_stack(slot), item))
        .sum();
    let own = player.player_screen_handler.lock().unwrap();
    let grid: u32 = own.get_behaviour().slots[1..5]
        .iter()
        .map(|slot| count(&slot.get_cloned_stack(), item))
        .sum();
    let own_cursor = own.get_behaviour().cursor_stack.clone();
    drop(own);
    let current = player.current_screen_handler.lock().unwrap().clone();
    let cursor = current.lock().unwrap().get_behaviour().cursor_stack.clone();
    let mut held = count(&own_cursor.lock().unwrap(), item);
    if !Arc::ptr_eq(&own_cursor, &cursor) {
        held += count(&cursor.lock().unwrap(), item);
    }
    slots + grid + held
}

/// The stacks that lie within 5 blocks of `x`.
fn stacks_on_the_ground(x: f64) -> Vec<ItemStack> {
    support::world()
        .entities
        .load()
        .iter()
        .filter(|entity| (entity.get_entity().pos.load().x - x).abs() < 5.0)
        .filter_map(|entity| {
            entity
                .cast_any()
                .downcast_ref::<ItemEntity>()
                .map(|entity| entity.get_item_stack().lock().unwrap().clone())
        })
        .collect()
}

/// The items that lie within 5 blocks of `x`.
fn on_the_ground(x: f64, item: &Item) -> u32 {
    stacks_on_the_ground(x)
        .iter()
        .map(|stack| count(stack, item))
        .sum()
}

fn open(player: &Player, menu: impl ScreenHandler + 'static) {
    *player.current_screen_handler.lock().unwrap() = Arc::new(Mutex::new(menu));
}

/// A client sends the close packet of its inventory and a click on the result slot in one tick. The
/// close gave the diamond block back, so the result has no ingredient any more.
#[test]
fn a_close_packet_takes_the_crafting_result_away() {
    let _serial = support::serial();
    let player = player_at("CloseThenCraft", 3000.0);
    let client = java_client(&player);
    for round in 1..=3 {
        player
            .inventory
            .set_stack(9, ItemStack::new(1, &Item::DIAMOND_BLOCK));
        for slot in [0, 1, 10, 11] {
            player.inventory.set_stack(slot, ItemStack::EMPTY.clone());
        }
        // The clicks of an honest client: the block goes from the inventory to the grid.
        click(&player, 0, 9, 0, SlotActionType::Pickup);
        click(&player, 0, 1, 0, SlotActionType::Pickup);
        client.handle_close_container(&player);
        assert_eq!(carried(&player, &Item::DIAMOND_BLOCK), 1);
        click(&player, 0, 0, 0, SlotActionType::QuickMove);
        let blocks = carried(&player, &Item::DIAMOND_BLOCK);
        let diamonds = carried(&player, &Item::DIAMOND);
        assert_eq!((blocks, diamonds), (1, 0), "round {round}");
    }
}

/// Two shift clicks on one slot, each on its own thread.
#[test]
fn two_players_take_one_stack_from_a_chest() {
    const ROUNDS: usize = 4000;
    let _serial = support::serial();
    let players = [
        player_at("ChestLeft", 3100.0),
        player_at("ChestRight", 3101.0),
    ];
    let chest = Arc::new(SimpleInventory::new(27));
    for player in &players {
        let menu = create_generic_9x3(1, &player.inventory, chest.clone(), player.as_ref());
        open(player, menu);
    }
    let mut wrong = Vec::new();
    for round in 0..ROUNDS {
        for player in &players {
            for slot in 0..36 {
                player.inventory.set_stack(slot, ItemStack::EMPTY.clone());
            }
        }
        chest.set_stack(0, ItemStack::new(64, &Item::DIAMOND));
        let start = Barrier::new(2);
        std::thread::scope(|scope| {
            for player in &players {
                let start = &start;
                scope.spawn(move || {
                    start.wait();
                    click(player, 1, 0, 0, SlotActionType::QuickMove);
                });
            }
        });
        let total = count(&chest.get_stack(0), &Item::DIAMOND)
            + players
                .iter()
                .map(|player| carried(player, &Item::DIAMOND))
                .sum::<u32>();
        if total != 64 {
            wrong.push((round, total));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {ROUNDS} rounds, first (round, items) {:?}",
        wrong.len(),
        &wrong[..wrong.len().min(5)]
    );
}

/// The blow of another player kills this one while its click moves a stack: the attack packet runs
/// on the thread of the attacker.
#[test]
fn a_death_during_a_click_drops_each_item_once() {
    const ROUNDS: usize = 3000;
    let _serial = support::serial();
    let player = player_at("DiesInAClick", 3200.0);
    let mut wrong = Vec::new();
    let mut before = 0;
    for round in 0..ROUNDS {
        for slot in 0..36 {
            player.inventory.set_stack(slot, ItemStack::EMPTY.clone());
        }
        player
            .inventory
            .set_stack(9, ItemStack::new(64, &Item::EMERALD));
        let start = Barrier::new(2);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                start.wait();
                click(&player, 0, 9, 0, SlotActionType::QuickMove);
            });
            scope.spawn(|| {
                start.wait();
                // The kill falls on another step of the click in each round.
                for _ in 0..(round % 300) * 20 {
                    std::hint::spin_loop();
                }
                player.handle_killed(&TextComponent::text("died"), || DamageSource {
                    damage_type: DamageType::PLAYER_ATTACK,
                    direct_entity: None,
                    causing_entity: None,
                    source_position: None,
                });
            });
        });
        let ground = on_the_ground(3200.0, &Item::EMERALD);
        let total = ground - before + carried(&player, &Item::EMERALD);
        before = ground;
        if total != 64 {
            wrong.push((round, total));
        }
    }
    assert!(
        wrong.is_empty(),
        "{} of {ROUNDS} rounds, first (round, items) {:?}",
        wrong.len(),
        &wrong[..wrong.len().min(5)]
    );
}

/// Ends the connection of the player from another thread and waits for it, as when a plugin blocks
/// the tick: the leave does not wait for the end of the tick then.
fn leave(player: &Arc<Player>) {
    let leaving = player.clone();
    std::thread::spawn(move || {
        support::RUNTIME.block_on(async {
            leaving.remove(true).await;
            let server = support::server();
            let storage = &server.player_data_storage;
            storage.handle_player_leave(server, &leaving).await.unwrap();
        });
    })
    .join()
    .unwrap();
}

/// The number of `item` in the inventory of the saved player.
fn saved(player: &Player, item: &Item) -> u32 {
    let data = support::server()
        .player_data_storage
        .load_data(&player.gameprofile.id)
        .unwrap()
        .unwrap();
    let id = format!("minecraft:{}", item.registry_key);
    data.get_list("Inventory")
        .into_iter()
        .flatten()
        .filter_map(|tag| tag.extract_compound())
        .filter(|stack| stack.get_string("id") == Some(id.as_str()))
        .map(|stack| u32::try_from(stack.get_int("count").unwrap_or(1)).unwrap())
        .sum()
}

/// The connection ends while a handler of the drop event runs. The file holds the stack then, so
/// the drop does not go on.
#[test]
fn a_player_that_leaves_during_a_drop_has_the_stack_once() {
    let _serial = support::serial();
    let player = player_at("DropsAndLeaves", 3300.0);
    player
        .inventory
        .set_stack(0, ItemStack::new(64, &Item::GOLD_INGOT));
    on::<PlayerDropItemEvent, _>(|event| {
        if named(&event.player, "DropsAndLeaves") {
            leave(&event.player);
        }
    });
    player.drop_held_item(true);
    let (saved, ground) = (
        saved(&player, &Item::GOLD_INGOT),
        on_the_ground(3300.0, &Item::GOLD_INGOT),
    );
    assert_eq!((saved, ground), (64, 0));
}

/// The levels in the player file.
fn saved_levels(player: &Player) -> Option<i32> {
    let data = support::server()
        .player_data_storage
        .load_data(&player.gameprofile.id)
        .unwrap()
        .unwrap();
    data.get_int("XpLevel")
}

/// Two threads change the levels of one player, and a handler of the level event spends some: each
/// change stays, so spent levels do not come back.
#[test]
fn spent_levels_do_not_come_back() {
    const SPENT: i32 = 7;
    let _serial = support::serial();
    let is_first = AtomicUsize::new(0);
    on::<PlayerLevelChangeEvent, _>(move |event| {
        if named(&event.player, "SpendsLevels") && is_first.fetch_add(1, Ordering::Relaxed) == 1 {
            event.player.add_experience_levels(-SPENT);
        }
    });
    let level = |player: &Player| player.experience_level.load(Ordering::Relaxed);
    let player = player_at("SpendsLevels", 3610.0);
    player.set_experience(30, 0.0, 0);
    player.add_experience_levels(5);
    assert_eq!(
        level(&player),
        35 - SPENT,
        "the levels that the handler spent"
    );

    let player = player_at("RacesLevels", 3630.0);
    player.set_experience(1000, 0.0, 0);
    let start = Barrier::new(2);
    std::thread::scope(|scope| {
        for added in [1, -1] {
            let (start, player) = (&start, &player);
            scope.spawn(move || {
                start.wait();
                for _ in 0..500 {
                    player.add_experience_levels(added);
                }
            });
        }
    });
    assert_eq!(level(&player), 1000, "as many levels gained as spent");
}

/// The connection ends while a handler of the anvil event runs, and the file is saved then, so the
/// player cannot pay any more. The take is undone. The handler of a cancelled event pays itself:
/// the output falls to the ground, with the stack that the handler puts back.
#[test]
fn a_player_that_leaves_during_an_anvil_take_does_not_get_a_free_output() {
    const NAMES: [&str; 3] = ["AnvilAndLeaves", "AnvilCancelsLeaves", "AnvilPaysLeaves"];
    let _serial = support::serial();
    on::<AnvilCraftEventPre, _>(|event| {
        if named(&event.player, NAMES[0]) {
            leave(&event.player);
        } else if named(&event.player, NAMES[1]) {
            event.set_cancelled(true);
            event.new_right = event.right.copy_with_count(2);
            leave(&event.player);
        } else if named(&event.player, NAMES[2]) {
            event.player.close_handled_screen();
        }
    });
    // The player leaves between the read and the write of its levels.
    on::<PlayerLevelChangeEvent, _>(|event| {
        if named(&event.player, NAMES[2]) && event.new_level < event.old_level {
            leave(&event.player);
        }
    });
    let posts = Arc::new(AtomicUsize::new(0));
    let seen = posts.clone();
    on::<AnvilCraftEventPost, _>(move |event| {
        if NAMES.iter().any(|name| named(&event.player, name)) {
            seen.fetch_add(1, Ordering::Relaxed);
        }
    });
    for (name, x, damage, diamonds) in [
        (NAMES[0], 3550.0, Some(1000), 3),
        (NAMES[1], 3570.0, None, 2),
        (NAMES[2], 3590.0, Some(1000), 3),
    ] {
        let player = player_at(name, x);
        let inventory = Arc::new(SimpleInventory::new(3));
        let mut sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
        sword.set_damage(1000);
        inventory.set_stack(0, sword);
        inventory.set_stack(1, ItemStack::new(3, &Item::DIAMOND));
        open(
            &player,
            AnvilScreenHandler::new(1, &player.inventory, inventory),
        );
        player.add_experience_levels(30);
        click(&player, 1, 2, 0, SlotActionType::Pickup);
        let levels = player.experience_level.load(Ordering::Relaxed);
        click(&player, 1, 2, 0, SlotActionType::Pickup);
        for (item, count) in [(&Item::DIAMOND_SWORD, 1), (&Item::DIAMOND, diamonds)] {
            assert_eq!(on_the_ground(x, item), count, "{name}");
            let kept = saved(&player, item) + carried(&player, item);
            assert_eq!(kept, 0, "{name}, {}", item.registry_key);
        }
        if let Some(damage) = damage {
            let sword = stacks_on_the_ground(x)
                .into_iter()
                .find(|stack| stack.item == &Item::DIAMOND_SWORD)
                .unwrap();
            assert_eq!(
                sword.get_damage(),
                damage,
                "{name}: the input, not repaired"
            );
        }
        assert_eq!(saved_levels(&player), Some(levels), "{name}");
        assert_eq!(player.experience_level.load(Ordering::Relaxed), levels);
    }
    assert_eq!(posts.load(Ordering::Relaxed), 0);
}

/// The connection ends while a handler of the enchant event runs. The close of the table gives the
/// enchanted sword back, and the file has neither the levels nor the lapis lazuli of the cost.
#[test]
fn a_player_that_leaves_during_an_enchantment_has_paid_for_it() {
    let _serial = support::serial();
    let player = player_at("EnchantsAndLeaves", 4200.0);
    on::<PlayerEnchantItemEvent, _>(|event| {
        if named(&event.player, "EnchantsAndLeaves") {
            leave(&event.player);
        }
    });
    let inventory: Arc<dyn Inventory> = Arc::new(SimpleInventory::new(2));
    inventory.set_stack(0, ItemStack::new(1, &Item::DIAMOND_SWORD));
    inventory.set_stack(1, ItemStack::new(3, &Item::LAPIS_LAZULI));
    open(
        &player,
        EnchantingTableScreenHandler::new(1, &player.inventory, &inventory, 42, 15),
    );
    player.experience_level.store(40, Ordering::Relaxed);
    // The clicks take the sword out and put it back, which updates the rows.
    click(&player, 1, 0, 0, SlotActionType::Pickup);
    click(&player, 1, 0, 0, SlotActionType::Pickup);
    player.on_container_button_click(&SContainerButtonClick {
        window_id: VarInt(1),
        button_id: VarInt(2),
    });
    assert_eq!(saved_levels(&player), Some(37));
    assert_eq!(saved(&player, &Item::DIAMOND_SWORD), 1);
    let lapis = saved(&player, &Item::LAPIS_LAZULI)
        + carried(&player, &Item::LAPIS_LAZULI)
        + on_the_ground(4200.0, &Item::LAPIS_LAZULI);
    assert_eq!(lapis, 0);
}

/// The connection ends while a handler of the use event runs. The file holds the snowball then, so
/// the player does not throw it.
#[test]
fn a_player_that_leaves_during_a_use_does_not_use_the_item() {
    let _serial = support::serial();
    let player = player_at("UsesAndLeaves", 4300.0);
    player.inventory.set_selected_slot(0);
    player
        .inventory
        .set_stack(0, ItemStack::new(1, &Item::SNOWBALL));
    on::<PlayerInteractEvent, _>(|event| {
        if named(&event.player, "UsesAndLeaves") {
            leave(&event.player);
        }
    });
    let packet = SUseItem {
        hand: VarInt(0),
        sequence: VarInt(1),
        yaw: 0.0,
        pitch: 0.0,
    };
    java_client(&player).handle_use_item(&player, &packet, support::server());
    assert_eq!(saved(&player, &Item::SNOWBALL), 1);
    let thrown = support::world().entities.load().iter().any(|entity| {
        let entity = entity.get_entity();
        entity.entity_type == &EntityType::SNOWBALL && (entity.pos.load().x - 4300.0).abs() < 5.0
    });
    assert!(!thrown);
}

/// A handler of the drop event moves the held stack to another slot.
#[test]
fn a_drop_handler_that_moves_the_stack_makes_no_copy() {
    let _serial = support::serial();
    let player = player_at("MovesInDrop", 3400.0);
    player
        .inventory
        .set_stack(0, ItemStack::new(64, &Item::IRON_INGOT));
    on::<PlayerDropItemEvent, _>(|event| {
        if named(&event.player, "MovesInDrop") {
            let stack = event.player.inventory.remove_stack(0);
            event.player.inventory.set_stack(20, stack);
        }
    });
    player.drop_held_item(true);
    let total = carried(&player, &Item::IRON_INGOT) + on_the_ground(3400.0, &Item::IRON_INGOT);
    assert_eq!(total, 64);
}

/// A handler of `AnvilCraftEventPre` closes the screen. The inputs are in no slot, so the close
/// gives nothing back, and the player gets the output only.
#[test]
fn an_anvil_that_closes_in_its_event_gives_the_output_once() {
    let _serial = support::serial();
    let player = player_at("AnvilCloser", 3500.0);
    on::<AnvilCraftEventPre, _>(|event| {
        if named(&event.player, "AnvilCloser") {
            event.player.on_handled_screen_closed();
        }
    });
    let inventory = Arc::new(SimpleInventory::new(3));
    let mut sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
    sword.set_damage(1000);
    inventory.set_stack(0, sword);
    inventory.set_stack(1, ItemStack::new(3, &Item::DIAMOND));
    open(
        &player,
        AnvilScreenHandler::new(1, &player.inventory, inventory.clone()),
    );
    player.add_experience_levels(30);
    // The first click computes the result, the second takes it.
    click(&player, 1, 2, 0, SlotActionType::Pickup);
    click(&player, 1, 2, 0, SlotActionType::Pickup);
    let total = |item| {
        carried(&player, item) + count(&inventory.get_stack(0), item) + on_the_ground(3500.0, item)
    };
    let (swords, diamonds) = (total(&Item::DIAMOND_SWORD), total(&Item::DIAMOND));
    assert_eq!((swords, diamonds), (1, 0), "the output without the inputs");
}

/// A handler of the edit event moves the book to another slot.
#[test]
fn a_book_handler_that_moves_the_book_makes_no_copy() {
    let _serial = support::serial();
    let player = player_at("MovesInEdit", 3800.0);
    player.inventory.set_selected_slot(0);
    let client = java_client(&player);
    on::<PlayerEditBookEvent, _>(|event| {
        if named(&event.player, "MovesInEdit") {
            let book = event.player.inventory.remove_stack(0);
            event.player.inventory.set_stack(20, book);
        }
    });
    for title in [None, Some("title")] {
        player.inventory.clear();
        player
            .inventory
            .set_stack(0, ItemStack::new(1, &Item::WRITABLE_BOOK));
        let packet = SEditBook {
            slot: VarInt(0),
            pages: vec!["page"],
            title,
        };
        client.handle_edit_book(&player, &packet);
        let books = carried(&player, &Item::WRITABLE_BOOK) + carried(&player, &Item::WRITTEN_BOOK);
        assert_eq!(books, 1, "{title:?}");
    }
}

/// The drop key on a writable book, then the packet that signs the book of the empty hand.
#[test]
fn a_dropped_book_is_not_signed() {
    let _serial = support::serial();
    let player = player_at("SignsADroppedBook", 3900.0);
    player.inventory.set_selected_slot(0);
    player
        .inventory
        .set_stack(0, ItemStack::new(1, &Item::WRITABLE_BOOK));
    player.drop_held_item(false);
    let packet = SEditBook {
        slot: VarInt(0),
        pages: vec!["page"],
        title: Some("title"),
    };
    java_client(&player).handle_edit_book(&player, &packet);
    assert_eq!(carried(&player, &Item::WRITTEN_BOOK), 0);
    assert_eq!(on_the_ground(3900.0, &Item::WRITABLE_BOOK), 1);
}

struct Chest(Arc<SimpleInventory>);

impl ScreenHandlerFactory for Chest {
    fn create_screen_handler(
        &self,
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        player: &dyn InventoryPlayer,
    ) -> Option<SharedScreenHandler> {
        let menu = create_generic_9x3(sync_id, player_inventory, self.0.clone(), player);
        Some(Arc::new(Mutex::new(menu)))
    }

    fn get_display_name(&self) -> TextComponent {
        TextComponent::text("chest")
    }
}

/// A handler of the open event opens a crafting table with an item in its grid. The chest replaces
/// it, and the close of the crafting table gives the item back.
#[test]
fn a_screen_that_another_one_replaces_gives_its_items_back() {
    let _serial = support::serial();
    let player = player_at("OpensTwoScreens", 4000.0);
    on::<InventoryOpenEvent, _>(|event| {
        if named(&event.player, "OpensTwoScreens") {
            let table = CraftingTableScreenHandler::new(90, &event.player.inventory, None);
            table.get_behaviour().slots[1].set_stack(ItemStack::new(5, &Item::QUARTZ));
            let title = TextComponent::text("table");
            event
                .player
                .open_handled_screen_direct(Arc::new(Mutex::new(table)), &title);
        }
    });
    let opened = player.open_handled_screen(&Chest(Arc::new(SimpleInventory::new(27))), None);
    assert!(opened.is_some());
    assert_eq!(carried(&player, &Item::QUARTZ), 5);
}

/// The recipe book button of a stick recipe (or another one with planks) in a crafting grid.
fn place_recipe(player: &Arc<Player>, container_id: i8) {
    let index = pumpkin_inventory::recipe_index::current();
    let recipe = (0..10_000)
        .find(|&id| {
            matches!(
                index.book().recipe(id, index.dynamic_recipes()),
                Some(BookRecipe::Crafting(CraftingRecipeTypes::CraftingShaped { result, .. }))
                    if result.id == "minecraft:stick"
            )
        })
        .unwrap();
    let packet = SPlaceRecipe {
        container_id,
        recipe_display_id: VarInt(recipe),
        use_max_items: false,
    };
    java_client(player).handle_place_recipe(support::server(), player, &packet);
}

/// Vanilla `handlePlaceRecipe` takes the request only for the open menu, when that menu has a
/// recipe book.
#[test]
fn a_recipe_request_changes_only_the_open_recipe_menu() {
    let _serial = support::serial();
    let player = player_at("PlacesARecipe", 4100.0);
    let planks = || ItemStack::new(8, &Item::OAK_PLANKS);
    let grid = || {
        let menu = player.player_screen_handler.lock().unwrap();
        let slots = &menu.get_behaviour().slots[1..5];
        slots
            .iter()
            .map(|slot| count(&slot.get_cloned_stack(), &Item::OAK_PLANKS))
            .sum::<u32>()
    };
    player.inventory.clear();
    player.inventory.set_stack(9, planks());
    place_recipe(&player, 1);
    assert_eq!(grid(), 0, "the packet names another menu");
    place_recipe(&player, 0);
    assert_eq!(grid(), 2);
    assert_eq!(carried(&player, &Item::OAK_PLANKS), 8);

    // `Inventory.isUsableForCrafting`: the recipe book leaves a named stack alone.
    java_client(&player).handle_close_container(&player);
    player.inventory.clear();
    let mut keepsake = planks();
    keepsake.set_custom_name("keepsake".to_owned());
    player.inventory.set_stack(9, keepsake);
    place_recipe(&player, 0);
    assert_eq!(grid(), 0);

    // The screen of a horse has no window type, as the inventory. Its slot 1 is the armor.
    let armor = Arc::new(SimpleInventory::new(4));
    armor.set_stack(0, ItemStack::new(1, &Item::DIAMOND_HORSE_ARMOR));
    let mut behaviour = ScreenHandlerBehaviour::new(0, None);
    for slot in 0..2 {
        behaviour
            .slots
            .push(Arc::new(NormalSlot::new(armor.clone(), slot)));
    }
    open(&player, NoRecipeBook(behaviour));
    place_recipe(&player, 0);
    assert_eq!(armor.get_stack(0).item, &Item::DIAMOND_HORSE_ARMOR);
    assert!((1..4).all(|slot| armor.get_stack(slot).is_empty()));
    assert_eq!(carried(&player, &Item::OAK_PLANKS), 8);
}

struct NoRecipeBook(ScreenHandlerBehaviour);

impl ScreenHandler for NoRecipeBook {
    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn get_behaviour(&self) -> &ScreenHandlerBehaviour {
        &self.0
    }

    fn get_behaviour_mut(&mut self) -> &mut ScreenHandlerBehaviour {
        &mut self.0
    }

    fn quick_move(&mut self, _player: &dyn InventoryPlayer, _slot_index: i32) -> ItemStack {
        ItemStack::EMPTY.clone()
    }
}

fn java_client(player: &Player) -> &JavaClient {
    player.client.java().unwrap()
}

/// The drop key on a bundle in the hand, then a right click on the hotbar slot in the inventory:
/// the clicks of a vanilla client.
#[test]
fn a_bundle_dropped_from_the_hand_leaves_no_content() {
    let _serial = support::serial();
    let player = player_at("DropsABundle", 3600.0);
    let mut bundle = ItemStack::new(1, &Item::BUNDLE);
    bundle.set_data_component(BundleContentsImpl::new(vec![ItemStack::new(
        40,
        &Item::LAPIS_LAZULI,
    )]));
    player.inventory.set_selected_slot(0);
    player.inventory.set_stack(0, bundle);
    player.drop_held_item(false);
    assert_eq!(on_the_ground(3600.0, &Item::LAPIS_LAZULI), 40);
    click(&player, 0, 36, 1, SlotActionType::Pickup);
    let total = carried(&player, &Item::LAPIS_LAZULI) + on_the_ground(3600.0, &Item::LAPIS_LAZULI);
    assert_eq!(total, 40);
}

/// The drop key on a chestplate, then the use packet for the hand that is empty now. The player
/// wears another chestplate, so the use swaps the two.
#[test]
fn a_chestplate_dropped_from_the_hand_is_not_put_on() {
    let _serial = support::serial();
    let player = player_at("DropsAChestplate", 3700.0);
    player.inventory.set_selected_slot(0);
    player
        .inventory
        .set_stack(0, ItemStack::new(1, &Item::DIAMOND_CHESTPLATE));
    player.inventory.entity_equipment.lock().unwrap().put(
        &EquipmentSlot::CHEST,
        ItemStack::new(1, &Item::IRON_CHESTPLATE),
    );
    player.drop_held_item(false);
    let packet = SUseItem {
        hand: VarInt(0),
        sequence: VarInt(1),
        yaw: 0.0,
        pitch: 0.0,
    };
    java_client(&player).handle_use_item(&player, &packet, support::server());
    let total = carried(&player, &Item::DIAMOND_CHESTPLATE)
        + on_the_ground(3700.0, &Item::DIAMOND_CHESTPLATE);
    assert_eq!(total, 1);
}

/// A handler of the use moves the chestplate out of the hand, and the player wears another one.
#[test]
fn a_use_handler_that_moves_the_chestplate_makes_no_copy() {
    let _serial = support::serial();
    let player = player_at("MovesInUse", 3750.0);
    player.inventory.set_selected_slot(0);
    player
        .inventory
        .set_stack(0, ItemStack::new(1, &Item::DIAMOND_CHESTPLATE));
    player.inventory.entity_equipment.lock().unwrap().put(
        &EquipmentSlot::CHEST,
        ItemStack::new(1, &Item::IRON_CHESTPLATE),
    );
    on::<PlayerInteractEvent, _>(|event| {
        if named(&event.player, "MovesInUse") {
            let stack = event.player.inventory.remove_stack(0);
            event.player.inventory.set_stack(20, stack);
        }
    });
    let packet = SUseItem {
        hand: VarInt(0),
        sequence: VarInt(1),
        yaw: 0.0,
        pitch: 0.0,
    };
    java_client(&player).handle_use_item(&player, &packet, support::server());
    assert_eq!(carried(&player, &Item::DIAMOND_CHESTPLATE), 1);
    assert_eq!(carried(&player, &Item::IRON_CHESTPLATE), 1);
}

fn load_chunk(pos: BlockPos) {
    let world = support::world();
    let chunk = pos.chunk_position();
    {
        let mut loading = world.level.chunk_loading.lock().unwrap();
        loading.add_force_ticket(chunk);
        loading.send_change();
    };
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !world.level.is_chunk_loaded(&chunk) {
        assert!(Instant::now() < deadline, "the chunk of {pos} did not load");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// A right click on the top of the block at `pos`.
fn use_on_top_of(player: &Arc<Player>, pos: BlockPos) {
    let packet = SUseItemOn {
        hand: VarInt(0),
        position: pos,
        face: VarInt(1),
        cursor_pos: Vector3::new(0.5, 1.0, 0.5),
        inside_block: false,
        is_against_world_border: false,
        sequence: VarInt(1),
    };
    let used = java_client(player).handle_use_item_on(player, &packet, support::server());
    assert!(used.is_ok());
}

/// The drop key on a lava bucket, then a right click with the empty hand on a cauldron: a vanilla
/// client sends the use packet of a block for an empty hand too.
#[test]
fn a_lava_bucket_dropped_from_the_hand_fills_no_cauldron() {
    let _serial = support::serial();
    let player = support::player("DropsABucket");
    player.set_client_loaded(true);
    // The block is next to the spawn.
    player.permission_lvl.store(PermissionLvl::Four);
    player.inventory.set_selected_slot(0);
    player
        .inventory
        .set_stack(0, ItemStack::new(1, &Item::LAVA_BUCKET));
    player.drop_held_item(false);

    let world = support::world();
    let pos = player
        .get_entity()
        .block_pos
        .load()
        .offset(Vector3::new(-3, 0, 0));
    load_chunk(pos);
    world.set_block_state(&pos, Block::CAULDRON.default_state.id, BlockFlags::empty());
    use_on_top_of(&player, pos);
    assert_eq!(world.get_block(&pos).id, Block::CAULDRON.id);
    assert_eq!(carried(&player, &Item::BUCKET), 0);
}

/// Moves the stack of hotbar slot 0 to slot 20, as a plugin that saves a tool before it breaks.
fn stow(player: &Player) {
    let stack = player.inventory.remove_stack(0);
    if !stack.is_empty() {
        player.inventory.set_stack(20, stack);
    }
}

/// A handler of the durability event moves the tool out of the hand.
#[test]
fn a_damage_handler_that_moves_the_tool_makes_no_copy() {
    let _serial = support::serial();
    let player = player_at("MovesInDamage", 5100.0);
    player.gamemode.store(pumpkin_util::GameMode::Survival);
    player.inventory.set_selected_slot(0);
    on::<PlayerItemDamageEvent, _>(|event| {
        if named(&event.player, "MovesInDamage") {
            stow(&event.player);
        }
    });
    player
        .inventory
        .set_stack(0, ItemStack::new(1, &Item::DIAMOND_PICKAXE));
    player.damage_held_item(1);
    assert_eq!(carried(&player, &Item::DIAMOND_PICKAXE), 1);
}

/// A handler of the mending event moves the tool out of the hand.
#[test]
fn a_mend_handler_that_moves_the_tool_makes_no_copy() {
    let _serial = support::serial();
    let player = player_at("MovesInMend", 5200.0);
    player.gamemode.store(pumpkin_util::GameMode::Survival);
    player.inventory.set_selected_slot(0);
    let events = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = events.clone();
    on::<PlayerItemMendEvent, _>(move |event| {
        if named(&event.player, "MovesInMend")
            && seen.fetch_add(1, std::sync::atomic::Ordering::Relaxed) == 0
        {
            stow(&event.player);
        }
    });
    let mut pickaxe = ItemStack::new(1, &Item::DIAMOND_PICKAXE);
    pickaxe.enchant(&pumpkin_data::Enchantment::MENDING, 1);
    pickaxe.set_damage(100);
    player.inventory.set_stack(0, pickaxe);
    player.apply_mending_from_xp(5);
    assert!(events.load(std::sync::atomic::Ordering::Relaxed) > 0);
    assert_eq!(carried(&player, &Item::DIAMOND_PICKAXE), 1);
}

/// A handler of the anvil event panics while the inputs are in no slot.
#[test]
fn a_panic_in_the_anvil_event_loses_no_input() {
    let _serial = support::serial();
    let player = player_at("AnvilPanics", 5300.0);
    on::<AnvilCraftEventPre, _>(|event| {
        assert!(!named(&event.player, "AnvilPanics"), "a mod handler");
    });
    let inventory = Arc::new(SimpleInventory::new(3));
    let mut sword = ItemStack::new(1, &Item::DIAMOND_SWORD);
    sword.set_damage(1000);
    inventory.set_stack(0, sword);
    inventory.set_stack(1, ItemStack::new(3, &Item::DIAMOND));
    open(
        &player,
        AnvilScreenHandler::new(1, &player.inventory, inventory.clone()),
    );
    player.add_experience_levels(30);
    for _ in 0..2 {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            click(&player, 1, 2, 0, SlotActionType::Pickup);
        }));
    }
    let mut swords = on_the_ground(5300.0, &Item::DIAMOND_SWORD);
    swords += count(&inventory.get_stack(0), &Item::DIAMOND_SWORD);
    swords += (0..41)
        .map(|slot| count(&player.inventory.get_stack(slot), &Item::DIAMOND_SWORD))
        .sum::<u32>();
    let current = player
        .current_screen_handler
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .clone();
    let cursor = current
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .get_behaviour()
        .cursor_stack
        .clone();
    swords += count(
        &cursor
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
        &Item::DIAMOND_SWORD,
    );
    assert_eq!(swords, 1);
}

/// The horse dies on another thread between the read and the write of a click on its armor slot.
#[test]
fn a_take_of_horse_armor_beside_a_drop_makes_no_copy() {
    use pumpkin_core::entity::{mob::equipment::EquipmentSlotContainer, r#type::from_type};
    let _serial = support::serial();
    let horse = from_type(
        &pumpkin_data::entity::EntityType::HORSE,
        Vector3::new(5400.0, 120.0, 0.0),
        &support::world(),
        uuid::Uuid::from_u128(5400),
    );
    let container = |()| EquipmentSlotContainer::new(Arc::downgrade(&horse), EquipmentSlot::BODY);
    let (clicked, dropped) = (container(()), container(()));
    clicked.set_stack(0, ItemStack::new(1, &Item::DIAMOND_HORSE_ARMOR));
    assert_eq!(clicked.get_stack(0).item_count, 1);
    let (sender, receiver) = std::sync::mpsc::channel();
    let mut taken = ItemStack::EMPTY.clone();
    let mut other = Some(dropped);
    clicked.update_stack(0, &mut |stack| {
        if let Some(dropped) = other.take() {
            let sender = sender.clone();
            std::thread::spawn(move || sender.send(dropped.remove_stack(0)));
            // An atomic update holds the other thread back until its own write.
            std::thread::sleep(Duration::from_millis(200));
        }
        taken = stack.split(1);
        true
    });
    let drop = receiver.recv_timeout(Duration::from_secs(10)).unwrap();
    let total = taken.item_count + drop.item_count + clicked.get_stack(0).item_count;
    assert_eq!(total, 1);
}

/// The player drinks a milk bucket, opens its inventory and swaps the bucket for `other`: a
/// vanilla client goes on with the use while its inventory is open.
fn swap_while_drinking(name: &str, x: f64, other: ItemStack) -> Arc<Player> {
    let player = player_at(name, x);
    player.gamemode.store(pumpkin_util::GameMode::Survival);
    player.inventory.set_selected_slot(0);
    player
        .inventory
        .set_stack(0, ItemStack::new(1, &Item::MILK_BUCKET));
    player.inventory.set_stack(9, other);
    let packet = SUseItem {
        hand: VarInt(0),
        sequence: VarInt(1),
        yaw: 0.0,
        pitch: 0.0,
    };
    java_client(&player).handle_use_item(&player, &packet, support::server());
    let use_time = || {
        player
            .living_entity
            .item_use_time
            .load(std::sync::atomic::Ordering::Relaxed)
    };
    assert!(use_time() > 0, "the player drinks");
    // The number key 1 over the first slot of the main inventory.
    click(&player, 0, 9, 0, SlotActionType::Swap);
    for _ in 0..80 {
        if use_time() <= 0 {
            break;
        }
        EntityBase::tick(&player.living_entity, player.as_ref(), support::server());
    }
    assert!(use_time() <= 0, "the use ends");
    player
}

#[test]
fn a_drink_that_leaves_the_hand_makes_no_bucket() {
    let _serial = support::serial();
    let player = swap_while_drinking("DrinksAndSwaps", 5500.0, ItemStack::new(64, &Item::DIRT));
    let found = [&Item::MILK_BUCKET, &Item::BUCKET, &Item::DIRT].map(|item| carried(&player, item));
    assert_eq!(found, [1, 0, 64], "milk buckets, buckets, dirt");
}

#[test]
fn a_drink_that_leaves_the_hand_uses_up_no_other_item() {
    let _serial = support::serial();
    let player = swap_while_drinking(
        "DrinksAndLoses",
        5600.0,
        ItemStack::new(1, &Item::DIAMOND_SWORD),
    );
    let found = [&Item::MILK_BUCKET, &Item::BUCKET, &Item::DIAMOND_SWORD]
        .map(|item| carried(&player, item));
    assert_eq!(found, [1, 0, 1], "milk buckets, buckets, swords");
}

/// A handler of the durability event moves the trident out of the hand while the player throws it.
#[test]
fn a_damage_handler_that_moves_the_trident_makes_no_copy() {
    let _serial = support::serial();
    let player = player_at("MovesTheTrident", 5700.0);
    player.gamemode.store(pumpkin_util::GameMode::Survival);
    player.inventory.set_selected_slot(0);
    on::<PlayerItemDamageEvent, _>(|event| {
        if named(&event.player, "MovesTheTrident") {
            stow(&event.player);
        }
    });
    let trident = ItemStack::new(1, &Item::TRIDENT);
    player.inventory.set_stack(0, trident.clone());
    player
        .living_entity
        .set_active_hand(pumpkin_util::Hand::Right, trident, 72000);
    player
        .living_entity
        .item_use_time
        .store(71000, std::sync::atomic::Ordering::Relaxed);
    player.release_using_item();
    let thrown = support::world()
        .entities
        .load()
        .iter()
        .filter(|entity| {
            let entity = entity.get_entity();
            entity.entity_type == &pumpkin_data::entity::EntityType::TRIDENT
                && (entity.pos.load().x - 5700.0).abs() < 5.0
        })
        .count();
    let kept = carried(&player, &Item::TRIDENT);
    assert_eq!(thrown + kept as usize, 1, "thrown {thrown}, kept {kept}");
}

/// A handler of the durability event moves the stick out of the hand while it boosts the pig.
#[test]
fn a_damage_handler_that_moves_the_stick_makes_no_copy() {
    let _serial = support::serial();
    let player = player_at("MovesTheStick", 5800.0);
    player.gamemode.store(pumpkin_util::GameMode::Survival);
    player.inventory.set_selected_slot(0);
    on::<PlayerItemDamageEvent, _>(|event| {
        if named(&event.player, "MovesTheStick") {
            stow(&event.player);
        }
    });
    let stick = ItemStack::new(1, &Item::CARROT_ON_A_STICK);
    player.inventory.set_stack(0, stick.clone());
    let world = support::world();
    load_chunk(player.get_entity().block_pos.load());
    let pig = from_type(
        &EntityType::PIG,
        player.position(),
        &world,
        uuid::Uuid::new_v4(),
    );
    assert!(world.spawn_entity(pig.clone()));
    pig.get_living_entity()
        .unwrap()
        .entity_equipment
        .lock()
        .unwrap()
        .put(&EquipmentSlot::SADDLE, ItemStack::new(1, &Item::SADDLE));
    let rider: Arc<dyn EntityBase> = player.clone();
    assert!(pig.get_entity().add_passenger_forced(pig.clone(), rider));
    support::server()
        .item_registry
        .on_use(&stick, &player, pumpkin_util::Hand::Right);
    assert!(player.inventory.get_stack(0).is_empty(), "the handler ran");
    assert_eq!(carried(&player, &Item::CARROT_ON_A_STICK), 1);
    world.remove_entity(pig.as_ref());
}

/// The swap key moves the milk to the other hand, and the drink stops
/// (`handlePlayerAction`, `stopUsingItem`).
#[test]
fn a_hand_swap_stops_a_drink() {
    let _serial = support::serial();
    let player = player_at("SwapsHands", 5100.0);
    player.gamemode.store(pumpkin_util::GameMode::Survival);
    player.inventory.set_selected_slot(0);
    player
        .inventory
        .set_stack(0, ItemStack::new(1, &Item::MILK_BUCKET));
    let packet = SUseItem {
        hand: VarInt(0),
        sequence: VarInt(1),
        yaw: 0.0,
        pitch: 0.0,
    };
    java_client(&player).handle_use_item(&player, &packet, support::server());
    let use_time = || player.living_entity.item_use_time.load(Ordering::Relaxed);
    assert!(use_time() > 0, "the player drinks");
    player.swap_item();
    assert!(use_time() <= 0, "the use stops");
    for _ in 0..40 {
        EntityBase::tick(&player.living_entity, player.as_ref(), support::server());
    }
    assert_eq!(carried(&player, &Item::MILK_BUCKET), 1);
    assert_eq!(carried(&player, &Item::BUCKET), 0);
}

/// A handler of the close event opens a chest, which stays open and works.
#[test]
fn a_screen_that_a_close_handler_opens_stays_open() {
    let _serial = support::serial();
    let player = player_at("ReopensAChest", 5200.0);
    let chest = Arc::new(SimpleInventory::new(27));
    chest.set_stack(0, ItemStack::new(5, &Item::AMETHYST_SHARD));
    let (opened, closes) = (chest.clone(), AtomicUsize::new(0));
    on::<InventoryCloseEvent, _>(move |event| {
        if named(&event.player, "ReopensAChest") && closes.fetch_add(1, Ordering::Relaxed) == 0 {
            let opened = event
                .player
                .open_handled_screen(&Chest(opened.clone()), None);
            assert!(opened.is_some());
        }
    });
    let first = Chest(Arc::new(SimpleInventory::new(27)));
    assert!(player.open_handled_screen(&first, None).is_some());
    java_client(&player).handle_close_container(&player);
    let screen = player.current_screen_handler.lock().unwrap().clone();
    let sync_id = {
        let screen = screen.lock().unwrap();
        assert!(screen.window_type().is_some(), "the chest is open");
        i32::from(screen.sync_id())
    };
    click(&player, sync_id, 0, 0, SlotActionType::QuickMove);
    assert_eq!(carried(&player, &Item::AMETHYST_SHARD), 5);
    assert!(chest.is_empty());
}

/// A double click collects the result of the grindstone too, and the take fires its event.
#[test]
fn a_double_click_on_books_takes_the_grindstone_result_with_its_event() {
    let _serial = support::serial();
    let player = player_at("CollectsBooks", 5300.0);
    let takes = Arc::new(AtomicUsize::new(0));
    let seen = takes.clone();
    on::<GrindstoneEventOnTakeItem, _>(move |event| {
        if named(&event.player, "CollectsBooks") {
            seen.fetch_add(1, Ordering::Relaxed);
        }
    });
    let inventory = Arc::new(SimpleInventory::new(3));
    let mut book = ItemStack::new(1, &Item::ENCHANTED_BOOK);
    book.set_data_component(StoredEnchantmentsImpl {
        enchantment: vec![(&Enchantment::UNBREAKING, 1)].into(),
    });
    inventory.set_stack(0, book);
    let menu = GrindstoneScreenHandler::new(1, &player.inventory, inventory.clone());
    let cursor = menu.get_behaviour().cursor_stack.clone();
    *cursor.lock().unwrap() = ItemStack::new(1, &Item::BOOK);
    open(&player, menu);
    click(&player, 1, 20, 0, SlotActionType::PickupAll);
    assert_eq!(takes.load(Ordering::Relaxed), 1);
    assert!(inventory.get_stack(0).is_empty());
    assert_eq!(count(&cursor.lock().unwrap(), &Item::BOOK), 2);
}

/// Vanilla `signBook` keeps the other components of the book.
#[test]
fn a_signed_book_keeps_its_name() {
    let _serial = support::serial();
    let player = player_at("SignsANamedBook", 5400.0);
    let mut book = ItemStack::new(1, &Item::WRITABLE_BOOK);
    book.set_custom_name("diary".to_owned());
    player.inventory.set_selected_slot(0);
    player.inventory.set_stack(0, book);
    let packet = SEditBook {
        slot: VarInt(0),
        pages: vec!["page"],
        title: Some("title"),
    };
    java_client(&player).handle_edit_book(&player, &packet);
    let signed = player.inventory.get_stack(0);
    assert_eq!(signed.item, &Item::WRITTEN_BOOK);
    assert!(signed.has_custom_name());
    assert!(!signed.has_data_component(DataComponent::WritableBookContent));
}

/// The connection ends while a handler of the click or of the placement runs. The file holds the
/// block of the hand then, so the world does not get it.
#[test]
fn a_player_that_leaves_during_a_click_on_a_block_places_nothing() {
    const NAMES: [&str; 3] = ["PlacesAndStays", "ClicksAndLeaves", "PlacesAndLeaves"];
    let _serial = support::serial();
    on::<PlayerInteractEvent, _>(|event| {
        if named(&event.player, NAMES[1]) {
            leave(&event.player);
        }
    });
    on::<BlockPlaceEvent, _>(|event| {
        if named(&event.player, NAMES[2]) {
            leave(&event.player);
        }
    });
    let world = support::world();
    for (name, placed) in [(NAMES[0], true), (NAMES[1], false), (NAMES[2], false)] {
        let player = support::player(name);
        player.set_client_loaded(true);
        player.permission_lvl.store(PermissionLvl::Four);
        player.gamemode.store(pumpkin_util::GameMode::Survival);
        player.inventory.set_selected_slot(0);
        player
            .inventory
            .set_stack(0, ItemStack::new(1, &Item::DIAMOND_BLOCK));
        let clicked = player
            .get_entity()
            .block_pos
            .load()
            .offset(Vector3::new(-3, 0, 0));
        load_chunk(clicked);
        let air = Block::AIR.default_state.id;
        let stone = Block::STONE.default_state.id;
        world.set_block_state(&clicked, stone, BlockFlags::empty());
        world.set_block_state(&clicked.up(), air, BlockFlags::empty());

        use_on_top_of(&player, clicked);

        let in_world = world.get_block(&clicked.up()).id == Block::DIAMOND_BLOCK.id;
        assert_eq!(in_world, placed, "{name}");
        if !placed {
            assert_eq!(saved(&player, &Item::DIAMOND_BLOCK), 1, "{name}");
        }
        assert_eq!(
            carried(&player, &Item::DIAMOND_BLOCK),
            u32::from(!placed),
            "{name}"
        );
    }
}

/// The connection ends while a handler of the click on an entity runs. The file holds the item of
/// the hand then, so the allay does not get it.
#[test]
fn a_player_that_leaves_during_a_click_on_an_entity_gives_it_nothing() {
    const NAMES: [&str; 2] = ["GivesAndStays", "GivesAndLeaves"];
    let _serial = support::serial();
    on::<PlayerInteractEntityEvent, _>(|event| {
        if named(&event.player, NAMES[1]) {
            leave(&event.player);
        }
    });
    let world = support::world();
    for (name, given) in [(NAMES[0], 1), (NAMES[1], 0)] {
        let player = support::player(name);
        player.set_client_loaded(true);
        player.gamemode.store(pumpkin_util::GameMode::Survival);
        player.inventory.set_selected_slot(0);
        player
            .inventory
            .set_stack(0, ItemStack::new(1, &Item::EMERALD));
        let pos = player.get_entity().pos.load();
        load_chunk(player.get_entity().block_pos.load());
        let allay = from_type(&EntityType::ALLAY, pos, &world, uuid::Uuid::new_v4());
        assert!(world.spawn_entity(allay.clone()));
        let packet = SInteract {
            entity_id: VarInt(allay.get_entity().entity_id),
            r#type: VarInt(0),
            target_position: None,
            hand: Some(VarInt(0)),
            sneaking: false,
        };
        java_client(&player).handle_interact(&player, &packet, support::server());

        let held = allay
            .get_living_entity()
            .unwrap()
            .entity_equipment
            .lock()
            .unwrap()
            .get(&EquipmentSlot::MAIN_HAND);
        assert_eq!(count(&held, &Item::EMERALD), given, "{name}");
        if given == 0 {
            assert_eq!(saved(&player, &Item::EMERALD), 1, "{name}");
        }
        assert_eq!(carried(&player, &Item::EMERALD), 1 - given, "{name}");
        world.remove_entity(allay.as_ref());
    }
}
