//! Items that this server cannot use, in every holder that reads and writes saved stacks: they
//! come back unchanged with the next save, and no player uses, copies or loses them by accident.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::sync::Arc;

use pumpkin_core::block::entities::{BlockEntity, block_entity_from_nbt};
use pumpkin_core::entity::item::ItemEntity;
use pumpkin_core::entity::player::Player;
use pumpkin_core::entity::{EntityBase, NBTStorage, r#type::from_type};
use pumpkin_core::net::ClientPlatform;
use pumpkin_data::dynamic::ContentIds;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::{ItemStack, for_client};
use pumpkin_inventory::Inventory;
use pumpkin_inventory::anvil::anvil_screen_handler::AnvilScreenHandler;
use pumpkin_inventory::inventory::SimpleInventory;
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::snbt::{parse_snbt, to_snbt};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::java::server::play::{SSetCreativeSlot, SlotActionType};
use pumpkin_util::GameMode;
use pumpkin_util::math::vector3::Vector3;

const BACKPACK: &str = r#"id:"gone:backpack",count:3,components:{"gone:charge":5}"#;
/// A known item with a component of an absent mod and one without a readable value.
const STONE: &str =
    r#"id:"minecraft:stone",count:2,components:{"gone:charge":1,"minecraft:damage":-1}"#;

/// Starts a server, which freezes the registries. Before that there is no placeholder item.
fn start() -> impl Sized {
    let serial = support::serial();
    support::world();
    serial
}

fn parse(snbt: &str) -> NbtCompound {
    parse_snbt(snbt)
        .unwrap()
        .extract_compound()
        .unwrap()
        .clone()
}

fn read(item: &str) -> ItemStack {
    ItemStack::read_item_stack(&parse(&format!("{{{item}}}"))).unwrap()
}

/// Asserts that both lists hold the same entries, in any order.
fn assert_same_entries(place: &str, actual: Option<&[NbtTag]>, expected: &[NbtTag]) {
    let actual = actual.unwrap_or_default();
    let shown = to_snbt(&NbtTag::List(actual.to_vec()));
    assert_eq!(actual.len(), expected.len(), "{place}: {shown}");
    for entry in expected {
        assert!(
            actual.contains(entry),
            "{place} lost {} of {shown}",
            to_snbt(entry)
        );
    }
}

/// A list with both items in the first slots, a stack in the first slot past the end, one in slot
/// 200, and one entry without a slot.
fn items(size: usize) -> Vec<NbtTag> {
    [
        format!("Slot:0b,{BACKPACK}"),
        format!("Slot:1b,{STONE}"),
        format!(r#"Slot:{size}b,id:"minecraft:dirt",count:4,components:{{}}"#),
        format!("Slot:-56b,{BACKPACK}"),
        r#"id:"minecraft:dirt",count:1,components:{}"#.to_owned(),
    ]
    .map(|entry| NbtTag::Compound(parse(&format!("{{{entry}}}"))))
    .to_vec()
}

fn block_entity(id: &str, items: Vec<NbtTag>) -> Arc<dyn BlockEntity> {
    let mut nbt = parse(&format!(r#"{{id:"minecraft:{id}",x:0,y:0,z:0}}"#));
    nbt.put_list("Items", items);
    block_entity_from_nbt(&nbt).unwrap()
}

fn saved(block_entity: &dyn BlockEntity) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    block_entity.write_internal(&mut nbt);
    nbt
}

#[test]
fn every_container_block_keeps_its_items_and_the_slots_past_its_end() {
    let _serial = start();
    for (id, size) in [
        ("barrel", 27),
        ("chest", 27),
        ("trapped_chest", 27),
        ("shulker_box", 27),
        ("dispenser", 9),
        ("dropper", 9),
        ("crafter", 9),
        ("hopper", 5),
        ("brewing_stand", 5),
        ("furnace", 3),
        ("blast_furnace", 3),
        ("smoker", 3),
        ("shelf", 3),
        ("campfire", 4),
        ("chiseled_bookshelf", 6),
    ] {
        let expected = items(size);
        let first = saved(&*block_entity(id, expected.clone()));
        assert_same_entries(id, first.get_list("Items"), &expected);
        let again = saved(&*block_entity_from_nbt(&first).unwrap());
        assert_same_entries(id, again.get_list("Items"), &expected);
    }
}

#[test]
fn blocks_with_one_item_keep_it() {
    let _serial = start();
    for (id, key) in [
        ("lectern", "Book"),
        ("jukebox", "RecordItem"),
        ("decorated_pot", "item"),
        ("brushable_block", "item"),
    ] {
        for item in [BACKPACK, STONE] {
            let nbt = parse(&format!(
                r#"{{id:"minecraft:{id}",x:0,y:0,z:0,{key}:{{{item}}}}}"#
            ));
            let saved = saved(&*block_entity_from_nbt(&nbt).unwrap());
            assert_eq!(
                saved.get_compound(key),
                Some(&parse(&format!("{{{item}}}"))),
                "{id}"
            );
        }
    }
}

fn entity(entity_type: &'static EntityType) -> Arc<dyn EntityBase> {
    from_type(
        entity_type,
        Vector3::new(0.5, 200.0, 0.5),
        &support::world(),
        uuid::Uuid::new_v4(),
    )
}

/// What the entity saves after it loads its own data with `data` over it, twice.
fn reloaded(entity_type: &'static EntityType, data: &NbtCompound) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    entity(entity_type).write_nbt(&mut nbt);
    for (key, value) in &data.child_tags {
        nbt.put(key, value.clone());
    }
    for _ in 0..2 {
        let loaded = entity(entity_type);
        loaded.read_nbt_non_mut(&nbt);
        nbt = NbtCompound::new();
        loaded.write_nbt(&mut nbt);
    }
    nbt
}

#[test]
fn entities_keep_the_slots_past_the_end_of_their_chest() {
    let _serial = start();
    for (entity_type, size) in [
        (&EntityType::CHEST_MINECART, 27),
        (&EntityType::HOPPER_MINECART, 5),
        (&EntityType::OAK_CHEST_BOAT, 27),
        (&EntityType::DONKEY, 15),
    ] {
        let expected = items(size);
        let mut data = parse("{ChestedHorse:1b}");
        data.put_list("Items", expected.clone());
        let saved = reloaded(entity_type, &data);
        assert_same_entries(
            entity_type.resource_name,
            saved.get_list("Items"),
            &expected,
        );
    }
}

#[test]
fn entities_keep_the_items_that_they_hold() {
    let _serial = start();
    let both = format!("[{{{BACKPACK}}},{{{STONE}}}]");
    let one = format!("{{{BACKPACK}}}");
    for (entity_type, key, value) in [
        (&EntityType::ITEM, "Item", &one),
        (&EntityType::ITEM_FRAME, "Item", &one),
        (&EntityType::ARROW, "item", &one),
        (&EntityType::TRIDENT, "item", &one),
        (&EntityType::VILLAGER, "Inventory", &both),
        (&EntityType::PIGLIN, "Inventory", &both),
        (&EntityType::PILLAGER, "Inventory", &both),
        (&EntityType::ALLAY, "Inventory", &format!("[{one}]")),
        (
            &EntityType::ZOMBIE,
            "equipment",
            &format!("{{mainhand:{one},head:{{{STONE}}}}}"),
        ),
    ] {
        let saved = reloaded(entity_type, &parse(&format!("{{{key}:{value}}}")));
        assert_eq!(
            saved.get(key),
            parse_snbt(value).as_ref(),
            "{}",
            entity_type.resource_name
        );
    }
}

#[test]
fn merchants_keep_an_offer_with_an_unknown_item_in_its_place() {
    let _serial = start();
    let offer = |buy: &str, sell: &str| {
        format!(
            "{{buy:{{{buy}}},sell:{{{sell}}},uses:1,maxUses:12,rewardExp:1b,xp:2,priceMultiplier:0.05f,specialPrice:0,demand:0}}"
        )
    };
    let emerald = r#"id:"minecraft:emerald",count:1,components:{}"#;
    let recipes = format!(
        "[{},{},{}]",
        offer(emerald, BACKPACK),
        offer(BACKPACK, emerald),
        offer(emerald, STONE)
    );
    for entity_type in [&EntityType::VILLAGER, &EntityType::WANDERING_TRADER] {
        let saved = reloaded(
            entity_type,
            &parse(&format!("{{Offers:{{Recipes:{recipes}}}}}")),
        );
        let offers = saved.get_compound("Offers").unwrap();
        assert_eq!(offers.get("Recipes"), parse_snbt(&recipes).as_ref());
    }
}

#[test]
fn a_player_keeps_unknown_items_and_slots() {
    let _serial = start();
    let player = support::player("unread_owner");
    let entries: Vec<_> = [
        format!("Slot:0b,{BACKPACK}"),
        format!("Slot:35b,{STONE}"),
        format!("Slot:60b,{BACKPACK}"),
    ]
    .map(|entry| NbtTag::Compound(parse(&format!("{{{entry}}}"))))
    .to_vec();
    let mut nbt = NbtCompound::new();
    nbt.put_list("Inventory", entries.clone());
    nbt.put_list("EnderItems", entries.clone());

    let mut saved = NbtCompound::new();
    player.inventory().read_nbt_non_mut(&nbt);
    player.inventory().write_nbt(&mut saved);
    assert_same_entries("inventory", saved.get_list("Inventory"), &entries);
    // Slot 35 is past the end of an ender chest.
    player.ender_chest_inventory().read_nbt_non_mut(&nbt);
    player.ender_chest_inventory().write_nbt(&mut saved);
    assert_same_entries("ender chest", saved.get_list("EnderItems"), &entries);
}

/// The contents of a shulker box go into the item and back, with the slots past its end.
#[test]
fn a_shulker_box_keeps_its_items_as_an_item() {
    let _serial = start();
    let all = items(27);
    // The last one has no slot number. It can also be the only one.
    let without_slot = all[all.len() - 1..].to_vec();
    for expected in [all, without_slot] {
        let mut stack = ItemStack::new(1, &Item::SHULKER_BOX);
        block_entity("shulker_box", expected.clone()).collect_item_components(&mut stack);
        let stack = ItemStack::read_item_stack(&stack.to_nbt().unwrap()).unwrap();
        for id in ["shulker_box", "campfire"] {
            let placed = block_entity(id, Vec::new());
            placed.apply_item_components(&stack);
            assert_same_entries(id, saved(&*placed).get_list("Items"), &expected);
        }
    }
}

/// A Bedrock client gets item names in the actor data of a pot, and has none for an unknown item.
#[test]
fn a_bedrock_client_gets_the_display_item_of_an_unknown_sherd() {
    let _serial = start();
    let pot = block_entity_from_nbt(&parse(
        r#"{id:"minecraft:decorated_pot",x:0,y:0,z:0,sherds:{back:{id:"gone:sherd"},left:{id:"minecraft:arms_up_pottery_sherd"}}}"#,
    ));
    let state = pumpkin_data::Block::DECORATED_POT.default_state.id;
    let actor = pot.unwrap().bedrock_block_actor_data(state).unwrap();
    let actor = to_snbt(&NbtTag::Compound(actor));
    assert!(
        !actor.contains("unknown_item") && !actor.contains("gone:"),
        "{actor}"
    );
    assert!(actor.contains("minecraft:debug_stick"), "{actor}");
    assert!(actor.contains("minecraft:arms_up_pottery_sherd"), "{actor}");
}

/// A bee of an absent mod stays in the hive that the item places and that a break gives back.
#[test]
fn a_hive_keeps_an_unknown_bee_as_an_item() {
    let _serial = start();
    let bees = r#"[{entity_data:{id:"gone:bee",a:1},ticks_in_hive:1,min_ticks_in_hive:2},{entity_data:{id:"minecraft:bee",active_effects:[{id:"gone:glow"}]},ticks_in_hive:3,min_ticks_in_hive:4}]"#;
    let stack = read(&format!(
        r#"id:"minecraft:bee_nest",count:1,components:{{"minecraft:bees":{bees}}}"#
    ));
    let placed = block_entity("beehive", Vec::new());
    placed.apply_item_components(&stack);
    assert_eq!(saved(&*placed).get("bees"), parse_snbt(bees).as_ref());
    let mut broken = ItemStack::new(1, &Item::BEE_NEST);
    placed.collect_item_components(&mut broken);
    assert_eq!(broken.to_nbt(), stack.to_nbt());
}

#[test]
fn an_update_tag_has_no_raw_part() {
    let _serial = start();
    let world = support::world();
    for id in ["shelf", "campfire"] {
        let block_entity = block_entity(id, items(3));
        let state = pumpkin_data::Block::AIR.default_state.id;
        let tag = world.block_entity_update_tag(&block_entity, state).unwrap();
        let tag = to_snbt(&NbtTag::Compound(tag));
        assert!(
            !tag.contains("gone:") && !tag.contains("damage"),
            "{id}: {tag}"
        );
        assert!(tag.contains("minecraft:debug_stick"), "{id}: {tag}");
    }
    let spawner = block_entity_from_nbt(&parse(
        r#"{id:"minecraft:mob_spawner",x:0,y:0,z:0,SpawnData:{entity:{id:"gone:mob",a:1}}}"#,
    ));
    let state = pumpkin_data::Block::SPAWNER.default_state.id;
    let tag = world.block_entity_update_tag(&spawner.unwrap(), state);
    let tag = to_snbt(&NbtTag::Compound(tag.unwrap()));
    assert!(!tag.contains("gone:"), "{tag}");
}

#[test]
fn unknown_items_do_not_merge_and_are_no_ingredient() {
    let _serial = start();
    let (backpack, stone) = (read(BACKPACK), read(STONE));
    assert!(!ItemEntity::are_mergeable(&backpack, &backpack.clone()));
    assert!(ItemEntity::are_mergeable(&stone, &stone.clone()));
    assert!(!ItemEntity::are_mergeable(
        &stone,
        &ItemStack::new(2, &Item::STONE)
    ));

    // A rename would not reach the save, which has the record of the item.
    let player = support::player("unread_smith");
    let slots = Arc::new(SimpleInventory::new(3));
    let mut anvil = AnvilScreenHandler::new(1, player.inventory(), slots.clone());
    slots.set_stack(0, backpack);
    anvil.set_item_name("Mine", true);
    assert!(slots.get_stack(2).is_empty());
}

fn click_creative(player: &Arc<Player>, slot: i16, stack: ItemStack) {
    let packet = SSetCreativeSlot::new(slot, ItemStackSerializer::from(stack));
    if let ClientPlatform::Java(client) = player.client.as_ref() {
        client.handle_set_creative_slot(player, packet).unwrap();
    }
}

fn creative_player(name: &str) -> Arc<Player> {
    let player = support::player(name);
    player.gamemode.store(GameMode::Creative);
    assert_eq!(player.negotiated_state().content_ids, ContentIds::Display);
    player
}

/// What a client sees of a stack.
fn shown(stack: &ItemStack) -> ItemStack {
    let shown = for_client(|| stack.to_nbt()).unwrap();
    ItemStack::read_item_stack(&shown).unwrap()
}

/// The stacks that the entities of the world with the item of `stack` hold.
fn dropped(stack: &ItemStack) -> Vec<ItemStack> {
    let mut stacks = Vec::new();
    for entity in support::world().entities.load().iter() {
        if let Some(item) = entity.get_item_entity() {
            item.insert_into(|stack| {
                stacks.push(stack.clone());
                stack
            });
        }
    }
    stacks.retain(|other| shown(other).item == shown(stack).item);
    stacks
}

fn clear_drops() {
    for entity in support::world().entities.load().iter() {
        if entity.get_item_entity().is_some() {
            entity.get_entity().remove();
        }
    }
}

/// Slot 36 of the player screen is the first slot of the hotbar.
const HOTBAR: i16 = 36;

fn hotbar(player: &Player, index: usize) -> ItemStack {
    player.inventory().get_stack(index)
}

fn empty() -> ItemStack {
    ItemStack::EMPTY.clone()
}

/// A creative client sends the slot back as it sees it.
#[test]
fn a_creative_client_keeps_an_unknown_item_in_its_slot() {
    let _serial = start();
    let player = creative_player("unread_creative");
    for (item, count) in [(BACKPACK, 1), (STONE, 2)] {
        let stack = read(item);
        let shown = shown(&stack);
        player.inventory().set_stack(0, stack.clone());
        assert_eq!(shown.item_count, count);
        click_creative(&player, HOTBAR, shown.clone());
        assert!(hotbar(&player, 0).are_equal(&stack), "{item}");
        // Another slot gets what the client has.
        click_creative(&player, HOTBAR + 1, shown.clone());
        assert!(hotbar(&player, 1).are_equal(&shown), "{item}");
        assert!(hotbar(&player, 0).are_equal(&stack), "{item}");
        for slot in [HOTBAR + 1, HOTBAR] {
            click_creative(&player, slot, empty());
        }
    }
}

/// A creative client moves a stack with one packet per slot. A swap and a shift-click send them in
/// the order of the slots, so the new place can come first.
#[test]
fn a_creative_client_moves_the_data_that_it_does_not_see() {
    let _serial = start();
    let player = creative_player("unread_mover");
    for item in [BACKPACK, STONE] {
        let stack = read(item);
        let shown = shown(&stack);
        player.inventory().set_stack(0, stack.clone());
        for (from, to, new_place_first) in [(0, 1, false), (1, 2, true), (2, 0, false)] {
            let mut packets = [(HOTBAR + from, empty()), (HOTBAR + to, shown.clone())];
            if new_place_first {
                packets.reverse();
            }
            for (slot, stack) in packets {
                click_creative(&player, slot, stack);
            }
            assert!(hotbar(&player, usize::try_from(from).unwrap()).is_empty());
            let moved = hotbar(&player, usize::try_from(to).unwrap());
            assert!(moved.are_equal(&stack), "{item} from {from} to {to}");
        }
        // There is only one: each other place gets what the client has.
        for slot in [HOTBAR + 1, HOTBAR + 2] {
            click_creative(&player, slot, shown.clone());
        }
        for index in [1, 2] {
            assert!(hotbar(&player, index).are_equal(&shown), "{item}");
        }
        for slot in [HOTBAR, HOTBAR + 1, HOTBAR + 2] {
            click_creative(&player, slot, empty());
        }
        // The stack left the last slot that had it, and it comes back once.
        click_creative(&player, HOTBAR, shown.clone());
        click_creative(&player, HOTBAR + 1, shown);
        let hidden = [0, 1].map(|index| hotbar(&player, index).are_equal(&stack));
        assert_eq!(hidden.iter().filter(|hidden| **hidden).count(), 1, "{item}");
        for slot in [HOTBAR, HOTBAR + 1] {
            click_creative(&player, slot, empty());
        }
    }
}

/// `CreativeModeInventoryScreen` sends a throw before the change of the slot, and the throw of a
/// stack on the cursor after it.
#[test]
fn a_creative_client_drops_the_data_that_it_does_not_see() {
    let _serial = start();
    let player = creative_player("unread_dropper");
    for item in [BACKPACK, STONE] {
        let stack = read(item);
        let shown = shown(&stack);
        for drop_first in [false, true] {
            clear_drops();
            player.inventory().set_stack(0, stack.clone());
            let mut packets = [(HOTBAR, empty()), (-1, shown.clone())];
            if drop_first {
                packets.reverse();
            }
            for (slot, stack) in packets {
                click_creative(&player, slot, stack);
            }
            let dropped = dropped(&stack);
            assert_eq!(dropped.len(), 1, "{item}");
            assert!(dropped[0].are_equal(&stack), "{item} {drop_first}");
            // A second drop is only what the client has.
            click_creative(&player, -1, shown.clone());
            let stacks = self::dropped(&stack);
            let hidden = stacks.iter().filter(|other| other.are_equal(&stack));
            assert_eq!((stacks.len(), hidden.count()), (2, 1), "{item}");
        }
    }
    clear_drops();
}

/// The hidden data belongs to the items that had it: more items in the slot do not get it, and
/// a part of the stack takes its share along.
#[test]
fn a_creative_client_does_not_multiply_the_data_that_it_does_not_see() {
    let _serial = start();
    let player = creative_player("unread_multiplier");
    let stone = |count| read(STONE).copy_with_count(count);
    let clean = |count| ItemStack::new(count, &Item::STONE);
    player.inventory().set_stack(0, stone(2));
    click_creative(&player, HOTBAR, clean(64));
    assert!(hotbar(&player, 0).are_equal(&clean(64)));
    // The two stones are not lost.
    click_creative(&player, HOTBAR + 1, clean(2));
    assert!(hotbar(&player, 1).are_equal(&stone(2)));

    click_creative(&player, HOTBAR + 1, clean(1));
    assert!(hotbar(&player, 1).are_equal(&stone(1)));
    click_creative(&player, HOTBAR + 2, clean(1));
    assert!(hotbar(&player, 2).are_equal(&stone(1)));
    click_creative(&player, HOTBAR + 3, clean(1));
    assert!(hotbar(&player, 3).are_equal(&clean(1)));
}

/// The store has a bound, so the oldest of many removed stacks is gone.
#[test]
fn a_creative_client_gets_back_the_newest_removed_stacks() {
    let _serial = start();
    let player = creative_player("unread_collector");
    let stone = |charge: u8| {
        read(&format!(
            r#"id:"minecraft:stone",count:{},components:{{"gone:charge":1}}"#,
            charge + 1
        ))
    };
    for charge in 0..17 {
        player.inventory().set_stack(0, stone(charge));
        click_creative(&player, HOTBAR, empty());
    }
    for charge in 0..17 {
        let stack = stone(charge);
        click_creative(&player, HOTBAR, shown(&stack));
        let is_back = hotbar(&player, 0).are_equal(&stack);
        assert_eq!(is_back, charge != 0, "{charge}");
        player.inventory().set_stack(0, empty());
    }
}

/// The middle click gives a copy, as the pick of a block does.
#[test]
fn a_middle_click_copies_no_raw_part() {
    let _serial = start();
    let player = creative_player("unread_cloner");
    for (item, count) in [(BACKPACK, 1), (STONE, 64)] {
        let stack = read(item);
        player.inventory().set_stack(0, stack.clone());
        let mut screen = player.player_screen_handler.lock().unwrap();
        screen.on_slot_click(HOTBAR.into(), 2, SlotActionType::Clone, player.as_ref());
        let cursor = screen.get_behaviour().cursor_stack.clone();
        drop(screen);
        let copy = std::mem::replace(&mut *cursor.lock().unwrap(), empty());
        assert!(
            copy.are_equal(&shown(&stack).copy_with_count(count)),
            "{item}"
        );
        assert!(hotbar(&player, 0).are_equal(&stack), "{item}");
    }
}
