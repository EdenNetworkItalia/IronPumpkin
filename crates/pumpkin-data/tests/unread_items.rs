//! Saved items and components that this server cannot use stay on their stack. The registries
//! freeze once per process, so this file is its own test binary.
#![expect(clippy::unwrap_used, reason = "test assertions")]

use std::sync::Once;
use std::time::{Duration, Instant};

use pumpkin_data::Enchantment;
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::{
    AttributeModifiersImpl, BundleContentsImpl, ChargedProjectilesImpl, ContainerImpl, DamageImpl,
    DataComponentImpl, EnchantmentsImpl, ItemNameImpl, PotionContentsImpl, SignTextFrontImpl,
    strip_for_client,
};
use pumpkin_data::dynamic;
use pumpkin_data::dynamic_registries::{self, DataComponentTypeDefinition};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::nesting::MAX_ITEM_NESTING;
use pumpkin_data::item_stack::{ItemStack, for_client};
use pumpkin_nbt::Nbt;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::snbt::{parse_snbt, to_snbt};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::text::TextComponent;

const BACKPACK: &str =
    r#"{id:"gone:backpack",count:3,components:{"gone:charge":5,"minecraft:custom_data":{a:1}}}"#;
const POUCH: &str = r#"{id:"gone:pouch"}"#;

fn frozen() {
    static FREEZE: Once = Once::new();
    FREEZE.call_once(|| {
        dynamic_registries::register_data_component_type(DataComponentTypeDefinition {
            name: "here:level".to_owned(),
            persistent: true,
            validate: |value| value.extract_int().is_some(),
            raw: None,
        })
        .unwrap();
        dynamic::freeze().unwrap();
    });
}

fn compound(snbt: &str) -> NbtCompound {
    parse_snbt(snbt)
        .unwrap()
        .extract_compound()
        .unwrap()
        .clone()
}

fn read(snbt: &str) -> ItemStack {
    frozen();
    ItemStack::read_item_stack(&compound(snbt)).unwrap()
}

/// A stone with these components.
fn stone(components: &str) -> ItemStack {
    read(&format!(
        r#"{{id:"minecraft:stone",count:1,components:{{{components}}}}}"#
    ))
}

fn saved_components(stack: &ItemStack) -> NbtCompound {
    stack
        .to_nbt()
        .unwrap()
        .get_compound("components")
        .unwrap()
        .clone()
}

#[test]
fn an_unknown_item_is_a_placeholder_with_its_record() {
    let stack = read(BACKPACK);
    assert!(stack.is_unknown());
    assert_eq!(stack.item_count, 1);
    assert_eq!(stack.get_max_stack_size(), 1);
    assert!(stack.patch.is_empty() && stack.custom_components.is_empty());
    assert_eq!(stack.to_nbt(), Some(compound(BACKPACK)));

    // It moves as a whole, also with a count that a plugin or a command sets.
    let mut source = stack;
    let mut moved = source.split(1);
    assert!(source.is_empty() && source.to_nbt().is_none());
    moved.set_count(7);
    assert_eq!(moved.to_nbt(), Some(compound(BACKPACK)));

    // The slot number belongs to the list of the holder.
    let mut listed = compound(BACKPACK);
    listed.put_byte("Slot", 4);
    let listed = ItemStack::read_item_stack(&listed).unwrap();
    assert_eq!(listed.to_nbt(), Some(compound(BACKPACK)));

    // A command and a plugin get no placeholder.
    assert!(ItemStack::read_whole_item_stack(&compound(BACKPACK)).is_none());
}

#[test]
fn a_record_that_is_no_item_stays() {
    for saved in [
        "{id:5,count:2,components:{}}",
        r#"{count:2,components:{"minecraft:damage":1}}"#,
        r#"{id:"minecraft:stone",count:2,components:"nope"}"#,
    ] {
        assert_eq!(read(saved).to_nbt(), Some(compound(saved)), "{saved}");
    }
    // The id of the placeholder is no item that a save can name.
    for saved in [
        r#"{id:"ironpumpkin:unknown_item",count:1,components:{"gone:charge":5}}"#,
        r#"{id:"minecraft:bundle",count:1,components:{"minecraft:bundle_contents":[{id:"ironpumpkin:unknown_item",count:4}]}}"#,
    ] {
        assert_eq!(read(saved).to_nbt(), Some(compound(saved)), "{saved}");
    }
    // An empty slot has nothing to keep.
    for saved in ["{}", r#"{id:""}"#, "{Slot:3b}"] {
        assert!(ItemStack::read_item_stack(&compound(saved)).is_none());
    }
}

#[test]
fn an_unknown_item_stays_inside_a_component() {
    let bundle = format!(r#""minecraft:bundle_contents":[{BACKPACK},{{id:"minecraft:dirt"}}]"#);
    let mut stack = stone(&bundle);
    assert_eq!(saved_components(&stack), compound(&format!("{{{bundle}}}")));
    // A change of the bundle keeps it.
    stack
        .edit_data_component(|bundle: &mut BundleContentsImpl| {
            assert!(bundle.items[0].is_unknown());
            bundle.items.truncate(1);
        })
        .unwrap();
    let expected = format!(r#"{{"minecraft:bundle_contents":[{BACKPACK}]}}"#);
    assert_eq!(saved_components(&stack), compound(&expected));

    let container = format!(r#""minecraft:container":[{{slot:3,item:{BACKPACK}}}]"#);
    let stack = stone(&container);
    let slots = stack.get_data_component::<ContainerImpl>().unwrap();
    assert!(slots.items[0].0 == 3 && slots.items[0].1.is_unknown());
    assert_eq!(
        saved_components(&stack),
        compound(&format!("{{{container}}}"))
    );

    let crossbow = format!(r#""minecraft:charged_projectiles":[{BACKPACK}]"#);
    let stack = stone(&crossbow);
    let loaded = stack
        .get_data_component::<ChargedProjectilesImpl>()
        .unwrap();
    assert!(loaded.item_copies()[0].is_unknown());
    assert_eq!(
        saved_components(&stack),
        compound(&format!("{{{crossbow}}}"))
    );

    // The short form of a template is the same stack.
    let stack = stone(r#""minecraft:bundle_contents":["gone:pouch"]"#);
    let expected = format!(r#"{{"minecraft:bundle_contents":[{POUCH}]}}"#);
    assert_eq!(saved_components(&stack), compound(&expected));
}

/// The entry `5` is no stack, so the bundle keeps its saved form until its value changes, and the
/// entry then. Both unknown items look the same to a client.
#[test]
fn another_unknown_item_changes_a_partly_read_bundle() {
    let mut stack = stone(&format!(r#""minecraft:bundle_contents":[{BACKPACK},5]"#));
    let pouch = read(POUCH);
    stack
        .edit_data_component(|bundle: &mut BundleContentsImpl| bundle.items[0] = pouch)
        .unwrap();
    let expected = format!(r#"{{"minecraft:bundle_contents":[{POUCH},5]}}"#);
    assert_eq!(saved_components(&stack), compound(&expected));
}

#[test]
fn a_component_that_does_not_load_stays_until_the_game_replaces_it() {
    let unread = r#""gone:charge":{a:1},"!gone:mark":{},"minecraft:gone":2,"minecraft:damage":-1,"here:level":"high""#;
    let stack = stone(&format!(r#"{unread},"minecraft:repair_cost":4"#));
    assert_eq!(stack.get_repair_cost(), 4);
    assert_eq!(stack.patch.len(), 1);
    assert!(stack.custom_components.is_empty());
    let expected = compound(&format!(r#"{{{unread},"minecraft:repair_cost":4}}"#));
    assert_eq!(saved_components(&stack), expected);
    let again = ItemStack::read_item_stack(&stack.to_nbt().unwrap()).unwrap();
    assert!(again.are_equal(&stack));

    let has = |stack: &ItemStack, name: &str| saved_components(stack).get(name).cloned();
    let mut set = stack.clone();
    set.set_data_component(DamageImpl { damage: 3 });
    assert_eq!(has(&set, "minecraft:damage"), Some(NbtTag::Int(3)));
    set.remove_data_component(DataComponent::Damage);
    assert_eq!(has(&set, "minecraft:damage"), None);
    assert!(has(&set, "gone:charge").is_some());

    let mut removed = stack.clone();
    removed.remove_data_component(DataComponent::Damage);
    assert_eq!(has(&removed, "minecraft:damage"), None);

    let level = dynamic_registries::data_component_type_by_name("here:level").unwrap();
    let mut mod_value = stack;
    mod_value.set_custom_component(level.id, NbtTag::Int(2));
    assert_eq!(has(&mod_value, "here:level"), Some(NbtTag::Int(2)));
    mod_value.remove_custom_component(level.id);
    assert_eq!(has(&mod_value, "here:level"), None);
}

#[test]
fn an_edit_replaces_an_unread_component_only_when_it_changes_the_value() {
    let sword = r#"{id:"minecraft:diamond_sword",count:1,components:{"minecraft:enchantments":7}}"#;
    let mut stack = read(sword);
    stack.edit_data_component(|value: &mut EnchantmentsImpl| value.enchantment.to_mut().clear());
    assert_eq!(stack.to_nbt(), Some(compound(sword)));
    stack.enchant(&Enchantment::SHARPNESS, 2);
    let expected = compound(r#"{"minecraft:enchantments":{"minecraft:sharpness":2}}"#);
    assert_eq!(saved_components(&stack), expected);
}

#[test]
fn stacks_with_other_raw_parts_do_not_merge() {
    let one = stone(r#""gone:charge":1"#);
    let two = stone(r#""gone:charge":2"#);
    let none = stone("");
    assert!(one.are_items_and_components_equal(&one.clone()));
    assert!(!one.are_items_and_components_equal(&two));
    assert!(!one.are_items_and_components_equal(&none));
    assert!(!none.are_items_and_components_equal(&one));
    assert!(!read(BACKPACK).are_items_and_components_equal(&read(POUCH)));
}

#[test]
fn a_raw_part_does_not_reach_a_new_stack() {
    let stack = stone(r#""gone:charge":1,"minecraft:repair_cost":4"#);
    let kept = Some(NbtTag::Int(1));
    // All components go to the new item, and with them the ones that did not load.
    let transmuted = stack.transmute_copy(&Item::DIRT, 1);
    assert_eq!(
        saved_components(&transmuted).get("gone:charge").cloned(),
        kept
    );
    let part = stack.copy_with_count(1);
    assert_eq!(saved_components(&part).get("gone:charge").cloned(), kept);
    // A stack from an item and a patch gets none.
    let built = ItemStack::new_with_component(1, stack.item, stack.patch.clone());
    assert_eq!(saved_components(&built).get("gone:charge"), None);
}

#[test]
fn the_nbt_for_a_client_has_no_raw_part() {
    let inner = r#"{id:"minecraft:dirt",components:{"gone:charge":1,"minecraft:repair_cost":2}}"#;
    let stack = stone(&format!(
        r#""gone:charge":1,"minecraft:enchantments":{{"gone:x":1,"minecraft:sharpness":2}},"minecraft:bundle_contents":[{inner},{BACKPACK}]"#
    ));
    let shown = for_client(|| stack.to_nbt()).unwrap();
    let expected = compound(
        r#"{id:"minecraft:stone",count:1,components:{"minecraft:enchantments":{"minecraft:sharpness":2},"minecraft:bundle_contents":[{id:"minecraft:dirt",components:{"minecraft:repair_cost":2}},{id:"minecraft:debug_stick"}]}}"#,
    );
    assert_eq!(shown, expected);
    assert!(saved_components(&stack).has("gone:charge"));
}

/// The hash of a nested stack names the item that the client has.
#[test]
fn an_unknown_item_has_the_hash_of_its_display_item() {
    frozen();
    let hash = |item: &str| {
        let bundle = stone(&format!(r#""minecraft:bundle_contents":[{item}]"#));
        bundle
            .get_data_component::<BundleContentsImpl>()
            .unwrap()
            .get_hash()
    };
    assert_eq!(hash(BACKPACK), hash(r#"{id:"minecraft:debug_stick"}"#));
}

/// The data of a mob with an effect, an attribute, a passenger and an item of an absent mod.
const MOB: &str = r#"HasNectar:1b,active_effects:[{id:"gone:glow",duration:9},{id:"minecraft:speed",duration:5,hidden_effect:{id:"gone:slow",duration:7}}],attributes:[{id:"gone:luck",base:1d},{id:"minecraft:armor",base:2d}],Passengers:[{id:"gone:rider"},{id:"minecraft:cow"}],equipment:{mainhand:{id:"minecraft:stone",count:2,components:{"gone:charge":1}},head:{id:"gone:hat",count:1}},plugin:{id:"gone:free",a:1}"#;
/// [`MOB`] for a client.
const SHOWN_MOB: &str = r#"HasNectar:1b,active_effects:[{id:"minecraft:speed",duration:5}],attributes:[{id:"minecraft:armor",base:2d}],Passengers:[{id:"minecraft:cow"}],equipment:{mainhand:{id:"minecraft:stone",count:2,components:{}},head:{id:"minecraft:debug_stick",count:1,components:{}}},plugin:{id:"gone:free",a:1}"#;

/// Components with saved data of entities and block entities, and what a client gets of them.
fn holders() -> [(String, String); 5] {
    let occupant =
        |entity: &str| format!("{{entity_data:{{{entity}}},ticks_in_hive:1,min_ticks_in_hive:2}}");
    let bee = |mob: &str| occupant(&format!(r#"id:"minecraft:bee",{mob}"#));
    let absent = occupant(r#"id:"gone:bee",a:1"#);
    [
        (
            format!(r#""minecraft:entity_data":{{id:"minecraft:pig",{MOB}}}"#),
            format!(r#""minecraft:entity_data":{{id:"minecraft:pig",{SHOWN_MOB}}}"#),
        ),
        (
            format!(r#""minecraft:bucket_entity_data":{{{MOB}}}"#),
            format!(r#""minecraft:bucket_entity_data":{{{SHOWN_MOB}}}"#),
        ),
        (
            format!(r#""minecraft:bees":[{},{absent}]"#, bee(MOB)),
            format!(r#""minecraft:bees":[{}]"#, bee(SHOWN_MOB)),
        ),
        (
            format!(
                r#""minecraft:block_entity_data":{{id:"minecraft:beehive",bees:[{absent},{}]}}"#,
                bee(MOB)
            ),
            format!(
                r#""minecraft:block_entity_data":{{id:"minecraft:beehive",bees:[{}]}}"#,
                bee(SHOWN_MOB)
            ),
        ),
        (
            r#""minecraft:block_entity_data":{id:"minecraft:mob_spawner",SpawnData:{entity:{id:"gone:mob"}},SpawnPotentials:[{weight:1,data:{entity:{id:"gone:mob"}}},{weight:2,data:{entity:{id:"minecraft:pig"}}}],Items:[{Slot:3b,id:"gone:backpack",count:3},{Slot:4b,id:"minecraft:dirt"}],components:{"gone:charge":1,"minecraft:enchantments":{"gone:x":1,"minecraft:sharpness":2}}}"#.to_owned(),
            r#""minecraft:block_entity_data":{id:"minecraft:mob_spawner",SpawnPotentials:[{weight:2,data:{entity:{id:"minecraft:pig"}}}],Items:[{Slot:3b,id:"minecraft:debug_stick",count:1,components:{}},{Slot:4b,id:"minecraft:dirt"}],components:{"minecraft:enchantments":{"minecraft:sharpness":2}}}"#.to_owned(),
        ),
    ]
}

/// The save keeps the whole data, a client gets none of the entries of an absent mod, also when
/// the item is inside of another one, and the hash is the one that the client computes.
#[test]
fn holder_data_in_an_item_reaches_a_client_without_the_entries_of_an_absent_mod() {
    for (saved, shown) in holders() {
        let nest = |component: &str| {
            format!(
                r#""minecraft:container":[{{slot:0,item:{{id:"minecraft:stone",components:{{{component}}}}}}}]"#
            )
        };
        for (saved, shown) in [(saved.clone(), shown.clone()), (nest(&saved), nest(&shown))] {
            let stack = stone(&saved);
            assert_eq!(saved_components(&stack), compound(&format!("{{{saved}}}")));
            let written = for_client(|| saved_components(&stack));
            assert_eq!(written, compound(&format!("{{{shown}}}")), "{saved}");
            let hash = |stack: &ItemStack| stack.patch[0].1.as_ref().unwrap().get_hash();
            assert_eq!(hash(&stack), hash(&stone(&shown)), "{saved}");
        }
    }
}

#[test]
fn a_copy_of_a_picked_block_gets_no_raw_part() {
    let container = format!(
        r#""minecraft:container":[{{slot:3,item:{BACKPACK}}},{{slot:4,item:{{id:"minecraft:dirt",components:{{"gone:charge":1,"minecraft:repair_cost":2}}}}}}]"#
    );
    let copy = stone(&container).without_unread();
    let expected = r#"{"minecraft:container":[{slot:3,item:{id:"minecraft:debug_stick"}},{slot:4,item:{id:"minecraft:dirt",components:{"minecraft:repair_cost":2}}}]}"#;
    assert_eq!(saved_components(&copy), compound(expected));
    let plain = stone(r#""minecraft:repair_cost":4"#);
    assert!(plain.clone().without_unread().are_equal(&plain));
}

/// An item of the hive, chest or mob `level` with the item `inner` in it.
type Wrap = fn(NbtCompound) -> NbtCompound;

fn item(id: &str, component: &str, value: NbtTag) -> NbtCompound {
    let mut components = NbtCompound::new();
    components.put(component, value);
    let mut item = NbtCompound::new();
    item.put_string("id", id.to_owned());
    item.put_int("count", 1);
    item.put_compound("components", components);
    item
}

fn holder(id: &str, items: NbtCompound) -> NbtCompound {
    let mut data = NbtCompound::new();
    data.put_string("id", id.to_owned());
    data.put_list("Items", vec![NbtTag::Compound(items)]);
    data
}

fn hive(inner: NbtCompound) -> NbtCompound {
    let mut bee = compound("{ticks_in_hive:1,min_ticks_in_hive:2}");
    bee.put_compound("entity_data", holder("minecraft:bee", inner));
    let bees = NbtTag::List(vec![NbtTag::Compound(bee)]);
    item("minecraft:beehive", "minecraft:bees", bees)
}

fn chest(inner: NbtCompound) -> NbtCompound {
    let data = NbtTag::Compound(holder("minecraft:chest", inner));
    item("minecraft:chest", "minecraft:block_entity_data", data)
}

fn spawn_egg(inner: NbtCompound) -> NbtCompound {
    let mut rider = holder("minecraft:donkey", inner);
    for _ in 0..3 {
        let mut vehicle = compound(r#"{id:"minecraft:pig"}"#);
        vehicle.put_list("Passengers", vec![NbtTag::Compound(rider)]);
        rider = vehicle;
    }
    let data = NbtTag::Compound(rider);
    item("minecraft:pig_spawn_egg", "minecraft:entity_data", data)
}

fn shulker_box(inner: NbtCompound) -> NbtCompound {
    let mut slot = compound("{slot:0}");
    slot.put("item", template(inner));
    let slots = NbtTag::List(vec![NbtTag::Compound(slot)]);
    item("minecraft:shulker_box", "minecraft:container", slots)
}

fn bundle(inner: NbtCompound) -> NbtCompound {
    let items = NbtTag::List(vec![template(inner)]);
    item("minecraft:bundle", "minecraft:bundle_contents", items)
}

fn named(mut inner: NbtCompound) -> NbtCompound {
    inner.put_string("action", "show_item".to_owned());
    let mut name = compound(r#"{text:"a"}"#);
    name.put_compound("hover_event", inner);
    let name = NbtTag::Compound(name);
    item("minecraft:stone", "minecraft:custom_name", name)
}

const WRAPS: [Wrap; 6] = [hive, chest, spawn_egg, shulker_box, bundle, named];

/// The saved form of a template, which leaves out a count of 1.
fn template(mut item: NbtCompound) -> NbtTag {
    if item.get_numeric_int("count") == Some(1) {
        item.child_tags.remove("count");
    }
    NbtTag::Compound(item)
}

/// `levels` items inside each other. The innermost one is of an absent mod.
fn nested(levels: usize, wrap: impl Fn(usize) -> Wrap) -> NbtCompound {
    (0..levels).fold(compound(BACKPACK), |inner, level| wrap(level)(inner))
}

/// The number of saved items inside each other.
fn item_depth(tag: &NbtTag) -> usize {
    let inner = match tag {
        NbtTag::Compound(data) => data.child_tags.values().map(item_depth).max(),
        NbtTag::List(entries) => entries.iter().map(item_depth).max(),
        _ => None,
    };
    let is_item = tag
        .extract_compound()
        .is_some_and(|data| data.has("components") && data.has("id"));
    inner.unwrap_or(0) + usize::from(is_item)
}

/// A hive in a hive, and each other way to nest items, costs no more per level: a client can send
/// such a stack, and the server reads, filters, hashes and saves it under the lock of a screen.
/// A client gets the levels that the nesting limit allows.
#[test]
fn nested_items_cost_linear_time() {
    frozen();
    let mut nests: Vec<_> = WRAPS
        .iter()
        .map(|&wrap| nested(80, move |_| wrap))
        .collect();
    nests.push(nested(80, |level| WRAPS[level % WRAPS.len()]));
    nests.push(nested(80, |level| WRAPS[level % 4]));
    for saved in nests {
        let start = Instant::now();
        let stack = ItemStack::read_item_stack(&saved).unwrap();
        let shown = NbtTag::Compound(for_client(|| stack.to_nbt()).unwrap());
        for (_, value) in &stack.patch {
            std::hint::black_box(value.as_ref().unwrap().get_hash());
        }
        assert_eq!(stack.to_nbt().as_ref(), Some(&saved));
        let time = start.elapsed();
        assert!(
            time < Duration::from_secs(2),
            "{time:?} for {}",
            to_snbt(&shown)
        );

        assert!(!to_snbt(&shown).contains("gone:"));
        let limit = usize::try_from(MAX_ITEM_NESTING).unwrap();
        // A stack counts its own levels, and then those in its holder data.
        assert!(item_depth(&shown) <= 2 * limit, "{}", item_depth(&shown));
    }
}

/// The filter for a client reads the texts in holder data. Each hover event in such a text can show
/// an item with another one, and the filter reads at most four of them.
#[test]
fn a_client_gets_few_items_inside_each_other_in_the_texts_of_holder_data() {
    frozen();
    for (levels, is_sent) in [(4, true), (5, false)] {
        let inner = (0..levels).fold(compound(r#"{id:"minecraft:dirt"}"#), |inner, _| {
            named(inner)
        });
        let saved = chest(inner);
        let stack = ItemStack::read_item_stack(&saved).unwrap();
        let shown = to_snbt(&NbtTag::Compound(for_client(|| stack.to_nbt()).unwrap()));
        assert_eq!(shown.contains("minecraft:dirt"), is_sent, "{shown}");
        assert_eq!(stack.to_nbt(), Some(saved));
    }
}

/// A bee with a hat of an absent mod, in a hive, in the data of another holder: the hive item has
/// no unknown component, so only a walk through its bees finds the hat.
#[test]
fn a_hive_in_holder_data_gives_no_unknown_item_to_a_client() {
    frozen();
    let bee = r#"{entity_data:{id:"minecraft:bee",equipment:{head:{id:"gone:hat",count:1}}},ticks_in_hive:1,min_ticks_in_hive:2}"#;
    let hive = compound(&format!(
        r#"{{id:"minecraft:beehive",count:1,components:{{"minecraft:bees":[{bee}]}}}}"#
    ));
    for saved in [chest(hive.clone()), spawn_egg(hive.clone()), hive] {
        let mut tag = holder("minecraft:chest", saved.clone());
        strip_for_client(&mut tag);
        let stack = ItemStack::read_item_stack(&saved).unwrap();
        assert_eq!(stack.to_nbt(), Some(saved));
        for shown in [tag, for_client(|| stack.to_nbt()).unwrap()] {
            let shown = to_snbt(&NbtTag::Compound(shown));
            assert!(shown.contains("minecraft:debug_stick"), "{shown}");
            assert!(!shown.contains("gone:"), "{shown}");
        }
    }
}

/// A template leaves out a count of 1, so an item in holder data can be an id alone.
#[test]
fn an_item_without_a_count_in_holder_data_is_stripped() {
    frozen();
    let stick = r#"{id:"minecraft:debug_stick",count:1,components:{}}"#;
    for (saved, shown) in [
        (
            r#"{sherds:{back:{id:"gone:sherd"},left:{id:"minecraft:brick"}}}"#,
            format!(r#"{{sherds:{{back:{stick},left:{{id:"minecraft:brick"}}}}}}"#),
        ),
        (
            r#"{sherds:["gone:sherd","minecraft:brick"]}"#,
            r#"{sherds:["minecraft:debug_stick","minecraft:brick"]}"#.to_owned(),
        ),
        (
            r#"{item:{id:"gone:sherd"}}"#,
            format!("{{item:{stick}}}"),
        ),
        (
            r#"{ChargedProjectiles:[{id:"gone:arrow"},{id:"minecraft:arrow"}]}"#,
            format!(r#"{{ChargedProjectiles:[{stick},{{id:"minecraft:arrow"}}]}}"#),
        ),
        (
            r#"{potion_contents:{potion:"minecraft:swiftness",custom_effects:[{id:"gone:x"}]}}"#,
            r#"{potion_contents:{potion:"minecraft:swiftness"}}"#.to_owned(),
        ),
        (
            r#"{Items:[{Slot:1b},{Slot:2b,id:"minecraft:stone",components:{"minecraft:pot_decorations":{back:"gone:sherd"},"minecraft:charged_projectiles":["gone:arrow","minecraft:arrow"]}}]}"#,
            r#"{Items:[{Slot:1b},{Slot:2b,id:"minecraft:stone",components:{"minecraft:pot_decorations":{back:"minecraft:debug_stick"},"minecraft:charged_projectiles":["minecraft:debug_stick","minecraft:arrow"]}}]}"#.to_owned(),
        ),
        (
            r#"{"neoforge:attachments":{"gone:mana":1},"ironpumpkin:replaced_attachments":{"gone:x":1},Passengers:[{id:"minecraft:pig","neoforge:attachments":{"gone:mana":1}}]}"#,
            r#"{Passengers:[{id:"minecraft:pig"}]}"#.to_owned(),
        ),
    ] {
        let mut tag = compound(saved);
        strip_for_client(&mut tag);
        assert_eq!(tag, compound(&shown), "{saved}");
    }
}

/// A game action that changes one entry of a list or a map says nothing about the entry of an
/// absent mod. The game removes such an entry only with the whole component.
#[test]
fn a_change_of_a_component_keeps_the_entries_that_did_not_load() {
    let sword = |enchantments: &str| {
        read(&format!(
            r#"{{id:"minecraft:diamond_sword",count:1,components:{{"minecraft:enchantments":{enchantments}}}}}"#
        ))
    };
    let mut stack = sword(r#"{"minecraft:sharpness":2,"gone:x":1}"#);
    stack.enchant(&Enchantment::UNBREAKING, 3);
    let expected = sword(r#"{"minecraft:sharpness":2,"minecraft:unbreaking":3,"gone:x":1}"#);
    assert_eq!(saved_components(&stack), saved_components(&expected));
    // The stack is the one that the next load gives, so both merge.
    assert!(stack.are_equal(&expected));
    assert!(!stack.are_equal(&sword(
        r#"{"minecraft:sharpness":2,"minecraft:unbreaking":3}"#
    )));
    stack.edit_data_component(|value: &mut EnchantmentsImpl| value.enchantment.to_mut().clear());
    let rest = compound(r#"{"minecraft:enchantments":{"gone:x":1}}"#);
    assert_eq!(saved_components(&stack), rest);
    stack.remove_data_component(DataComponent::Enchantments);
    assert!(!to_snbt(&NbtTag::Compound(stack.to_nbt().unwrap())).contains("gone:"));

    // A line with a part that does not load is still the same line.
    let text = r#"{text:"b",hover_event:{action:"show_item",id:"gone:hat"}}"#;
    let mut lore = stone(&format!(r#""minecraft:lore":["a",{text},5]"#));
    lore.add_lore(TextComponent::text("c"));
    let expected = format!(r#"{{"minecraft:lore":["a",{text},"c",5]}}"#);
    assert_eq!(saved_components(&lore), compound(&expected));

    let modifier = |kind: &str, amount: &str| {
        format!(r#"{{type:"{kind}",id:"a:b",amount:{amount},operation:"add_value"}}"#)
    };
    let gone = modifier("gone:luck", "1.0d");
    let armor = modifier("minecraft:armor", "2.0d");
    let mut chestplate = stone(&format!(
        r#""minecraft:attribute_modifiers":[{gone},{armor}]"#
    ));
    chestplate.edit_data_component(|value: &mut AttributeModifiersImpl| {
        value.attribute_modifiers.to_mut()[0].amount = 3.0;
    });
    let armor = modifier("minecraft:armor", "3.0d");
    let expected = format!(r#"{{"minecraft:attribute_modifiers":[{armor},{gone}]}}"#);
    assert_eq!(saved_components(&chestplate), compound(&expected));

    // The list can also be a field of the component.
    let mut potion = stone(
        r#""minecraft:potion_contents":{potion:"gone:brew",custom_effects:[{id:"gone:glow",duration:9}]}"#,
    );
    potion.edit_data_component(|value: &mut PotionContentsImpl| value.custom_color = Some(7));
    let expected = r#"{"minecraft:potion_contents":{potion:"gone:brew",custom_color:7,custom_effects:[{id:"gone:glow",duration:9}]}}"#;
    assert_eq!(saved_components(&potion), compound(expected));
}

/// `ItemEnchantments.equals` compares maps, and a save gives its entries in any order.
#[test]
fn enchantments_in_another_order_are_equal() {
    let levels = [
        (&Enchantment::SHARPNESS, 2),
        (&Enchantment::UNBREAKING, 3),
        (&Enchantment::MENDING, 1),
    ];
    let sword = |levels: Vec<(&'static Enchantment, i32)>| {
        let mut stack = ItemStack::new(1, &Item::DIAMOND_SWORD);
        for (enchantment, level) in levels {
            stack.enchant(enchantment, level);
        }
        stack
    };
    let first = sword(levels.to_vec());
    assert!(first.are_equal(&sword(levels.into_iter().rev().collect())));
    assert!(!first.are_equal(&sword(levels[..2].to_vec())));
    assert!(!first.are_equal(&sword(vec![levels[0], levels[1], (levels[2].0, 2)])));
}

/// `SwingAnimationComponentSplitFix` makes two components of the old one.
#[test]
fn a_new_attack_animation_replaces_the_old_unreadable_one() {
    let mut stack = stone(r#""minecraft:swing_animation":5"#);
    let expected = r#"{"minecraft:attack_animation":5,"minecraft:interact_animation":5}"#;
    assert_eq!(saved_components(&stack), compound(expected));
    stack.remove_data_component(DataComponent::AttackAnimation);
    let expected = r#"{"!minecraft:attack_animation":{},"minecraft:interact_animation":5}"#;
    assert_eq!(saved_components(&stack), compound(expected));
}

/// A text of `levels` components, each in the `extra` of the one above.
fn extra_chain(levels: usize) -> NbtTag {
    (1..levels).fold(NbtTag::Compound(compound(r#"{text:"x"}"#)), |inner, _| {
        let mut outer = compound(r#"{text:"x"}"#);
        outer.put_list("extra", vec![inner]);
        NbtTag::Compound(outer)
    })
}

fn bytes(tag: &NbtTag) -> Vec<u8> {
    let mut root = NbtCompound::new();
    root.put("value", tag.clone());
    Nbt::new(String::new(), root).try_write().unwrap().to_vec()
}

/// Loads a stone with the component and saves it, twice. Returns what each save wrote.
fn saved_twice(name: &str, value: &NbtTag) -> [NbtTag; 2] {
    let mut saved = item("minecraft:stone", name, value.clone());
    std::array::from_fn(|_| {
        frozen();
        let stack = ItemStack::read_item_stack(&saved).unwrap();
        saved = stack.to_nbt().unwrap();
        let components = saved.get_compound("components").unwrap();
        components.get(name).unwrap().clone()
    })
}

fn assert_saved_unchanged(name: &str, value: &NbtTag) {
    for written in saved_twice(name, value) {
        assert_eq!(
            bytes(&written),
            bytes(value),
            "{name}: {}",
            to_snbt(&written)
        );
    }
}

/// A text that is nested past the text bounds, is no component, or is JSON in a string. Vanilla
/// reads the last one as literal text (`ComponentSerialization.CODEC`).
fn unusual_texts() -> [NbtTag; 4] {
    [
        extra_chain(200),
        NbtTag::Compound(compound("{zzz:1}")),
        NbtTag::Compound(compound(r#"{text:"a",extra:5}"#)),
        NbtTag::String(r#"{"text":"a","color":"red"}"#.into()),
    ]
}

#[test]
fn an_unreadable_name_or_lore_line_stays() {
    for text in unusual_texts() {
        assert_saved_unchanged("minecraft:custom_name", &text);
        assert_saved_unchanged("minecraft:item_name", &text);
        let lore = vec![NbtTag::String("good".into()), text];
        assert_saved_unchanged("minecraft:lore", &NbtTag::List(lore));
    }
}

/// `DataComponents.ITEM_NAME` holds a whole `Component`, as `CUSTOM_NAME` does.
#[test]
fn a_styled_item_name_keeps_all_of_its_text() {
    let plain = stone("");
    for name in [
        r#"{text:"a",color:"red"}"#,
        r#"{translate:"block.minecraft.stone",color:"gold"}"#,
        r#"{translate:"a.b",with:["c"]}"#,
        r#"{translate:"a.b",fallback:"f"}"#,
        r#"{translate:"a.b",extra:["c"]}"#,
        r#""Literal""#,
    ] {
        let value = parse_snbt(name).unwrap();
        // A name that loads is written again, so the order of its keys is free, as in vanilla.
        for written in saved_twice("minecraft:item_name", &value) {
            assert_eq!(written, value, "{}", to_snbt(&written));
        }
        let stack = stone(&format!(r#""minecraft:item_name":{name}"#));
        assert!(!stack.are_equal(&plain), "{name}");
        assert!(!plain.are_equal(&stack), "{name}");
    }
    let red = stone(r#""minecraft:item_name":{text:"a",color:"red"}"#);
    assert_eq!(red.get_hover_name(), "a");
    assert!(!red.are_equal(&stone(r#""minecraft:item_name":{text:"a",color:"blue"}"#)));
    // A translation key alone is the form of every item of the registry.
    let key = stone(r#""minecraft:item_name":{translate:"a.b"}"#);
    let name = key.get_data_component::<ItemNameImpl>().unwrap();
    assert_eq!(name.name, "a.b");
}

/// An item of a vanilla world holds the text of a sign in its components.
#[test]
fn a_sign_line_past_the_text_bounds_stays_on_the_item() {
    let mut text = compound(r#"{color:"red",has_glowing_text:0b}"#);
    let lines = vec![
        NbtTag::String("a".into()),
        extra_chain(200),
        NbtTag::String("".into()),
        NbtTag::String("".into()),
    ];
    text.put_list("messages", lines);
    let value = NbtTag::Compound(text);
    for name in ["minecraft:sign_text_front", "minecraft:sign_text_back"] {
        assert_saved_unchanged(name, &value);
    }
    frozen();
    let saved = item("minecraft:oak_sign", "minecraft:sign_text_front", value);
    let stack = ItemStack::read_item_stack(&saved).unwrap();
    let front = stack.get_data_component::<SignTextFrontImpl>().unwrap();
    assert_eq!(front.messages[1], "");
}

/// A client does not decode the style, so it gets the sign line without it.
#[test]
fn a_sign_line_with_a_bad_style_stays_off_the_client() {
    frozen();
    let mut side = compound(r#"{color:"red",has_glowing_text:0b}"#);
    let line = NbtTag::Compound(compound(
        r#"{text:"a",click_event:{action:"open_file",path:"a"}}"#,
    ));
    let mut lines = vec![NbtTag::String("".into()); 4];
    lines[0] = line;
    side.put_list("messages", lines);
    let value = NbtTag::Compound(side);
    let name = "minecraft:sign_text_front";
    let stack = ItemStack::read_item_stack(&item("minecraft:stone", name, value.clone())).unwrap();
    let sent = for_client(|| stack.to_nbt()).unwrap();
    let sent = sent.get_compound("components").unwrap();
    assert!(!to_snbt(sent.get(name).unwrap()).contains("open_file"));
    let saved = stack.to_nbt().unwrap();
    let saved = saved.get_compound("components").unwrap();
    assert_eq!(saved.get(name), Some(&value));
}
