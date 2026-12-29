//! Items that this server cannot use, in every holder that reads and writes saved stacks: they
//! come back unchanged with the next save, and no player uses, copies or loses them by accident.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::marker::PhantomData;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Barrier, Mutex};

use pumpkin_core::block::entities::{BlockEntity, block_entity_from_nbt};
use pumpkin_core::entity::item::ItemEntity;
use pumpkin_core::entity::mob::conversion::{ConversionParams, convert_to};
use pumpkin_core::entity::player::Player;
use pumpkin_core::entity::{
    EntityBase, NBTStorage,
    r#type::{from_type, load_entity_from_nbt},
};
use pumpkin_core::net::ClientPlatform;
use pumpkin_core::plugin::api::events::entity::entity_spawn::EntitySpawnEvent;
use pumpkin_core::plugin::api::events::inventory::inventory_creative::InventoryCreativeEvent;
use pumpkin_core::plugin::{BoxFuture, EventHandler, EventPriority, Payload};
use pumpkin_core::server::Server;
use pumpkin_data::data_component_impl::EquipmentSlot;
use pumpkin_data::dimension::Dimension;
use pumpkin_data::dynamic::ContentIds;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::{ItemStack, for_client};
use pumpkin_inventory::Inventory;
use pumpkin_inventory::anvil::anvil_screen_handler::AnvilScreenHandler;
use pumpkin_inventory::generic_container_screen_handler::create_generic_9x3;
use pumpkin_inventory::grindstone_screen_handler::GrindstoneScreenHandler;
use pumpkin_inventory::inventory::SimpleInventory;
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::snbt::{parse_snbt, to_snbt};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::java::server::play::{SSetCreativeSlot, SlotActionType};
use pumpkin_util::GameMode;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::text::TextComponent;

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

/// An `equipment` entry that gives no stack, or has a slot name that this server does not know,
/// stays in the save. A new item in the same slot does not replace it.
#[test]
fn a_player_keeps_unreadable_equipment() {
    let _serial = start();
    let player = support::player("unread_wearer");
    // No id and no component: no stack.
    let unreadable = parse("{count:3}");
    let tail = parse(&format!("{{{BACKPACK}}}"));
    let mut equipment = NbtCompound::new();
    equipment.put_compound("head", unreadable.clone());
    equipment.put_compound("tail", tail.clone());
    let mut nbt = NbtCompound::new();
    nbt.put_compound("equipment", equipment);
    let saved = || {
        let mut saved = NbtCompound::new();
        player.inventory().write_nbt(&mut saved);
        saved.get_compound("equipment").unwrap().clone()
    };

    player.inventory().read_nbt_non_mut(&nbt);
    assert_eq!(saved().get_compound("head"), Some(&unreadable));
    assert_eq!(saved().get_compound("tail"), Some(&tail));

    player
        .inventory()
        .set_stack(39, ItemStack::new(1, &Item::IRON_HELMET));
    let mut with_helmet = NbtCompound::new();
    with_helmet.put_compound("equipment", saved());
    player.inventory().read_nbt_non_mut(&with_helmet);
    let kept = saved();
    let helmet = ItemStack::read_item_stack(kept.get_compound("head").unwrap()).unwrap();
    assert_eq!(helmet.item.id, Item::IRON_HELMET.id);
    assert_eq!(kept.get_compound("ironpumpkin:head"), Some(&unreadable));
    assert_eq!(kept.get_compound("tail"), Some(&tail));
}

/// The same for a mob, also when it becomes another mob.
#[test]
fn a_mob_keeps_unreadable_equipment() {
    let _serial = start();
    let unreadable = parse("{count:3}");
    let tail = parse(&format!("{{{BACKPACK}}}"));
    let saved = |zombie: &dyn EntityBase| {
        let mut saved = NbtCompound::new();
        zombie.save_nbt(&mut saved);
        saved
    };
    let equipment = |nbt: &NbtCompound| nbt.get_compound("equipment").unwrap().clone();
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", "minecraft:zombie".into());
    nbt.put_list("Pos", [8.5, 64.0, 8.5].map(NbtTag::Double).to_vec());
    let mut worn = NbtCompound::new();
    worn.put_compound("head", unreadable.clone());
    worn.put_compound("tail", tail.clone());
    nbt.put_compound("equipment", worn);
    let load = |nbt: &NbtCompound| {
        load_entity_from_nbt(nbt, Vector3::default(), &support::world()).unwrap()
    };

    let zombie = load(&nbt);
    assert_eq!(
        equipment(&saved(zombie.as_ref())).get_compound("head"),
        Some(&unreadable)
    );
    let living = zombie.get_living_entity().unwrap();
    living
        .entity_equipment
        .lock()
        .unwrap()
        .put(&EquipmentSlot::HEAD, ItemStack::new(1, &Item::IRON_HELMET));
    let zombie = load(&saved(zombie.as_ref()));
    let drowned = convert_to(
        zombie.get_mob().unwrap(),
        &EntityType::DROWNED,
        ConversionParams::single(true, false),
        |_| {},
    )
    .unwrap();
    let kept = equipment(&saved(drowned.as_ref()));
    drowned.get_entity().remove();
    let helmet = ItemStack::read_item_stack(kept.get_compound("head").unwrap()).unwrap();
    assert_eq!(helmet.item.id, Item::IRON_HELMET.id);
    assert_eq!(kept.get_compound("ironpumpkin:head"), Some(&unreadable));
    assert_eq!(kept.get_compound("tail"), Some(&tail));
}

/// The contents of a shulker box go into the item and back, with the slots past its end.
#[test]
fn a_shulker_box_keeps_its_items_as_an_item() {
    let _serial = start();
    let all = items(27);
    // The last one has no slot number. Alone, it goes into slot 0.
    let without_slot = all[all.len() - 1..].to_vec();
    let mut in_slot_0 = without_slot.clone();
    if let NbtTag::Compound(entry) = &mut in_slot_0[0] {
        entry.put_byte("Slot", 0);
    }
    for (loaded, expected) in [(all.clone(), all), (without_slot, in_slot_0)] {
        let mut stack = ItemStack::new(1, &Item::SHULKER_BOX);
        block_entity("shulker_box", loaded).collect_item_components(&mut stack);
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
    in_creative_mode(support::player(name))
}

fn in_creative_mode(player: Arc<Player>) -> Arc<Player> {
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
    let entities = support::world().entities.load_full();
    for entity in entities.iter() {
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

/// Without a ticker no world unloads the drops of a player that left.
fn clear_drops() {
    for world in support::server().worlds.load().iter() {
        for entity in world.entities.load_full().iter() {
            if entity.get_item_entity().is_some() {
                entity.get_entity().remove();
            }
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

/// All stacks of `players`, in slots and on cursors, and of the item entities in all worlds.
fn everywhere(players: &[&Arc<Player>]) -> Vec<ItemStack> {
    let mut stacks = Vec::new();
    for player in players {
        let screen = player.player_screen_handler.lock().unwrap();
        stacks.extend((1..=45).map(|slot| screen.get_slot(slot).get_stack()));
        let cursor = &screen.get_behaviour().cursor_stack;
        stacks.push(cursor.lock().unwrap().clone());
    }
    for world in support::server().worlds.load().iter() {
        for entity in world.entities.load().iter() {
            if let Some(item) = entity.get_item_entity() {
                item.insert_into(|stack| {
                    stacks.push(stack.clone());
                    stack
                });
            }
        }
    }
    stacks
}

/// The number of items like those of `stack` in `stacks`.
fn count_in(stacks: &[ItemStack], stack: &ItemStack) -> usize {
    let same = stacks
        .iter()
        .filter(|other| other.are_items_and_components_equal(stack));
    same.map(|other| usize::from(other.item_count)).sum()
}

/// The number of items like those of `stack` that `players` and the worlds have, after each player
/// also got back all that its connection still keeps. The slots from 9 to 26 must not matter.
fn count_all(players: &[&Arc<Player>], stack: &ItemStack) -> usize {
    for player in players {
        let mut slot = 9;
        for count in 1..=stack.item_count {
            // Two stacks of a test at most have the same form and count.
            for _ in 0..6 {
                click_creative(player, slot, shown(stack).copy_with_count(count));
                slot += 1;
            }
        }
        assert!(slot <= 27);
    }
    count_in(&everywhere(players), stack)
}

#[derive(Clone, Copy, Debug)]
enum Click {
    /// Puts this many items into the hotbar slot.
    Slot(i16, u8),
    Drop(u8),
}
use Click::{Drop as Throw, Slot};

fn send(player: &Arc<Player>, stack: &ItemStack, clicks: &[Click]) {
    for click in clicks {
        let (slot, count) = match *click {
            Slot(index, count) => (HOTBAR + index, count),
            Throw(count) => (-1, count),
        };
        let stack = if count == 0 {
            empty()
        } else {
            shown(stack).copy_with_count(count)
        };
        click_creative(player, slot, stack);
    }
}

/// Whatever a creative client sends, there is never a second copy of the data that it does not
/// see, and each of these orders keeps the one that there is.
#[test]
fn no_order_of_creative_clicks_doubles_hidden_data() {
    let _serial = start();
    let whole: &[&[Click]] = &[
        // The same echo twice: in two slots, in a slot and as a drop, and as two drops.
        &[Slot(0, 0), Slot(1, 2), Slot(2, 2)],
        &[Slot(0, 0), Slot(1, 2), Throw(2)],
        &[Slot(0, 0), Throw(2), Slot(1, 2)],
        &[Slot(0, 0), Throw(2), Throw(2)],
        // The same with the new places first.
        &[Slot(1, 2), Slot(2, 2), Slot(0, 0)],
        &[Slot(1, 2), Throw(2), Slot(0, 0)],
        &[Throw(2), Throw(2), Slot(0, 0)],
        &[Throw(2), Slot(0, 0), Throw(2)],
        &[Slot(1, 2), Slot(0, 0), Slot(1, 0), Slot(0, 2), Slot(1, 2)],
        // Back into the same slot, and around.
        &[Slot(0, 0), Slot(0, 2), Slot(0, 2), Slot(1, 2)],
        &[Slot(0, 0), Slot(1, 2), Slot(1, 0), Slot(0, 2), Slot(1, 2)],
    ];
    // The count changes between the removal and the echo.
    let parts: &[&[Click]] = &[
        &[Slot(0, 0), Slot(1, 1), Slot(2, 2)],
        &[Slot(0, 0), Slot(1, 64), Throw(1), Throw(2)],
        &[Slot(0, 1), Slot(1, 2), Slot(2, 1), Slot(3, 1)],
        &[Slot(0, 1), Throw(1), Throw(1), Slot(0, 2)],
        &[Slot(1, 1), Slot(0, 1), Slot(0, 0), Slot(2, 1)],
        &[Slot(0, 64), Slot(1, 2), Slot(0, 0), Slot(2, 2)],
        &[Slot(1, 1), Slot(2, 1), Slot(0, 0), Throw(1), Throw(1)],
    ];
    for (index, (item, orders)) in [(BACKPACK, whole), (STONE, whole), (STONE, parts)]
        .into_iter()
        .enumerate()
    {
        let stack = read(item);
        for (order, clicks) in orders.iter().enumerate() {
            // The backpack is one item.
            let clicks: Vec<_> = clicks
                .iter()
                .map(|click| match *click {
                    Slot(slot, count) => Slot(slot, count.min(shown(&stack).get_max_stack_size())),
                    Throw(count) => Throw(count.min(shown(&stack).get_max_stack_size())),
                })
                .collect();
            for in_one_tick in [true, false] {
                clear_drops();
                let player = creative_player(&format!("clicks_{index}_{order}_{in_one_tick}"));
                player.inventory().set_stack(0, stack.clone());
                for click in &clicks {
                    send(&player, &stack, &[*click]);
                    let seen = count_in(&everywhere(&[&player]), &stack);
                    let count = usize::from(stack.item_count);
                    assert!(seen <= count, "{item} {clicks:?} at {click:?}: {seen}");
                    if !in_one_tick {
                        support::world().tick(support::server());
                    }
                }
                let count = count_all(&[&player], &stack);
                assert_eq!(count, usize::from(stack.item_count), "{item} {clicks:?}");
                support::RUNTIME.block_on(player.remove(false));
            }
        }
    }
    clear_drops();
}

/// Two items of absent mods look the same to a client. Each comes back once, in some order.
#[test]
fn two_hidden_stacks_with_one_look_stay_two() {
    let _serial = start();
    let backpack = read(BACKPACK);
    let pouch = read(r#"id:"gone:pouch",count:1"#);
    assert!(shown(&backpack).are_equal(&shown(&pouch)));
    let orders: &[&[Click]] = &[
        &[Slot(0, 0), Slot(1, 0), Slot(2, 1), Slot(3, 1), Slot(4, 1)],
        &[Slot(0, 0), Slot(1, 1), Slot(2, 1), Slot(1, 0), Slot(3, 1)],
        &[Slot(2, 1), Slot(3, 1), Slot(0, 0), Slot(1, 0), Slot(4, 1)],
        &[Slot(0, 0), Throw(1), Slot(1, 0), Throw(1), Throw(1)],
        &[Throw(1), Slot(0, 0), Throw(1), Slot(1, 0)],
        &[Slot(0, 1), Slot(1, 1)],
    ];
    for (order, clicks) in orders.iter().enumerate() {
        clear_drops();
        let player = creative_player(&format!("twins_{order}"));
        player.inventory().set_stack(0, backpack.clone());
        player.inventory().set_stack(1, pouch.clone());
        send(&player, &backpack, clicks);
        for stack in [&backpack, &pouch] {
            assert_eq!(count_all(&[&player], stack), 1, "{clicks:?}");
        }
    }
    clear_drops();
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

/// A plugin refuses one packet of a move, so the server keeps its slot and sends it again.
#[test]
fn a_refused_creative_click_doubles_no_hidden_data() {
    static REFUSED: AtomicUsize = AtomicUsize::new(usize::MAX);
    static SEEN: AtomicUsize = AtomicUsize::new(0);
    let _serial = start();
    on::<InventoryCreativeEvent, _>(|event| {
        if SEEN.fetch_add(1, Ordering::Relaxed) == REFUSED.load(Ordering::Relaxed) {
            event.cancelled = true;
        }
    });
    let orders: &[&[Click]] = &[
        &[Slot(0, 0), Slot(1, 2), Slot(0, 0), Slot(1, 2), Slot(2, 2)],
        &[Slot(1, 2), Slot(0, 0), Slot(0, 0), Slot(2, 2)],
        &[Slot(0, 0), Throw(2), Throw(2), Slot(1, 2)],
        &[Throw(2), Slot(0, 0), Slot(0, 0), Slot(1, 2)],
    ];
    let stack = read(STONE);
    for (order, clicks) in orders.iter().enumerate() {
        for refused in 0..clicks.len() {
            clear_drops();
            let player = creative_player(&format!("refused_{order}_{refused}"));
            player.inventory().set_stack(0, stack.clone());
            SEEN.store(0, Ordering::Relaxed);
            REFUSED.store(refused, Ordering::Relaxed);
            send(&player, &stack, clicks);
            REFUSED.store(usize::MAX, Ordering::Relaxed);
            assert_eq!(count_all(&[&player], &stack), 2, "{clicks:?} {refused}");
        }
    }
    clear_drops();
}

/// A plugin that refuses the drop of an item removes it, as each other drop. The removed entity
/// is no place for the hidden data.
#[test]
fn a_refused_drop_takes_and_doubles_no_hidden_data() {
    let _serial = start();
    on::<EntitySpawnEvent, _>(|event| event.cancelled = true);
    let stack = read(STONE);
    let player = creative_player("refused_drop");
    player.inventory().set_stack(0, stack.clone());
    send(&player, &stack, &[Throw(2), Slot(0, 0), Slot(1, 2)]);
    assert_eq!(count_all(&[&player], &stack), 2);
    let player = creative_player("refused_hidden_drop");
    player.inventory().set_stack(0, stack.clone());
    send(&player, &stack, &[Slot(0, 0), Throw(2), Slot(1, 2)]);
    assert_eq!(count_all(&[&player], &stack), 0);
}

type Change<'a> = &'a dyn Fn(&Arc<Player>);

/// What can happen to the player between the two packets of a move.
#[test]
fn a_change_of_the_player_during_a_creative_move_doubles_no_hidden_data() {
    let _serial = start();
    let _runtime = support::RUNTIME.enter();
    let nether = support::server().create_world("hidden_stacks".to_owned(), Dimension::THE_NETHER);
    let game_mode = |player: &Arc<Player>| {
        assert!(player.set_gamemode(GameMode::Survival));
        // The server refuses the packets of a player that is not in creative mode.
        let packet = SSetCreativeSlot::new(HOTBAR, ItemStackSerializer::from(empty()));
        if let ClientPlatform::Java(client) = player.client.as_ref() {
            assert!(client.handle_set_creative_slot(player, packet).is_err());
        }
        assert!(player.set_gamemode(GameMode::Creative));
    };
    let death = |player: &Arc<Player>| {
        player.kill();
        assert!(player.living_entity.dead.load(Ordering::Relaxed));
        assert!(hotbar(player, 0).is_empty() && hotbar(player, 1).is_empty());
    };
    let dimension = |player: &Arc<Player>| {
        let position = Vector3::new(8.0, 100.0, 8.0);
        let teleport = player.teleport_world(nether.clone(), position, None, None);
        support::RUNTIME.block_on(teleport);
        assert!(Arc::ptr_eq(&player.world(), &nether));
    };
    let changes: [(&str, Change); 3] = [
        ("mode", &game_mode),
        ("death", &death),
        ("dimension", &dimension),
    ];
    let orders: &[&[Click]] = &[
        &[Slot(0, 0), Slot(1, 2), Slot(2, 2)],
        &[Slot(1, 2), Slot(0, 0), Slot(2, 2)],
        &[Slot(0, 0), Throw(2), Throw(2)],
        &[Throw(2), Slot(0, 0), Slot(1, 2)],
    ];
    let stack = read(STONE);
    for (name, change) in changes {
        for (order, clicks) in orders.iter().enumerate() {
            for at in 0..=clicks.len() {
                clear_drops();
                // A change of the dimension waits for the packet writer.
                let player = support::player_with_writer(&format!("{name}_{order}_{at}"));
                let player = in_creative_mode(player);
                player.inventory().set_stack(0, stack.clone());
                send(&player, &stack, &clicks[..at]);
                change(&player);
                send(&player, &stack, &clicks[at..]);
                let count = count_all(&[&player], &stack);
                assert_eq!(count, 2, "{name} before click {at} of {clicks:?}");
                support::RUNTIME.block_on(player.remove(false));
            }
        }
    }
    clear_drops();
}

/// A player leaves, and a packet of the old connection still runs after the save. The save and the
/// world have one stack together, and the next connection gets nothing from the old one.
#[test]
fn a_disconnect_during_a_creative_move_doubles_no_hidden_data() {
    let _serial = start();
    let stack = read(STONE);
    let orders: &[&[Click]] = &[
        &[Slot(0, 0), Slot(1, 2), Slot(2, 2)],
        &[Slot(1, 2), Slot(0, 0), Slot(2, 2)],
        &[Slot(0, 0), Throw(2), Throw(2)],
        &[Throw(2), Slot(0, 0), Throw(2)],
    ];
    for (order, clicks) in orders.iter().enumerate() {
        for at in 0..=clicks.len() {
            clear_drops();
            let player = creative_player(&format!("leaver_{order}_{at}"));
            player.inventory().set_stack(0, stack.clone());
            send(&player, &stack, &clicks[..at]);
            // No test player watches a chunk, so the leave unloads the drops.
            let dropped = count_in(&everywhere(&[]), &stack);
            clear_drops();
            support::RUNTIME.block_on(player.remove(false));
            let mut save = NbtCompound::new();
            player.inventory().write_nbt(&mut save);
            send(&player, &stack, &clicks[at..]);

            let again = creative_player(&format!("again_{order}_{at}"));
            again.inventory().read_nbt_non_mut(&save);
            let count = dropped + count_all(&[&again], &stack);
            // The memory of a connection ends with it, and a player that left throws nothing.
            let is_in_memory = matches!(&clicks[..at], [Slot(0, 0)]);
            let expected = if is_in_memory { 0 } else { 2 };
            assert_eq!(count, expected, "{clicks:?} at {at}");
        }
    }
    clear_drops();
}

/// The first hotbar slot in the screen of a chest with 27 slots.
const CHEST_HOTBAR: i32 = 54;

/// The cursor of the server and an open chest are places too.
#[test]
fn an_open_container_doubles_no_hidden_data() {
    let _serial = start();
    let stack = read(STONE);
    for (order, at_cursor) in [("chest", false), ("cursor", true)] {
        clear_drops();
        let player = creative_player(&format!("container_{order}"));
        player.inventory().set_stack(0, stack.clone());
        player.inventory().set_stack(1, stack.clone());
        send(&player, &stack, &[Slot(1, 0)]);
        let chest = Arc::new(SimpleInventory::new(27));
        let screen = Arc::new(Mutex::new(create_generic_9x3(
            1,
            player.inventory(),
            chest.clone(),
            player.as_ref(),
        )));
        player.open_handled_screen_direct(screen.clone(), &TextComponent::text("chest"));
        let click = |slot, action| {
            let mut screen = screen.lock().unwrap();
            screen.on_slot_click(slot, 0, action, player.as_ref());
        };
        if at_cursor {
            click(CHEST_HOTBAR, SlotActionType::Pickup);
        } else {
            click(CHEST_HOTBAR, SlotActionType::QuickMove);
        }
        assert!(hotbar(&player, 0).is_empty());
        // One of the two stacks is in the memory, the other one in the chest or on the cursor.
        send(&player, &stack, &[Slot(2, 2), Slot(3, 2), Slot(0, 2)]);
        let count = |players: &[&Arc<Player>]| {
            let mut stacks = everywhere(players);
            stacks.extend((0..27).map(|slot| chest.get_stack(slot)));
            let cursor = screen.lock().unwrap().get_behaviour().cursor_stack.clone();
            stacks.push(cursor.lock().unwrap().clone());
            count_in(&stacks, &stack)
        };
        assert_eq!(count(&[&player]), 4, "{order}");
        player.close_handled_screen();
        send(&player, &stack, &[Slot(4, 2), Throw(2)]);
        assert_eq!(count(&[&player]), 4, "{order}");
    }
    clear_drops();
}

/// Another player takes the drop before or after the packet that joins the hidden data with it.
#[test]
fn a_drop_that_another_player_takes_doubles_no_hidden_data() {
    let _serial = start();
    for item in [BACKPACK, STONE] {
        let stack = read(item);
        let count = shown(&stack).item_count;
        for (order, clicks) in [
            [Throw(count), Slot(0, 0), Throw(count)],
            [Slot(0, 0), Throw(count), Throw(count)],
        ]
        .iter()
        .enumerate()
        {
            for at in 1..=clicks.len() {
                clear_drops();
                let owner = creative_player(&format!("owner_{count}_{order}_{at}"));
                let other = creative_player(&format!("other_{count}_{order}_{at}"));
                owner.inventory().set_stack(0, stack.clone());
                send(&owner, &stack, &clicks[..at]);
                let entities = support::world().entities.load_full();
                for entity in entities.iter() {
                    if let Some(item) = entity.get_item_entity() {
                        item.insert_into(|mut stack| {
                            other.inventory().insert_stack_anywhere(&mut stack);
                            stack
                        });
                    }
                }
                send(&owner, &stack, &clicks[at..]);
                let count = count_all(&[&owner, &other], &stack);
                let expected = usize::from(stack.item_count);
                assert_eq!(count, expected, "{item} {clicks:?} at {at}");
            }
        }
    }
    clear_drops();
}

/// The drops of a death and a command take a stack out of its slot on another thread, while a
/// creative packet empties the same slot.
#[test]
fn a_stack_that_leaves_its_slot_during_a_creative_click_stays_one() {
    let _serial = start();
    let player = creative_player("unread_racer");
    let stack = read(STONE);
    let barrier = Barrier::new(2);
    let rounds = 1500;
    std::thread::scope(|scope| {
        let taker = scope.spawn(|| {
            let mut taken = Vec::new();
            for round in 0..rounds {
                barrier.wait();
                // Different moments of the click.
                for _ in 0..(round % 50) * 200 {
                    std::hint::spin_loop();
                }
                taken.push(player.inventory().remove_stack(0));
                barrier.wait();
                barrier.wait();
            }
            taken
        });
        let mut left = Vec::new();
        for _ in 0..rounds {
            player.inventory().set_stack(0, stack.clone());
            barrier.wait();
            send(&player, &stack, &[Slot(0, 0)]);
            barrier.wait();
            // Empties the memory.
            send(&player, &stack, &[Slot(1, 2), Slot(2, 2)]);
            left.push([0, 1, 2].map(|index| hotbar(&player, index)));
            for index in 0..3 {
                player.inventory().set_stack(index, empty());
            }
            barrier.wait();
        }
        for (round, taken) in taker.join().unwrap().into_iter().enumerate() {
            let [first, second, third] = left[round].clone();
            let count = count_in(&[taken, first, second, third], &stack);
            assert_eq!(count, 2, "round {round}");
        }
    });
}

/// An anvil and a grindstone use both inputs and give one item, on which each enchantment is once.
#[test]
fn an_anvil_and_a_grindstone_double_no_unread_enchantment() {
    let _serial = start();
    let player = creative_player("unread_enchanter");
    let sword = |enchantments: &str| {
        read(&format!(
            r#"id:"minecraft:iron_sword",count:1,components:{{"minecraft:enchantments":{enchantments}}}"#
        ))
    };
    let saved = |stack: &ItemStack| {
        let saved = stack.to_nbt().unwrap();
        let components = saved.get_compound("components").unwrap();
        components.get("minecraft:enchantments").cloned()
    };
    let take = |screen: &mut dyn ScreenHandler, slots: &SimpleInventory| {
        screen.on_slot_click(2, 0, SlotActionType::Pickup, player.as_ref());
        assert!((0..3).all(|slot| slots.get_stack(slot).is_empty()));
        let cursor = screen.get_behaviour().cursor_stack.clone();
        std::mem::replace(&mut *cursor.lock().unwrap(), empty())
    };

    let slots = Arc::new(SimpleInventory::new(3));
    let mut anvil = AnvilScreenHandler::new(1, player.inventory(), slots.clone());
    for (left, right, expected) in [
        (
            r#"{"minecraft:sharpness":1,"gone:x":4}"#,
            r#"{"minecraft:sharpness":1,"minecraft:unbreaking":2,"gone:x":4}"#,
            r#"{"minecraft:sharpness":2,"minecraft:unbreaking":2,"gone:x":4}"#,
        ),
        // A level that does not load gives way to one that the game sets, by any name.
        (
            r#"{"sharpness":999,"gone:x":4}"#,
            r#"{"minecraft:sharpness":1}"#,
            r#"{"minecraft:sharpness":1,"gone:x":4}"#,
        ),
    ] {
        slots.set_stack(0, sword(left));
        slots.set_stack(1, sword(right));
        anvil.update_result_slot();
        let result = take(&mut anvil, &slots);
        assert_eq!(saved(&result), parse_snbt(expected));
        // The next load gives the same.
        let again = ItemStack::read_item_stack(&result.to_nbt().unwrap()).unwrap();
        assert!(again.are_equal(&result));
    }

    let mut grindstone = GrindstoneScreenHandler::new(1, player.inventory(), slots.clone());
    for (left, right, expected) in [
        (
            r#"{"minecraft:sharpness":1,"gone:x":4}"#,
            r#"{"minecraft:sharpness":1,"gone:x":4}"#,
            None,
        ),
        (
            r#"{"minecraft:vanishing_curse":1,"gone:x":4}"#,
            r#"{"minecraft:vanishing_curse":1,"gone:x":4}"#,
            parse_snbt(r#"{"minecraft:vanishing_curse":1}"#),
        ),
    ] {
        slots.set_stack(0, sword(left));
        slots.set_stack(1, sword(right));
        grindstone.create_result();
        let result = take(&mut grindstone, &slots);
        assert_eq!((result.item_count, saved(&result)), (1, expected));
    }
}
