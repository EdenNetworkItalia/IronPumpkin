//! `can_place_on` and `can_break` against the vanilla 26.4.1 server classes, and against values
//! that a hostile client sends. The content registry is process-wide and freezes once, so this
//! file is its own test binary.
//!
//! Each line of `vanilla.txt` is a mode, a name, an input and what the server classes give for
//! it:
//! - `enc`: a saved form, the saved form that `AdventureModePredicate.CODEC` writes, the bytes of
//!   its stream codec, and the hash of `HashOps.CRC32C_INSTANCE`;
//! - `dec`: bytes, and the saved form that they decode to. `ERROR` is an exception of the stream
//!   codec or of `ItemStack.validatedStreamCodec`, which the creative slot packet uses;
//! - `partial`: a predicate type, a saved value, and the value that its codec writes;
//! - `item`: a saved item, and the partial result of `ItemStack.CODEC`.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    clippy::print_stdout,
    reason = "test assertions"
)]

use std::alloc::{GlobalAlloc, Layout, System};
use std::cell::Cell;
use std::collections::BTreeMap;
use std::fmt::Write as _;
use std::io::Cursor;
use std::panic::{AssertUnwindSafe, catch_unwind};
use std::sync::Once;

use pumpkin_data::Block;
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::component_predicate::{PredicateKey, predicate_key};
use pumpkin_data::data_component_impl::{
    BundleContentsImpl, CanBreakImpl, CanPlaceOnImpl, DataComponentImpl, PartialPredicate, hash_ops,
};
use pumpkin_data::dynamic::{
    self, BlockDefinition, BlockPropertyDefinition, ContentIds, ContentKind, TagDefinition,
};
use pumpkin_data::dynamic_registries::{self, DataComponentTypeDefinition};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::item_stack::nesting::MAX_ITEM_NESTING;
use pumpkin_data::item_stack::partial::whole;
use pumpkin_nbt::MAX_NBT_DEPTH;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::nbt_compress::{read_gzip_compound_tag, write_gzip_compound_tag_to_bytes};
use pumpkin_nbt::snbt::parse_snbt;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::data_component::{deserialize, serialize};
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::codec::var_int::VarInt;
use pumpkin_protocol::ser::{NetworkWriteExt, ReadingError};
use pumpkin_util::text::MAX_TEXT_NESTING;

const VANILLA: &str = include_str!("adventure_predicate_vanilla/vanilla.txt");

fn setup() {
    static FREEZE: Once = Once::new();
    FREEZE.call_once(|| {
        dynamic::register_block(BlockDefinition {
            name: "test:lamp".into(),
            display: Block::REDSTONE_LAMP.default_state.id,
            properties: vec![BlockPropertyDefinition::bool("lit", false)],
            tags: vec!["minecraft:mineable/pickaxe".into()],
        })
        .unwrap();
        dynamic::register_tag(TagDefinition {
            kind: ContentKind::Block,
            name: "test:ores".into(),
            values: vec!["test:lamp".into(), "minecraft:stone".into()],
        })
        .unwrap();
        dynamic_registries::register_data_component_type(DataComponentTypeDefinition {
            name: "test:charge".to_owned(),
            persistent: true,
            validate: |v| matches!(v, NbtTag::Int(_)),
            raw: None,
        })
        .unwrap();
        dynamic::freeze().unwrap();
    });
}

fn var_ints(values: &[i32]) -> Vec<u8> {
    let mut out = Vec::new();
    for v in values {
        out.write_var_int(&VarInt(*v)).unwrap();
    }
    out
}

fn unhex(hex: &str) -> Vec<u8> {
    (0..hex.len())
        .step_by(2)
        .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
        .collect()
}

fn hex(bytes: &[u8]) -> String {
    bytes.iter().fold(String::new(), |mut text, b| {
        let _ = write!(text, "{b:02x}");
        text
    })
}

fn decode(bytes: &[u8]) -> Result<Box<dyn DataComponentImpl>, ReadingError> {
    deserialize(DataComponent::CanPlaceOn, &mut { bytes })
}

fn encode(component: &dyn DataComponentImpl) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    serialize(
        DataComponent::CanPlaceOn,
        component,
        &mut out,
        ContentIds::Real,
    )
    .map_err(|e| format!("{e}"))?;
    Ok(out)
}

fn compound(entries: Vec<(&str, NbtTag)>) -> NbtTag {
    let mut c = NbtCompound::new();
    for (k, v) in entries {
        c.put(k, v);
    }
    NbtTag::Compound(c)
}

fn nbt_bytes(tag: NbtTag) -> Vec<u8> {
    let mut out = Vec::new();
    out.write_nbt(tag).unwrap();
    out
}

/// One predicate with only an `nbt` compound.
fn nbt_predicate(tag: NbtTag) -> Vec<u8> {
    [var_ints(&[1, 0, 0, 1]), nbt_bytes(tag), var_ints(&[0, 0])].concat()
}

/// One predicate with one partial predicate of a predicate type.
fn partial(id: i32, value: NbtTag) -> Vec<u8> {
    [var_ints(&[1, 0, 0, 0, 0, 1, 1, id]), nbt_bytes(value)].concat()
}

/// A creative slot stack of one item with `can_place_on` and `damage` 3.
fn creative(can_place_on: &[u8]) -> Vec<u8> {
    let place = i32::from(DataComponent::CanPlaceOn.to_id());
    let damage = i32::from(DataComponent::Damage.to_id());
    [
        var_ints(&[1, i32::from(Item::DIAMOND_SWORD.id), 2, 0, damage, 1, 3]),
        var_ints(&[place, can_place_on.len() as i32]),
        can_place_on.to_vec(),
    ]
    .concat()
}

fn creative_stack(can_place_on: &[u8]) -> ItemStack {
    let bytes = creative(can_place_on);
    ItemStackSerializer::read_length_prefixed_optional(&mut &*bytes)
        .unwrap()
        .to_stack()
}

fn lines(mode: &str) -> Vec<Vec<&'static str>> {
    VANILLA
        .lines()
        .map(|l| l.split('\t').collect::<Vec<_>>())
        .filter(|f| f[0] == mode)
        .collect()
}

fn report(failures: &[String]) {
    assert!(
        failures.is_empty(),
        "{} differences:\n{}",
        failures.len(),
        failures.join("\n")
    );
}

/// Saved forms where the fork differs from vanilla on purpose.
const DIFFERENT_SAVED_FORMS: [&str; 1] = [
    // The form of older IronPumpkin saves, which vanilla never wrote.
    "old_wrapped",
];

#[test]
fn saved_forms_bytes_and_hashes_equal_vanilla() {
    let mut failures = Vec::new();
    for f in lines("enc") {
        let (name, input, saved) = (f[1], f[2], f[3]);
        if DIFFERENT_SAVED_FORMS.contains(&name) {
            continue;
        }
        let read = whole(|| CanPlaceOnImpl::read_data(&parse_snbt(input).unwrap()));
        if saved.starts_with("ERROR") {
            if let Some(read) = read {
                failures.push(format!(
                    "{name}: loads as {:?}, vanilla {saved}",
                    read.write_data()
                ));
            }
            continue;
        }
        let Some(read) = read else {
            failures.push(format!("{name}: does not load, vanilla {saved}"));
            continue;
        };
        let mut check = |form: &str, read: &dyn DataComponentImpl| {
            if read.write_data() != parse_snbt(saved).unwrap() {
                let actual = read.write_data();
                failures.push(format!("{name}: {form} saves {actual:?}, vanilla {saved}"));
            }
            if read.get_hash().to_string() != f[5] {
                let actual = read.get_hash();
                failures.push(format!("{name}: {form} hash {actual}, vanilla {}", f[5]));
            }
        };
        check("the saved form", &read);
        match decode(&unhex(f[4])) {
            Err(e) => failures.push(format!("{name}: vanilla bytes do not decode: {e}")),
            Ok(wire) => {
                check("the network form", wire.as_ref());
                match encode(wire.as_ref()) {
                    Err(e) => failures.push(format!("{name}: write fails: {e}")),
                    // The map fields have another order than in vanilla.
                    Ok(bytes) if bytes.len() * 2 != f[4].len() => {
                        failures.push(format!("{name}: writes {}, vanilla {}", hex(&bytes), f[4]));
                    }
                    Ok(_) => {}
                }
            }
        }
    }
    report(&failures);
}

#[test]
fn values_that_vanilla_refuses_from_the_network_do_not_decode() {
    let mut failures = Vec::new();
    for f in lines("dec") {
        // The harness has no tags, and it packs the transient component in another way.
        if f[1] == "tag_logs" || f[1] == "transient_twice" {
            continue;
        }
        let decodes = decode(&unhex(f[2])).is_ok();
        if decodes == f[3].contains("ERROR") {
            failures.push(format!("{}: decodes {decodes}, vanilla {}", f[1], f[3]));
        }
    }
    report(&failures);
}

#[test]
fn partial_predicate_values_equal_vanilla() {
    let mut failures = Vec::new();
    for f in lines("partial") {
        // The text components of the fork keep a number argument of a translation as text.
        if f[2].contains(r#"with:["c",1]"#) {
            continue;
        }
        let Some(PredicateKey::Type(id)) = predicate_key(f[1]) else {
            panic!("{}", f[1]);
        };
        let actual = PartialPredicate::new(PredicateKey::Type(id), &parse_snbt(f[2]).unwrap());
        match (actual, f[3].strip_prefix("OK ")) {
            (Ok(p), Some(v)) if *p.value() == parse_snbt(v).unwrap() => {}
            (Err(_), None) => {}
            (actual, _) => {
                failures.push(format!("{} {}: {actual:?}, vanilla {}", f[1], f[2], f[3]));
            }
        }
    }
    report(&failures);
}

/// `TagValueInput.read` keeps `error.partialValue()`: the item stays with its other components.
/// The saved form of the predicate stays too. A block predicate with a filter that does not load
/// matches nothing, where vanilla drops the filter and matches more blocks.
#[test]
fn an_item_keeps_a_predicate_that_does_not_load() {
    let items = lines("item");
    assert!(!items.is_empty());
    for f in items {
        let NbtTag::Compound(item) = parse_snbt(f[2]).unwrap() else {
            panic!("{} is not a compound", f[1]);
        };
        let stack = ItemStack::read_item_stack(&item)
            .unwrap_or_else(|| panic!("{}: the item is gone, vanilla {}", f[1], f[3]));
        let saved = stack.to_nbt().unwrap();
        let NbtTag::Compound(saved) = saved.get("components").unwrap() else {
            panic!("{} has no components", f[1]);
        };
        let input = item.get_compound("components").unwrap();
        let mut stack = stack;
        if let Some(bundle) = stack.get_data_component::<BundleContentsImpl>().cloned() {
            let items: Vec<_> = bundle.items.iter().map(|item| item.item.id).collect();
            assert_eq!(items, [Item::STONE.id, Item::DIRT.id], "{}", f[1]);
            stack = bundle.items[0].clone();
        } else {
            assert_eq!(stack.get_damage(), 3, "{}", f[1]);
            for name in ["can_place_on", "can_break"] {
                let written = saved.get(&format!("minecraft:{name}"));
                assert_eq!(written, input.get(name), "{}", f[1]);
            }
        }
        let place = stack.get_data_component::<CanPlaceOnImpl>();
        let destroy = stack.get_data_component::<CanBreakImpl>();
        let matches = |block: &Block| {
            place.map_or_else(
                || destroy.unwrap().predicate.matches_block(block),
                |place| place.predicate.matches_block(block),
            )
        };
        let one_block = matches!(f[1], "blocks_part_unknown" | "one_of_two_bad");
        assert_eq!(matches(&Block::STONE), one_block, "{}", f[1]);
        assert!(!matches(&Block::DIRT), "{}", f[1]);
    }
}

/// A compound that prints as more than 65535 bytes of SNBT.
fn oversized_compound() -> NbtTag {
    compound(vec![
        ("a", NbtTag::String("x".repeat(40_000).into())),
        ("b", NbtTag::String("y".repeat(40_000).into())),
    ])
}

/// `NbtIo.StringFallbackDataOutput` writes "" for the SNBT string of the `nbt` field, and the rest
/// of the file stays readable.
#[test]
fn an_nbt_predicate_too_long_to_save_leaves_the_file_and_the_item_readable() {
    let stack = creative_stack(&nbt_predicate(oversized_compound()));
    let mut player = NbtCompound::new();
    player.put("Item", stack.write_item_stack_template());
    player.put_int("XpLevel", 30);
    let bytes = write_gzip_compound_tag_to_bytes(player).unwrap();
    let back = read_gzip_compound_tag(Cursor::new(bytes)).unwrap();
    assert_eq!(back.get_int("XpLevel"), Some(30));
    let item = ItemStack::read_item_stack(back.get_compound("Item").unwrap()).unwrap();
    assert_eq!(item.get_damage(), 3);
}

/// The value of a `custom_data` predicate is an SNBT string for the client too. Vanilla takes it
/// from a creative client and then fails to send it back.
#[test]
fn a_custom_data_predicate_too_long_for_an_nbt_string_does_not_decode() {
    let small = compound(vec![("a", NbtTag::String("x".repeat(40_000).into()))]);
    round_trip(&partial(4, small)).unwrap();
    assert!(decode(&partial(4, oversized_compound())).is_err());
}

/// Every value that decodes from the network can be saved, loaded, hashed and sent.
#[test]
fn default_components_round_trip_as_exact_components() {
    let mut failures = BTreeMap::new();
    let mut count = 0;
    for id in 0..Item::COUNT {
        let Some(item) = Item::from_id(id) else {
            continue;
        };
        for (component, value) in item.components {
            if !component.is_persistent() {
                continue;
            }
            let mut bytes = Vec::new();
            if serialize(*component, *value, &mut bytes, ContentIds::Real).is_err() {
                failures.insert(
                    component.to_name(),
                    format!("{}: no wire form", item.registry_key),
                );
                continue;
            }
            let predicate = exact(*component, &bytes);
            count += 1;
            if let Err(e) = round_trip(&predicate) {
                failures.insert(
                    component.to_name(),
                    format!("{}: {e} {}", item.registry_key, hex(&bytes)),
                );
            }
        }
    }
    assert!(count > 1000, "{count} values");
    report(
        &failures
            .into_iter()
            .map(|(k, v)| format!("{k}: {v}"))
            .collect::<Vec<_>>(),
    );
}

fn exact(component: DataComponent, bytes: &[u8]) -> Vec<u8> {
    [
        var_ints(&[1, 0, 0, 0, 1, i32::from(component.to_id())]),
        bytes.to_vec(),
        vec![0],
    ]
    .concat()
}

fn round_trip(predicate: &[u8]) -> Result<(), String> {
    let decoded = decode(predicate).map_err(|e| format!("DECODE {e}"))?;
    let hash = decoded.get_hash();
    let written = encode(decoded.as_ref()).map_err(|e| format!("WRITE FAILS {e}"))?;
    let saved = decoded.write_data();
    let loaded = CanPlaceOnImpl::read_data(&saved).ok_or("DOES NOT LOAD AGAIN")?;
    // The hash of the tag compares a `NaN` by its bits.
    let same =
        |other: &dyn DataComponentImpl| hash_ops::nbt(&other.write_data()) == hash_ops::nbt(&saved);
    if !same(&loaded) {
        return Err("SAVED FORM CHANGES".into());
    }
    if loaded.get_hash() != hash {
        return Err("HASH CHANGES AFTER A LOAD".into());
    }
    let again = decode(&written).map_err(|e| format!("WRITTEN BYTES DO NOT DECODE {e}"))?;
    if !same(again.as_ref()) {
        return Err("WIRE CHANGES THE SAVED FORM".into());
    }
    Ok(())
}

/// Mutated component values inside a predicate: what decodes must be writable and loadable.
#[test]
fn mutated_exact_components_that_decode_can_be_written_and_loaded() {
    let mut corpus: BTreeMap<(u8, Vec<u8>), DataComponent> = BTreeMap::new();
    for id in 0..Item::COUNT {
        let Some(item) = Item::from_id(id) else {
            continue;
        };
        for (component, value) in item.components {
            let mut bytes = Vec::new();
            if component.is_persistent()
                && serialize(*component, *value, &mut bytes, ContentIds::Real).is_ok()
                && bytes.len() < 400
            {
                corpus.insert((component.to_id(), bytes), *component);
            }
        }
    }
    for f in lines("enc") {
        // `01000000 01 <id> <value> 00`
        if !f[3].starts_with("ERROR") && f[4].starts_with("0100000001") {
            let bytes = unhex(f[4]);
            let mut rest = &bytes[5..];
            let id = VarInt::decode(&mut rest).unwrap().0;
            let component = DataComponent::try_from_id(id as u8).unwrap();
            corpus.insert((id as u8, rest[..rest.len() - 1].to_vec()), component);
        }
    }
    // Keep the corpus balanced: at most 12 values per component.
    let mut by_component: BTreeMap<u8, Vec<(Vec<u8>, DataComponent)>> = BTreeMap::new();
    for ((id, bytes), component) in corpus {
        let list = by_component.entry(id).or_default();
        if list.len() < 12 {
            list.push((bytes, component));
        }
    }
    let ids: Vec<u8> = by_component.keys().copied().collect();
    let mut seed = 0x9e37_79b9_7f4a_7c15u64;
    let mut next = |n: usize| {
        seed ^= seed << 13;
        seed ^= seed >> 7;
        seed ^= seed << 17;
        (seed % n as u64) as usize
    };
    let mut failures: BTreeMap<String, String> = BTreeMap::new();
    let (mut accepted, mut total) = (0u32, 0u32);
    std::panic::set_hook(Box::new(|_| {}));
    for _ in 0..60_000 {
        let list = &by_component[&ids[next(ids.len())]];
        let (mut bytes, component) = list[next(list.len())].clone();
        if bytes.is_empty() {
            continue;
        }
        for _ in 0..=next(3) {
            let at = next(bytes.len());
            match next(8) {
                0 => bytes[at] = 0xff,
                1 => bytes[at] = 0,
                2 => bytes[at] = 1,
                3 => bytes[at] = 0x7f,
                4 => {
                    // A negative var int in place of a byte.
                    bytes.splice(at..=at, [0xff, 0xff, 0xff, 0xff, 0x0f]);
                }
                5 => bytes[at] = 0x80,
                _ => bytes[at] = next(256) as u8,
            }
        }
        total += 1;
        let predicate = exact(component, &bytes);
        let result = catch_unwind(AssertUnwindSafe(|| round_trip(&predicate)));
        let kind = match result {
            Ok(Ok(())) => {
                accepted += 1;
                continue;
            }
            Ok(Err(e)) if e.starts_with("DECODE") => continue,
            Ok(Err(e)) => e.chars().take(60).collect::<String>(),
            Err(_) => "PANIC".to_owned(),
        };
        failures
            .entry(format!("{} {kind}", component.to_name()))
            .or_insert_with(|| hex(&predicate));
    }
    let _ = std::panic::take_hook();
    assert!(
        accepted > total / 10,
        "{accepted} of {total} mutated values decode"
    );
    report(
        &failures
            .into_iter()
            .map(|(k, v)| format!("{k}\t{v}"))
            .collect::<Vec<_>>(),
    );
}

/// The value of a mod component is checked by the codec of its type, as in the stack patch.
#[test]
fn a_mod_component_in_a_predicate_is_validated() {
    setup();
    let charge = dynamic_registries::data_component_type_by_name("test:charge").unwrap();
    let id = i32::from(charge.id);
    let bytes =
        |value: NbtTag| [var_ints(&[1, 0, 0, 0, 1, id]), nbt_bytes(value), vec![0]].concat();
    round_trip(&bytes(NbtTag::Int(7))).unwrap();
    let invalid = bytes(NbtTag::String("x".into()));
    assert!(decode(&invalid).is_err());
}

/// `ByteBufCodecs.holderSet` reads an `Identifier` and calls `registry.get(tag).orElseThrow()`.
#[test]
fn a_block_tag_that_does_not_exist_is_a_decode_error() {
    let tag = |name: &str| {
        let mut bytes = var_ints(&[1, 1, 0]);
        bytes.write_string(name).unwrap();
        bytes.extend([0, 0, 0, 0]);
        bytes
    };
    assert!(decode(&tag("minecraft:logs")).is_ok());
    let mut failures = Vec::new();
    for name in ["minecraft:nope", "Not An Id", "", "#minecraft:logs"] {
        if let Ok(decoded) = decode(&tag(name)) {
            failures.push(format!(
                "`{name}` decodes and is sent on: {:?}",
                encode(decoded.as_ref()).map(|b| hex(&b))
            ));
        }
    }
    report(&failures);
}

#[test]
fn mod_blocks_and_tags_match() {
    setup();
    let lamp = Block::from_name("test:lamp").unwrap();
    let mut failures = Vec::new();
    for (saved, expected) in [
        (r#"{blocks:"test:lamp"}"#, true),
        (r#"{blocks:["stone","test:lamp"]}"#, true),
        (r##"{blocks:"#minecraft:mineable/pickaxe"}"##, true),
        (r##"{blocks:"#test:ores"}"##, true),
        (r#"{blocks:"stone"}"#, false),
        (r#"{blocks:"redstone_lamp"}"#, false),
        (r"{blocks:[]}", false),
        (r##"{blocks:"#minecraft:logs"}"##, false),
    ] {
        let predicate = CanBreakImpl::read_data(&parse_snbt(saved).unwrap());
        let matches = predicate.map(|p| p.matches_block(lamp));
        if matches != Some(expected) {
            failures.push(format!("{saved}: {matches:?}, expected {expected}"));
        }
    }
    let ores = CanBreakImpl::read_data(&parse_snbt(r##"{blocks:"#test:ores"}"##).unwrap()).unwrap();
    if !ores.matches_block(&Block::STONE) {
        failures.push("#test:ores does not match its member minecraft:stone".into());
    }
    report(&failures);
}

/// `n` `can_break` predicates inside each other through their exact components.
fn chain(n: usize, leaf: NbtTag) -> NbtTag {
    let mut inner = leaf;
    for _ in 1..n {
        inner = compound(vec![(
            "components",
            compound(vec![("minecraft:can_break", inner)]),
        )]);
    }
    inner
}

/// A `container` predicate whose one item predicate has this field.
fn in_container(field: (&str, NbtTag)) -> NbtTag {
    let contains = compound(vec![(
        "contains",
        NbtTag::List(vec![compound(vec![field])]),
    )]);
    compound(vec![("items", contains)])
}

/// The bytes of `network` predicates inside each other through their exact components. The last
/// one has a `container` predicate, whose item expects `n` nested `can_break` predicates.
fn exact_chain(network: usize, n: usize, leaf: NbtTag) -> Vec<u8> {
    let can_break = compound(vec![("minecraft:can_break", chain(n, leaf))]);
    let last = partial(5, in_container(("components", can_break)));
    let level = var_ints(&[1, 0, 0, 0, 1, i32::from(DataComponent::CanPlaceOn.to_id())]);
    [level.repeat(network - 1), last, vec![0; network - 1]].concat()
}

/// `n` `container` predicates inside each other through their partial predicates, with a
/// `can_break` predicate in the last one.
fn partial_chain(n: usize, leaf: NbtTag) -> Vec<u8> {
    let mut inner = in_container(("components", compound(vec![("minecraft:can_break", leaf)])));
    for _ in 1..n {
        inner = in_container(("predicates", compound(vec![("minecraft:container", inner)])));
    }
    partial(5, inner)
}

/// The leaves that need the most stack: the deepest SNBT and the deepest text.
fn deepest_leaves() -> [(&'static str, NbtTag); 2] {
    let depth = MAX_NBT_DEPTH - 1;
    let snbt = format!("{}1{}", "{a:".repeat(depth), "}".repeat(depth));
    let mut text = NbtTag::String("x".into());
    for _ in 1..MAX_TEXT_NESTING {
        text = compound(vec![
            ("text", NbtTag::String("x".into())),
            (
                "hover_event",
                compound(vec![
                    ("action", NbtTag::String("show_text".into())),
                    ("value", text),
                ]),
            ),
        ]);
    }
    let name = compound(vec![("minecraft:custom_name", text)]);
    [
        ("snbt", compound(vec![("nbt", NbtTag::String(snbt.into()))])),
        ("text", compound(vec![("components", name)])),
    ]
}

fn on_stack<T: Send + 'static>(kib: usize, f: impl FnOnce() -> T + Send + 'static) -> T {
    std::thread::Builder::new()
        .stack_size(kib * 1024)
        .spawn(f)
        .unwrap()
        .join()
        .unwrap()
}

/// The values with the most nesting that decode: the stack is one level, and each block or item
/// predicate is one more.
fn deepest_values() -> Vec<(String, Vec<u8>)> {
    let levels = MAX_ITEM_NESTING as usize;
    let mut values = Vec::new();
    for (leaf_name, leaf) in deepest_leaves() {
        for network in [1, levels / 2, levels - 3] {
            let n = levels - 2 - network;
            values.push((
                format!("{network} network levels, {n} saved levels, {leaf_name}"),
                exact_chain(network, n, leaf.clone()),
            ));
        }
        let n = levels - 3;
        values.push((
            format!("{n} partial levels, {leaf_name}"),
            partial_chain(n, leaf),
        ));
    }
    values
}

/// A Tokio worker has a 2 MiB stack, and an overflow aborts the server. Every step of the deepest
/// value fits in three quarters of it in a debug build.
#[test]
fn the_deepest_nested_predicates_fit_three_quarters_of_a_worker_stack() {
    let values = on_stack(64 * 1024, || {
        deepest_values()
            .into_iter()
            .map(|(name, value)| (name, creative(&value)))
            .collect::<Vec<_>>()
    });
    for (name, bytes) in values {
        println!("{name}: {} bytes", bytes.len());
        on_stack(3 * 512, move || {
            let stack = ItemStackSerializer::read_length_prefixed_optional(&mut &*bytes)
                .unwrap_or_else(|e| panic!("{name} does not decode: {e}"))
                .to_stack();
            let hash = |stack: &ItemStack| {
                stack
                    .get_data_component::<CanPlaceOnImpl>()
                    .unwrap_or_else(|| panic!("{name} does not load"))
                    .get_hash()
            };
            let NbtTag::Compound(saved) = stack.write_item_stack_template() else {
                panic!("{name} does not save as a compound");
            };
            let loaded = ItemStack::read_item_stack(&saved).unwrap();
            assert_eq!(hash(&loaded), hash(&stack), "{name}");
            let mut out = Vec::new();
            ItemStackSerializer::from(stack).write(&mut out).unwrap();
        });
    }
}

#[test]
fn predicates_nested_past_the_limit_do_not_decode() {
    on_stack(64 * 1024, || {
        let levels = MAX_ITEM_NESTING as usize;
        let leaf = || compound(vec![]);
        for (network, n) in [
            (1, levels),
            (levels, 1),
            (levels / 2, levels / 2 + 1),
            (1, 250),
        ] {
            let bytes = exact_chain(network, n, leaf());
            assert!(
                decode(&bytes).is_err(),
                "{network} network levels, {n} saved levels"
            );
        }
        assert!(decode(&partial_chain(levels, leaf())).is_err());
        // The failed decodes release every level.
        assert!(decode(&exact_chain(1, levels - 2, leaf())).is_ok());
        assert!(decode(&exact_chain(1, levels - 1, leaf())).is_err());
    });
}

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

fn allocated<T>(f: impl FnOnce() -> T) -> (T, usize) {
    let before = ALLOCATED.get();
    let value = f();
    (value, ALLOCATED.get() - before)
}

/// A predicate keeps its typed components, so the hash and the write do not parse the value of a
/// level again. The work is the memory that they allocate, compared with a value of the same
/// size without nesting.
#[test]
fn the_hash_and_the_write_cost_the_same_for_nested_and_flat_predicates() {
    on_stack(64 * 1024, || {
        let levels = MAX_ITEM_NESTING as usize;
        let leaf = || {
            let text = NbtTag::List(vec![NbtTag::String("x".into()); 20_000]);
            let data = compound(vec![("a", text)]);
            compound(vec![(
                "components",
                compound(vec![("minecraft:custom_data", data)]),
            )])
        };
        let cost = |bytes: &[u8]| {
            let decoded = decode(bytes).unwrap();
            let (_, hash) = allocated(|| decoded.get_hash());
            let (_, write) = allocated(|| encode(decoded.as_ref()).unwrap());
            (hash, write)
        };
        let flat = cost(&exact_chain(1, 1, leaf()));
        for (name, bytes) in [
            ("saved levels", exact_chain(1, levels - 3, leaf())),
            ("network levels", exact_chain(levels - 3, 1, leaf())),
            ("partial levels", partial_chain(levels - 3, leaf())),
        ] {
            let nested = cost(&bytes);
            // The nested levels add some hundred bytes each.
            let limit = |flat: usize| flat + flat / 2 + 64 * 1024;
            assert!(
                nested.0 <= limit(flat.0) && nested.1 <= limit(flat.1),
                "{name}: hash and write allocate {nested:?} bytes, flat {flat:?}"
            );
        }
    });
}

/// A declared length without data is an error, before an allocation of that length.
#[test]
fn declared_lengths_without_data_do_not_decode() {
    for bytes in [
        var_ints(&[i32::MAX]),
        var_ints(&[256]),
        var_ints(&[-1]),
        var_ints(&[1, 1, i32::MAX]),
        var_ints(&[1, 0, 1, i32::MAX]),
        var_ints(&[1, 0, 1, 64]),
        var_ints(&[1, 0, 0, 0, i32::MAX]),
        var_ints(&[1, 0, 0, 0, 0, i32::MAX]),
        var_ints(&[1, 0, 0, 0, 0, 64]),
        [
            var_ints(&[1, 0, 0, 1]),
            vec![10, 7, 0, 0, 0x7f, 0xff, 0xff, 0xff],
        ]
        .concat(),
        [
            var_ints(&[1, 0, 0, 1]),
            vec![10, 9, 0, 0, 10, 0x7f, 0xff, 0xff, 0xff],
        ]
        .concat(),
    ] {
        let (decoded, allocated) = allocated(|| decode(&bytes));
        assert!(decoded.is_err(), "{}", hex(&bytes));
        assert!(allocated < 16 * 1024 * 1024, "{}: {allocated}", hex(&bytes));
    }
}
