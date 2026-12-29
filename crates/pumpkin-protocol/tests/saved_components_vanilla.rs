//! Saved item components against the vanilla 26.4.1 server classes: what stays of a value that
//! does not load in full, what a lock opens for, and what nested and unusual values cost and
//! send.
//!
//! Each line of `vanilla.txt` is a mode, a name or a lock, an input and what the server classes
//! give for it:
//! - `item`: a saved item, and the result of `ItemStack.CODEC` with `OK` or `PARTIAL`;
//! - `encw`: a saved `can_place_on` with a typed component, its saved form and its hash;
//! - `comp`: a saved component, `OK`, `PARTIAL` or `NONE`, its saved form, its hash and its bytes for
//!   a client;
//! - `unlock`: a lock, a key, and whether `LockCode.unlocksWith` accepts it.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout,
    reason = "test assertions"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::{BTreeMap, BTreeSet, HashMap};

use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::{
    CanBreakImpl, CanPlaceOnImpl, ContainerImpl, DataComponentImpl, LockImpl, MapDecorationsImpl,
    PotionContentsImpl, RepairableImpl, read_data,
};
use pumpkin_data::dynamic::ContentIds;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::{ItemStack, for_client};
use pumpkin_data::loaded_tags::{self, ResolvedTag};
use pumpkin_data::tag::{RegistryKey, Taggable, get_latest_map};
use pumpkin_data::{Block, Enchantment};
use pumpkin_nbt::MAX_NBT_DEPTH;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::snbt::{parse_snbt, to_snbt};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::data_component::{deserialize, serialize};
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::ser::NetworkWriteExt;
use pumpkin_util::text::TextComponent;

/// Adds data pack tags with one entry, "stone", to the built-in ones.
fn load_tags(added: &[(RegistryKey, &str, u16)]) {
    let mut tags = HashMap::new();
    for &(registry, name, id) in added {
        let resolved: &mut BTreeMap<_, _> = tags.entry(registry).or_insert_with(|| {
            get_latest_map(registry)
                .values()
                .map(|tag| {
                    let values = tag.values().iter().map(ToOwned::to_owned).collect();
                    let ids = tag.ids().to_vec();
                    (tag.name().to_owned(), ResolvedTag { values, ids })
                })
                .collect()
        });
        let tag = ResolvedTag {
            values: vec!["stone".to_owned()],
            ids: vec![id],
        };
        resolved.insert(name.to_owned(), tag);
    }
    loaded_tags::load(tags);
}

const VANILLA: &str = include_str!("saved_components_vanilla/vanilla.txt");

/// Counts the bytes that a thread allocates.
struct CountingAllocator;

thread_local! {
    static ALLOCATED: Cell<usize> = const { Cell::new(0) };
}

// SAFETY: every call goes to the system allocator unchanged.
unsafe impl GlobalAlloc for CountingAllocator {
    unsafe fn alloc(&self, layout: Layout) -> *mut u8 {
        // A thread that ends has no counter any more.
        let _ = ALLOCATED.try_with(|bytes| bytes.set(bytes.get() + layout.size()));
        // SAFETY: the caller upholds the contract of `GlobalAlloc::alloc`.
        unsafe { System.alloc(layout) }
    }

    unsafe fn dealloc(&self, ptr: *mut u8, layout: Layout) {
        // SAFETY: the caller upholds the contract of `GlobalAlloc::dealloc`.
        unsafe { System.dealloc(ptr, layout) }
    }
}

#[global_allocator]
static ALLOCATOR: CountingAllocator = CountingAllocator;

fn lines(mode: &str) -> Vec<Vec<&'static str>> {
    let lines: Vec<Vec<_>> = VANILLA
        .lines()
        .map(|line| line.split('\t').collect::<Vec<_>>())
        .filter(|fields| fields[0] == mode)
        .collect();
    assert!(!lines.is_empty(), "no {mode} line");
    lines
}

fn compound(entries: Vec<(&str, NbtTag)>) -> NbtTag {
    let mut compound = NbtCompound::new();
    for (name, value) in entries {
        compound.put(name, value);
    }
    NbtTag::Compound(compound)
}

fn read(snbt: &str) -> ItemStack {
    let NbtTag::Compound(item) = parse_snbt(snbt).unwrap() else {
        panic!("{snbt} is not a compound");
    };
    ItemStack::read_item_stack(&item).unwrap_or_else(|| panic!("{snbt} does not load"))
}

fn save(stack: &ItemStack) -> String {
    to_snbt(&NbtTag::Compound(stack.to_nbt().unwrap()))
}

/// Sends the stack to a client and reads it back as the creative slot packet.
fn send(stack: &ItemStack) -> Result<ItemStack, String> {
    let mut bytes = Vec::new();
    ItemStackSerializer::from(stack.clone())
        .write_length_prefixed_with_version(
            &mut bytes,
            &pumpkin_data::packet::CURRENT_MC_VERSION.into(),
        )
        .map_err(|e| format!("write: {e}"))?;
    ItemStackSerializer::read_length_prefixed_optional(&mut &*bytes)
        .map(ItemStackSerializer::to_stack)
        .map_err(|e| format!("read: {e}"))
}

fn report(failures: &[String]) {
    assert!(
        failures.is_empty(),
        "{} differences:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// The components whose value differs, with the default components of the item.
fn differences(actual: &ItemStack, expected: &ItemStack) -> Vec<&'static str> {
    let ids: BTreeSet<_> = [actual, expected]
        .iter()
        .flat_map(|stack| stack.patch.iter().map(|(id, _)| id.to_id()))
        .collect();
    let hash = |stack: &ItemStack, id| {
        stack
            .get_data_component_by_id(id)
            .map(DataComponentImpl::get_hash)
    };
    ids.into_iter()
        .filter_map(DataComponent::try_from_id)
        .filter(|&id| hash(actual, id) != hash(expected, id))
        .map(DataComponent::to_name)
        .collect()
}

/// `TagValueInput.read` keeps `error.partialValue()`: a bad field takes its default and a bad
/// list entry goes, in the component where it is.
#[test]
fn an_item_that_does_not_load_in_full_keeps_what_vanilla_keeps() {
    const DIFFERENT: [&str; 6] = [
        // Vanilla drops a filter that does not load, and the predicate matches more blocks.
        "cpo_state64",
        "cpo_dmg",
        // The place of a text that does not load stays, with an empty text.
        "name_bad",
        "lore_bad",
        // Vanilla keeps a lock that opens for more items than the saved one.
        "lock_bad",
        "lock_bad2",
    ];
    let mut failures = Vec::new();
    for f in lines("item") {
        if DIFFERENT.contains(&f[1]) {
            continue;
        }
        let vanilla = f[3].split_once(' ').unwrap().1;
        let actual = read(f[2]);
        let different = differences(&actual, &read(vanilla));
        if !different.is_empty() {
            let saved = save(&actual);
            failures.push(format!(
                "{} {different:?}\n  saves   {saved}\n  vanilla {vanilla}",
                f[1]
            ));
        }
    }
    report(&failures);
}

#[test]
fn typed_components_in_a_predicate_have_the_hash_of_vanilla_and_can_be_sent() {
    let mut failures = Vec::new();
    for f in lines("encw") {
        if f[3].starts_with("ERROR") {
            continue;
        }
        let Some(read) = CanPlaceOnImpl::read_data(&parse_snbt(f[2]).unwrap()) else {
            failures.push(format!("{}: does not load, vanilla {}", f[1], f[3]));
            continue;
        };
        if read.get_hash().to_string() != f[4] {
            let hash = read.get_hash();
            failures.push(format!("{}: hash {hash}, vanilla {}", f[1], f[4]));
        }
        let mut bytes = Vec::new();
        if let Err(e) = serialize(
            DataComponent::CanPlaceOn,
            &read,
            &mut bytes,
            ContentIds::Real,
        ) {
            failures.push(format!("{}: write fails: {e}", f[1]));
            continue;
        }
        match deserialize(DataComponent::CanPlaceOn, &mut &*bytes) {
            Err(e) => failures.push(format!("{}: its own bytes do not decode: {e}", f[1])),
            Ok(back) if back.get_hash() != read.get_hash() => {
                let back = to_snbt(&back.write_data());
                failures.push(format!("{}: the bytes hold another value: {back}", f[1]));
            }
            Ok(_) => {}
        }
    }
    report(&failures);
}

#[test]
fn a_styled_item_name_comes_back_from_the_creative_slot_packet() {
    let stack = read(r#"{id:"stone",count:1,components:{item_name:{text:"a",color:"red"}}}"#);
    let back = send(&stack).unwrap();
    assert!(back.are_equal(&stack), "{}", save(&back));
}

/// The occupants of a hive, the data of a block entity, the marks of a map and the numbers of a
/// translated text, each on a stack.
#[test]
fn a_component_has_the_saved_form_the_hash_and_the_bytes_of_vanilla() {
    let mut failures = Vec::new();
    for f in lines("comp") {
        let id = DataComponent::try_from_name(&format!("minecraft:{}", f[1])).unwrap();
        let place = format!("{}:{}", f[1], f[2]);
        let Some(value) = read_data(id, &parse_snbt(f[2]).unwrap()) else {
            if f[3] != "NONE" {
                failures.push(format!("{place}: does not load, vanilla {}", f[4]));
            }
            continue;
        };
        if f[3] == "NONE" {
            failures.push(format!(
                "{place}: loads as {}",
                to_snbt(&value.write_data())
            ));
            continue;
        }
        let expected = (parse_snbt(f[4]).unwrap(), f[5].parse::<i32>().unwrap());
        let wire: Vec<u8> = (0..f[6].len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&f[6][i..i + 2], 16).unwrap())
            .collect();
        let mut bytes = Vec::new();
        if let Err(error) = serialize(id, value.as_ref(), &mut bytes, ContentIds::Real) {
            failures.push(format!("{place}: {error}"));
            continue;
        }
        if bytes.len() != wire.len() {
            failures.push(format!("{place}: {} bytes, vanilla {}", bytes.len(), f[6]));
        }
        for (form, value) in [
            ("read", value),
            ("sent", deserialize(id, &mut &*bytes).unwrap()),
            ("vanilla bytes", deserialize(id, &mut &*wire).unwrap()),
        ] {
            let written = for_client(|| value.write_data());
            let hash = value.get_hash();
            if (&written, hash) != (&expected.0, expected.1) {
                let saved = to_snbt(&written);
                failures.push(format!(
                    "{place} {form}: {saved} {hash}, vanilla {} {}",
                    f[4], f[5]
                ));
            }
        }
    }
    report(&failures);
}

/// A lock that is not a valid predicate opens for every item in vanilla. Here it opens for none.
#[test]
fn a_lock_opens_for_the_items_of_vanilla_and_an_invalid_one_for_none() {
    let mut failures = Vec::new();
    for f in lines("unlock") {
        // The harness has no tag members.
        if f[2].contains('#') {
            continue;
        }
        let key = if f[3] == "-" {
            ItemStack::EMPTY.clone()
        } else {
            read(f[3])
        };
        let opens = LockImpl::read_data(&parse_snbt(f[2]).unwrap())
            .is_none_or(|lock| lock.unlocks_with(&key));
        let (kind, vanilla) = f[4].split_once(' ').unwrap();
        let expected = kind == "VALID" && vanilla == "true";
        if opens != expected {
            failures.push(format!("{kind} lock {} opens {opens} for {}", f[2], f[3]));
        }
    }
    report(&failures);
}

/// The components that hold an item, a predicate or a text with an item in it.
const LINKS: [&str; 9] = [
    "charged_projectiles",
    "bundle_contents",
    "container",
    "use_remainder",
    "sulfur_cube_content",
    "pot_decorations",
    "lock",
    "can_break",
    "custom_name",
];

/// A predicate whose exact component `via` holds an item with a `next` component.
fn link(via: &str, next: &str, inner: NbtTag) -> NbtTag {
    let item = |id: &str, inner: NbtTag| {
        compound(vec![
            ("id", NbtTag::String(id.into())),
            ("components", compound(vec![(next, inner)])),
        ])
    };
    let value = match via {
        "charged_projectiles" | "bundle_contents" => {
            NbtTag::List(vec![item("minecraft:arrow", inner)])
        }
        "container" => NbtTag::List(vec![compound(vec![
            ("slot", NbtTag::Int(0)),
            ("item", item("minecraft:stone", inner)),
        ])]),
        "use_remainder" | "sulfur_cube_content" => item("minecraft:stone", inner),
        "pot_decorations" => compound(vec![("back", item("minecraft:brick", inner))]),
        "custom_name" => compound(vec![
            ("text", NbtTag::String("x".into())),
            (
                "hover_event",
                compound(vec![
                    ("action", NbtTag::String("show_item".into())),
                    ("id", NbtTag::String("minecraft:stone".into())),
                    ("components", compound(vec![(next, inner)])),
                ]),
            ),
        ]),
        _ => inner,
    };
    compound(vec![("components", compound(vec![(via, value)]))])
}

fn chain(links: usize, via: &str, next: &str, leaf: NbtTag) -> NbtTag {
    (0..links).fold(leaf, |inner, _| link(via, next, inner))
}

fn leaf() -> NbtTag {
    let strings = NbtTag::List(vec![NbtTag::String("x".into()); 200]);
    let data = compound(vec![("a", strings)]);
    compound(vec![(
        "components",
        compound(vec![("minecraft:custom_data", data)]),
    )])
}

fn var_ints(values: &[i32]) -> Vec<u8> {
    let mut bytes = Vec::new();
    for value in values {
        bytes.write_var_int(&VarInt(*value)).unwrap();
    }
    bytes
}

fn creative(component: DataComponent, value: &[u8]) -> Vec<u8> {
    let len = i32::try_from(value.len()).unwrap();
    let sword = i32::from(Item::DIAMOND_SWORD.id);
    let mut bytes = var_ints(&[1, sword, 1, 0, i32::from(component.to_id()), len]);
    bytes.extend(value);
    bytes
}

/// The creative slot packet of a saved predicate, or `None` when it does not load.
fn packet(component: DataComponent, saved: &NbtTag) -> Option<Vec<u8>> {
    let mut bytes = Vec::new();
    if component == DataComponent::Lock {
        bytes.write_nbt(saved.clone()).unwrap();
    } else {
        let read = CanPlaceOnImpl::read_data(saved)?;
        serialize(component, &read, &mut bytes, ContentIds::Real).ok()?;
    }
    Some(creative(component, &bytes))
}

fn on_stack<T: Send + 'static>(kib: usize, f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(kib * 1024)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap()
}

/// What the server does with the stack of a creative slot packet. `None` when it does not decode.
fn handle(packet: &[u8]) -> Option<()> {
    let stack = ItemStackSerializer::read_length_prefixed_optional(&mut &*packet)
        .ok()?
        .to_stack();
    for (_, value) in &stack.patch {
        value.as_ref().unwrap().get_hash();
    }
    let loaded = ItemStack::read_item_stack(&stack.to_nbt().unwrap()).unwrap();
    assert_eq!(loaded.patch.len(), stack.patch.len());
    ItemStackSerializer::from(loaded)
        .write(&mut Vec::new())
        .unwrap();
    Some(())
}

/// The allocated bytes of [`handle`] for 0, 1, 2 links and so on, up to the nesting limits.
fn costs(component: DataComponent, via: &'static str, next: &'static str) -> Vec<usize> {
    on_stack(64 * 1024, move || {
        let mut costs = Vec::new();
        for links in 0..16 {
            let Some(packet) = packet(component, &chain(links, via, next, leaf())) else {
                break;
            };
            let before = ALLOCATED.get();
            if handle(&packet).is_none() {
                break;
            }
            costs.push(ALLOCATED.get() - before);
        }
        costs
    })
}

/// A level that reads or writes its value twice doubles the work of each level around it. Four
/// more links then cost 16 times as much, and a few percent more when each level works once.
#[test]
fn the_work_for_a_nested_value_does_not_double_on_each_level() {
    let mut failures = Vec::new();
    for (component, next) in [
        (DataComponent::Lock, "minecraft:lock"),
        (DataComponent::CanPlaceOn, "minecraft:can_place_on"),
    ] {
        for via in LINKS {
            let costs = costs(component, via, next);
            println!("{} via {via}: {costs:?}", component.to_name());
            let last = costs.len() - 1;
            assert!(last >= 5, "{via}: only {last} links decode");
            if costs[last] > costs[last - 4] * 4 {
                failures.push(format!("{} via {via}: {costs:?}", component.to_name()));
            }
        }
    }
    report(&failures);
}

/// A Tokio worker has a 2 MiB stack. The deepest value of each chain fits three quarters of it in
/// a debug build, with the deepest SNBT string in its last predicate.
#[test]
fn the_deepest_chains_fit_three_quarters_of_a_worker_stack() {
    let packets = on_stack(256 * 1024, || {
        let depth = MAX_NBT_DEPTH - 1;
        let snbt = format!("{}1{}", "{a:".repeat(depth), "}".repeat(depth));
        let data = compound(vec![("minecraft:custom_data", NbtTag::String(snbt.into()))]);
        let item = compound(vec![("predicates", data)]);
        let items = compound(vec![("contains", NbtTag::List(vec![item]))]);
        let container = compound(vec![("items", items)]);
        let leaf = compound(vec![(
            "predicates",
            compound(vec![("minecraft:container", container)]),
        )]);
        let mut packets = Vec::new();
        for (component, next) in [
            (DataComponent::Lock, "minecraft:lock"),
            (DataComponent::CanPlaceOn, "minecraft:can_place_on"),
        ] {
            for via in LINKS {
                let deepest = (1..=32)
                    .map_while(|links| {
                        packet(component, &chain(links, via, next, leaf.clone()))
                            .filter(|packet| handle(packet).is_some())
                    })
                    .last()
                    .unwrap();
                packets.push((format!("{} via {via}", component.to_name()), deepest));
            }
        }
        packets
    });
    for (name, packet) in packets {
        println!("{name}: {} bytes", packet.len());
        on_stack(3 * 512, move || handle(&packet).unwrap());
    }
}

/// The pack is gone at the first load. The item keeps the predicate, a client gets one that
/// matches nothing, and the predicate works again when the pack is back.
#[test]
fn a_predicate_with_a_missing_tag_stays_and_works_again_with_the_tag() {
    let breaks = |stack: &ItemStack| {
        let predicate = &stack
            .get_data_component::<CanBreakImpl>()
            .unwrap()
            .predicate;
        [&Block::STONE, &Block::DIRT].map(|block| predicate.matches_block(block))
    };
    let item = |predicate: &str| {
        read(&format!(
            r#"{{id:"diamond_pickaxe",components:{{can_break:{predicate}}}}}"#
        ))
    };
    let pack = r##"{blocks:"#mypack:breakable"}"##;
    let list = r##"[{blocks:"dirt"},{blocks:"#mypack:breakable"}]"##;
    // The tag is in an item predicate of a component predicate.
    let nested = r##"{predicates:{container:{items:{contains:[{items:"#mypack:ores"}]}}}}"##;
    let loaded = [
        (pack, [false, false]),
        (list, [false, true]),
        (nested, [false, false]),
    ]
    .map(|(predicate, matches)| {
        let stack = item(predicate);
        let saved = save(&stack);
        assert!(saved.contains("#mypack:"), "{predicate} is lost: {saved}");
        assert_eq!(breaks(&stack), matches, "{predicate}");
        assert_eq!(breaks(&send(&stack).unwrap()), matches, "{predicate}");
        saved
    });

    load_tags(&[
        (
            RegistryKey::Block,
            "mypack:breakable",
            Block::STONE.registry_id(),
        ),
        (RegistryKey::Item, "mypack:ores", Item::STONE.id),
    ]);
    let expected = [[true, false], [true, true], [true, true]];
    for (saved, matches) in loaded.iter().zip(expected) {
        let stack = read(saved);
        assert_eq!(breaks(&stack), matches, "{saved}");
        assert!(save(&stack).contains("#mypack:"), "{saved}");
        // The client does not have the tag: it gets the blocks, or nothing for the nested one.
        let sent = breaks(&send(&stack).unwrap());
        let nested = saved.contains("ores");
        assert_eq!(sent, if nested { [false; 2] } else { matches }, "{saved}");
    }
}

/// The client does not get the tags of a data pack, so it gets the items of the tag. A name that
/// the server has is not an error when a client sends it.
#[test]
fn an_item_tag_of_a_data_pack_works_in_a_component() {
    load_tags(&[(RegistryKey::Item, "mypack:gems", Item::STONE.id)]);
    let stone = ItemStack::new(1, &Item::STONE);

    let lock = LockImpl::read_data(&parse_snbt(r##"{items:"#mypack:gems"}"##).unwrap()).unwrap();
    assert!(lock.unlocks_with(&stone));

    let repairable = read(r##"{id:"stone",components:{repairable:{items:"#mypack:gems"}}}"##);
    for stack in [&repairable, &send(&repairable).unwrap()] {
        let repairable = stack.get_data_component::<RepairableImpl>().unwrap();
        assert!(repairable.is_valid_repair_item(&stone));
        assert!(!repairable.is_valid_repair_item(&ItemStack::new(1, &Item::DIRT)));
    }

    let mut tag = var_ints(&[0]);
    tag.write_string("mypack:gems").unwrap();
    assert!(deserialize(DataComponent::Repairable, &mut &*tag).is_ok());
}

/// Every id of a saved component can leave out `minecraft`. The value that loads can be sent, and
/// comes back with the same hash.
#[test]
fn values_with_short_ids_and_unusual_forms_can_be_sent() {
    let mut failures = Vec::new();
    for components in [
        r#"suspicious_stew_effects:[{id:"speed",duration:5}]"#,
        r#"potion_contents:{potion:"swiftness",custom_effects:[{id:"speed",duration:5}]}"#,
        r#"consumable:{on_consume_effects:[{type:"apply_effects",effects:[{id:"speed"}]}]}"#,
        r#"consumable:{on_consume_effects:[{type:"remove_effects",effects:"poison"}]}"#,
        r#"consumable:{on_consume_effects:[{type:"remove_effects",effects:["poison","speed"]}]}"#,
        r"enchantments:{sharpness:3},stored_enchantments:{unbreaking:1}",
        r#"attribute_modifiers:[{type:"armor",id:"a",amount:1d,operation:"add_value"}]"#,
        r#"equippable:{slot:"head",allowed_entities:["zombie"],equip_sound:"block.anvil.use"}"#,
        r#"damage_resistant:{types:"in_fire"}"#,
        r#"repairable:{items:"stone"}"#,
        r#"tool:{rules:[{blocks:"stone",speed:2f}]}"#,
        r#"trim:{material:"iron",pattern:"coast"}"#,
        r#"instrument:"ponder_goat_horn",jukebox_playable:"cat""#,
        r#"banner_patterns:[{pattern:"creeper",color:"red"}]"#,
        r##"provides_banner_patterns:"#pattern_item/creeper""##,
        r#"provides_banner_patterns:["creeper","skull"]"#,
        r#"entity_data:{id:"pig"},break_sound:"block.anvil.use""#,
        r#"writable_book_content:{pages:[{raw:"a",filtered:"b"},"c"]}"#,
        r#"written_book_content:{title:{raw:"a",filtered:"b"},author:"x",pages:[{raw:"c",filtered:"d"}]}"#,
        r#"debug_stick_state:{oak_log:"axis"}"#,
        r#"recipes:["minecraft:stick"]"#,
        r#"container_loot:{loot_table:"chests/igloo_chest",seed:5L}"#,
    ] {
        let stack = read(&format!(r#"{{id:"stone",components:{{{components}}}}}"#));
        let count = components.matches(r#""},"#).count();
        assert!(stack.patch.len() <= count + 2, "{components}");
        if stack.patch.is_empty() {
            failures.push(format!("{components}: does not load"));
        }
        for (what, back) in [("sent", send(&stack)), ("saved", Ok(read(&save(&stack))))] {
            match back {
                Err(e) => failures.push(format!("{components}: {what}: {e}")),
                Ok(back) => {
                    let different = differences(&back, &stack);
                    if !different.is_empty() {
                        failures.push(format!("{components}: {what}: {}", save(&back)));
                    }
                }
            }
        }
    }
    report(&failures);
}

/// The components of a saved item.
fn components(item: &NbtCompound) -> &NbtCompound {
    item.get_compound("components").unwrap()
}

/// A stone with one saved component.
fn with_component(name: &str, value: &str) -> ItemStack {
    read(&format!(r#"{{id:"stone",components:{{{name}:{value}}}}}"#))
}

/// Asserts that the next save has the component as it was saved. One that does not load at all
/// also keeps the name that it was saved with.
fn assert_saved(stack: &ItemStack, name: &str, value: &str) {
    let saved = stack.to_nbt().unwrap();
    let components = components(&saved);
    assert_eq!(
        components
            .get(&format!("minecraft:{name}"))
            .or_else(|| components.get(name)),
        Some(&parse_snbt(value).unwrap()),
        "{name}:{value}"
    );
}

/// Filters that vanilla loads and the server does not, and filters that no server loads.
#[test]
fn a_filter_that_does_not_load_stays_and_does_not_widen_the_predicate() {
    for (filter, active) in [
        (
            r#"components:{custom_name:{score:{name:"@s",objective:"o"}}}"#,
            false,
        ),
        (r#"components:{"mymod:gone":1}"#, false),
        ("components:{damage:{}}", false),
        (r#"predicates:{damage:{damage:"x"}}"#, false),
        (r#"predicates:{"mymod:gone":{}}"#, false),
        ("state:{a:3}", false),
        (r#"components:{sulfur_cube_content:"stone"}"#, true),
        ("components:{damage:3}", true),
    ] {
        for name in ["can_break", "can_place_on"] {
            let value =
                format!(r#"[{{blocks:"minecraft:chest",{filter}}},{{blocks:"minecraft:dirt"}}]"#);
            let stack = with_component(name, &value);
            for stack in [&stack, &send(&stack).unwrap()] {
                let matches = |block| {
                    let place = stack.get_data_component::<CanPlaceOnImpl>();
                    let destroy = stack.get_data_component::<CanBreakImpl>();
                    place.is_some_and(|c| c.predicate.matches_block(block))
                        || destroy.is_some_and(|c| c.predicate.matches_block(block))
                };
                assert_eq!(matches(&Block::CHEST), active, "{name} {filter}");
                assert!(matches(&Block::DIRT), "{name} {filter}");
            }
            if !active {
                assert_saved(&stack, name, &value);
                assert_saved(&read(&save(&stack)), name, &value);
            }
        }
    }
}

/// The saved form belongs to the value that was read with it. The entries that did not load stay.
#[test]
fn a_changed_component_replaces_only_the_saved_entries_that_loaded() {
    let value = r#"{"minecraft:sharpness":3,"mymod:gone":1}"#;
    let mut stack = with_component("enchantments", value);
    assert_saved(&stack, "enchantments", value);
    assert!(!stack.are_equal(&with_component(
        "enchantments",
        r#"{"minecraft:sharpness":3}"#
    )));
    assert!(stack.are_equal(&with_component("enchantments", value)));
    stack.add_enchantment(&Enchantment::UNBREAKING, 1);
    assert_saved(
        &stack,
        "enchantments",
        r#"{"minecraft:sharpness":3,"minecraft:unbreaking":1,"mymod:gone":1}"#,
    );
}

/// A nested item keeps what it lost itself, and the item around it an item that is gone.
#[test]
fn nested_items_keep_what_does_not_load() {
    let inner = r#"{id:"minecraft:stone",components:{"minecraft:enchantments":{"mymod:gone":1}}}"#;
    let value = format!(r#"[{{slot:0,item:{inner}}},{{slot:1,item:{{id:"mymod:gone"}}}}]"#);
    let stack = with_component("container", &value);
    assert_saved(&stack, "container", &value);
    let container = stack.get_data_component::<ContainerImpl>().unwrap();
    assert_eq!(container.items.len(), 1);
    assert_saved(&container.items[0].1, "enchantments", r#"{"mymod:gone":1}"#);
}

#[test]
fn map_decorations_survive_a_load_a_save_and_a_client() {
    let value = r#"{"+":{type:"minecraft:red_x",x:1.0d,z:-2.5d,rotation:180.0f}}"#;
    let map = with_component("map_decorations", value);
    assert_saved(&map, "map_decorations", value);
    let sent = send(&map).unwrap();
    assert_saved(&sent, "map_decorations", value);

    // A client and a load give the marks in any order.
    let marks = |names: [&str; 2]| {
        let mark =
            |name| format!(r#"{name}:{{type:"minecraft:red_x",x:0.0d,z:0.0d,rotation:0.0f}}"#);
        let value = parse_snbt(&format!("{{{},{}}}", mark(names[0]), mark(names[1]))).unwrap();
        let mut marks = MapDecorationsImpl::read_data(&value).unwrap();
        marks.decorations.sort_by_key(|(name, _)| name != names[0]);
        marks
    };
    assert_eq!(marks(["a", "b"]), marks(["b", "a"]));
    assert_ne!(marks(["a", "b"]), marks(["a", "c"]));

    // A mark of a mod that is gone stays in the save, and the client gets the others.
    let with_mod = r#"{"+":{type:"minecraft:red_x",x:1.0d,z:-2.5d,rotation:180.0f},m:{type:"mymod:gone",x:0.0d,z:0.0d,rotation:0.0f}}"#;
    let map = with_component("map_decorations", with_mod);
    assert_saved(&map, "map_decorations", with_mod);
    assert_saved(&send(&map).unwrap(), "map_decorations", value);
}

/// The creative slot packet of a stack that the client did not change must not replace the parts
/// that the client does not get.
#[test]
fn a_creative_client_that_sends_back_what_it_got_does_not_change_the_stack() {
    load_tags(&[(
        RegistryKey::Block,
        "mypack:echo",
        Block::STONE.registry_id(),
    )]);
    for (name, value) in [
        ("can_break", r##"{blocks:"#mypack:echo"}"##),
        ("can_break", r##"{blocks:"#mypack:gone"}"##),
        (
            "enchantments",
            r#"{"minecraft:sharpness":3,"mymod:gone":1}"#,
        ),
    ] {
        let mut current = with_component(name, value);
        current.set_count(5);
        for ids in [ContentIds::Real, ContentIds::Display] {
            let mut incoming = send(&current).unwrap();
            assert!(!incoming.are_equal(&current), "{value}");
            for count in [5, 2] {
                incoming.set_count(count);
                let kept =
                    ItemStackSerializer::restore_from_client(&current, &incoming, ids).unwrap();
                assert_eq!(kept.item_count, count);
                assert_saved(&kept, name, value);
            }
            incoming.set_lore(vec![TextComponent::text("changed")]);
            assert!(ItemStackSerializer::restore_from_client(&current, &incoming, ids).is_none());
        }
    }
}

/// The value that the server reads and sends, and the saved form that stays.
#[test]
fn a_text_that_does_not_decode_in_full_keeps_its_text() {
    for (text, shown) in [
        (
            r#"{text:"a",color:"nope",bold:1b}"#,
            r#"{text:"a",bold:1b}"#,
        ),
        (r#"{text:"a",font:"Bad Id"}"#, r#""a""#),
        (
            r#"{text:"a",click_event:{action:"open_url",url:"nope:x"}}"#,
            r#""a""#,
        ),
        (
            r#"{text:"a",click_event:{action:"open_url",url:"https://a b"}}"#,
            r#""a""#,
        ),
        (
            r#"{text:"a",click_event:{action:"open_file",path:"x"}}"#,
            r#""a""#,
        ),
        (
            r#"{text:"a",click_event:{action:"change_page",page:0}}"#,
            r#""a""#,
        ),
        (r#"{text:"a",hover_event:{action:"nope"}}"#, r#""a""#),
        (
            r#"{text:"a",extra:[{text:"b",color:"nope"}]}"#,
            r#"{text:"a",extra:["b"]}"#,
        ),
        (r#"{score:{name:"@s",objective:"o"}}"#, r#""""#),
        (
            r#"{text:"a",hover_event:{action:"show_text",value:[]}}"#,
            r#""a""#,
        ),
        (
            r#"{text:"a",hover_event:{action:"show_item",id:"mymod:gone"}}"#,
            r#""a""#,
        ),
        (
            r#"{text:"a",hover_event:{action:"show_item",id:"stone",count:300}}"#,
            r#""a""#,
        ),
        (
            r#"{text:"a",hover_event:{action:"show_item",id:"stone",components:{damage:-1}}}"#,
            r#""a""#,
        ),
        (
            r#"{text:"a",hover_event:{action:"show_entity",id:"mymod:gone",uuid:"00000001-0000-0002-0000-000300000004"}}"#,
            r#""a""#,
        ),
        (
            r#"{text:"a",hover_event:{action:"show_entity",id:"pig",uuid:"nope"}}"#,
            r#""a""#,
        ),
        (
            r#"{text:"a",click_event:{action:"show_dialog",dialog:-1}}"#,
            r#""a""#,
        ),
        (
            r#"{text:"a",hover_event:{action:"show_text",value:{text:"b",font:"Bad Id"}}}"#,
            r#"{text:"a",hover_event:{action:"show_text",value:"b"}}"#,
        ),
    ] {
        let page =
            |text: &str| format!(r#"{{author:"x",title:"t",pages:[{{raw:{text}}},{{raw:"z"}}]}}"#);
        for (name, value, expected) in [
            ("custom_name", text.to_owned(), shown.to_owned()),
            (
                "lore",
                format!(r#"["z",{text}]"#),
                format!(r#"["z",{shown}]"#),
            ),
            ("written_book_content", page(text), page(shown)),
        ] {
            let stack = with_component(name, &value);
            assert_saved(&stack, name, &value);
            let expected = with_component(name, &expected);
            assert!(differences(&stack, &expected).is_empty(), "{value}");
            assert!(
                differences(&send(&stack).unwrap(), &expected).is_empty(),
                "{value}"
            );
        }
    }
    // A valid text has no second form.
    for text in [
        r#"{text:"a",click_event:{action:"open_url",url:"HTTPS://a.b/%20?c=d#e"}}"#,
        r#"{text:"a",hover_event:{action:"show_item",id:"minecraft:stone",count:3}}"#,
        r#"{text:"a",hover_event:{action:"show_entity",id:"minecraft:pig",uuid:"00000001-0000-0002-0000-000300000004"}}"#,
        r#"{text:"a",click_event:{action:"show_dialog",dialog:"minecraft:server_links"}}"#,
    ] {
        let stack = with_component("custom_name", text);
        assert_saved(&stack, "custom_name", text);
        assert!(
            stack.patch[0].1.as_ref().unwrap().saved_form().is_none(),
            "{text}"
        );
    }
}

/// A client does not decode a text that names a dialog which it does not have.
#[test]
fn a_text_loses_the_click_on_an_unknown_dialog_only_for_a_client() {
    let click = |dialog: &str| {
        format!(r#"{{text:"a",click_event:{{action:"show_dialog",dialog:"{dialog}"}}}}"#)
    };
    pumpkin_data::dialogs::add_loaded("mypack:here".to_owned());
    assert_kept_and_sent(&[
        ("custom_name", &click("mypack:gone"), Some(r#""a""#)),
        (
            "custom_name",
            &click("mypack:here"),
            Some(&click("mypack:here")),
        ),
    ]);
}

/// Asserts that a save keeps the value of each component, and that a client gets the other value,
/// or no component for `None`.
fn assert_kept_and_sent(cases: &[(&str, &str, Option<&str>)]) {
    let mut failures = Vec::new();
    for &(name, saved, sent) in cases {
        let stack = with_component(name, saved);
        assert_saved(&stack, name, saved);
        let expected = sent.map_or_else(
            || read(r#"{id:"stone"}"#),
            |sent| with_component(name, sent),
        );
        match send(&stack) {
            Ok(back) if differences(&back, &expected).is_empty() => {}
            Ok(back) => failures.push(format!("{name}: sent {}", save(&back))),
            Err(e) => failures.push(format!("{name}: {e}")),
        }
    }
    report(&failures);
}

/// A vanilla client does not decode a longer text or list.
#[test]
fn sizes_over_the_vanilla_bounds_stay_in_the_save_and_do_not_reach_a_client() {
    let list = |entry: &str, count: usize| format!("[{}]", vec![entry; count].join(","));
    let book = |c: &str, count| format!(r#"{{author:"x",title:{{raw:"{}"}}}}"#, c.repeat(count));
    let pages = |length: usize, count| {
        let page = format!(r#"{{raw:"{}"}}"#, "x".repeat(length));
        format!("{{pages:{}}}", list(&page, count))
    };
    let rockets = |count| format!("{{explosions:{}}}", list(r#"{shape:"star"}"#, count));
    // Two UTF-16 units each.
    let emoji = "\u{1f600}";
    assert_kept_and_sent(&[
        ("written_book_content", &book("x", 33), Some(&book("x", 32))),
        (
            "written_book_content",
            &book(emoji, 17),
            Some(&book(emoji, 16)),
        ),
        (
            "writable_book_content",
            &pages(1, 101),
            Some(&pages(1, 100)),
        ),
        (
            "writable_book_content",
            &pages(1025, 1),
            Some(&pages(1024, 1)),
        ),
        ("fireworks", &rockets(257), Some(&rockets(256))),
    ]);
}

/// A vanilla client does not decode an unknown registry entry or an invalid identifier.
#[test]
fn ids_that_a_client_does_not_decode_stay_in_the_save_and_do_not_reach_it() {
    let modifier = |id: &str| {
        format!(r#"{{type:"minecraft:armor",id:"{id}",amount:1.0d,operation:"add_value"}}"#)
    };
    let (bad, good) = (modifier("Bad Id"), modifier("a:b"));
    let item_break = Some(r#""entity.item.break""#);
    assert_kept_and_sent(&[
        (
            "potion_contents",
            "{custom_color:3,potion:-1}",
            Some("{custom_color:3}"),
        ),
        (
            "potion_contents",
            "{custom_color:3,potion:300}",
            Some("{custom_color:3}"),
        ),
        ("break_sound", r#""Bad Id""#, item_break),
        ("break_sound", r#"{sound_id:"Bad Id"}"#, item_break),
        (
            "use_cooldown",
            r#"{seconds:1.0f,cooldown_group:"Bad Id"}"#,
            Some("{seconds:1.0f}"),
        ),
        (
            "equippable",
            r#"{slot:"head",asset_id:"Bad Id",camera_overlay:"Bad Id"}"#,
            Some(r#"{slot:"head"}"#),
        ),
        (
            "attribute_modifiers",
            &format!("[{bad},{good}]"),
            Some(&format!("[{good}]")),
        ),
        (
            "lodestone_tracker",
            r#"{target:{dimension:"Bad Id",pos:[I;1,2,3]}}"#,
            Some("{}"),
        ),
        ("recipes", r#"["Bad Id","a:b"]"#, Some(r#"["a:b"]"#)),
        (
            "debug_stick_state",
            r#"{"minecraft:oak_log":"nope","minecraft:oak_fence":"north"}"#,
            Some(r#"{"minecraft:oak_fence":"north"}"#),
        ),
        (
            "trim",
            r#"{material:"nope:x",pattern:"minecraft:coast"}"#,
            None,
        ),
        (
            "trim",
            r#"{material:"minecraft:iron",pattern:"nope:x"}"#,
            None,
        ),
        ("block_entity_data", r#"{id:"mymod:gone",a:1}"#, None),
        ("item_model", r#""Bad Id""#, None),
        ("tooltip_style", r#""Bad Id""#, None),
        ("container_loot", r#"{loot_table:"Bad Id"}"#, None),
    ]);
}

/// `SwingAnimationType`: none 0, whack 1, stab 2.
#[test]
fn swing_animations_have_the_vanilla_ids() {
    for name in ["attack_animation", "interact_animation"] {
        for (animation, id) in [("none", 0), ("whack", 1), ("stab", 2)] {
            let stack = with_component(name, &format!(r#"{{type:"{animation}",duration:3}}"#));
            let (component, value) = &stack.patch[0];
            let mut bytes = Vec::new();
            let value = value.as_ref().unwrap().as_ref();
            serialize(*component, value, &mut bytes, ContentIds::Display).unwrap();
            assert_eq!(bytes, var_ints(&[id, 3]), "{name} {animation}");
        }
    }
}

/// A component of the wrong type is an error in every vanilla codec, not its default value.
#[test]
fn a_component_of_the_wrong_type_does_not_load() {
    for name in [
        "blocks_attacks",
        "death_protection",
        "tooltip_display",
        "use_effects",
        "attack_animation",
        "interact_animation",
    ] {
        assert!(with_component(name, "-1").patch.is_empty(), "{name}");
    }
}

/// `ExtraCodecs.UNSIGNED_BYTE` takes the low byte of a number.
#[test]
fn an_amplifier_is_an_unsigned_byte() {
    let amplifier = |value: &str| {
        let stack = with_component(
            "potion_contents",
            &format!(r#"{{custom_effects:[{{id:"speed",amplifier:{value}}}]}}"#),
        );
        let sent = send(&stack).unwrap();
        sent.get_data_component::<PotionContentsImpl>()
            .unwrap()
            .custom_effects[0]
            .amplifier
    };
    assert_eq!(["2b", "-1b", "300", "-1"].map(amplifier), [2, 255, 44, 255]);
}

/// `ByteBufCodecs.holderSet`: 0 and the name of a tag, or the count plus one and the ids.
#[test]
fn provided_banner_patterns_are_a_holder_set_for_the_client() {
    let bytes = |snbt: &str| {
        let stack = read(&format!(
            r#"{{id:"stone",components:{{provides_banner_patterns:{snbt}}}}}"#
        ));
        let (id, value) = &stack.patch[0];
        let mut bytes = Vec::new();
        let value = value.as_ref().unwrap().as_ref();
        serialize(*id, value, &mut bytes, ContentIds::Display).unwrap();
        bytes
    };
    let mut tag = var_ints(&[0]);
    tag.write_string("minecraft:pattern_item/creeper").unwrap();
    assert_eq!(bytes(r##""#minecraft:pattern_item/creeper""##), tag);
    // The registry ids are in name order: `base` is 0 and `border` is 1.
    assert_eq!(bytes(r#"["base","border"]"#), var_ints(&[3, 0, 1]));
}

/// `VillagerFood` takes a positive number, also in the plain form of older saves.
#[test]
fn villager_food_out_of_range_does_not_load() {
    for (value, loads) in [
        ("1", true),
        ("0", false),
        ("-1", false),
        ("{nutrition:0}", false),
    ] {
        let stack = read(&format!(
            r#"{{id:"stone",components:{{villager_food:{value}}}}}"#
        ));
        assert_eq!(!stack.patch.is_empty(), loads, "{value}");
    }
}
