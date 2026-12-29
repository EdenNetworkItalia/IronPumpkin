//! A structure template keeps the block state of a mod block: when it parses, places, turns and
//! saves. The content registry is process-wide and freezes once, so this file is its own test
//! binary.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails on the first error"
)]

use std::sync::LazyLock;

use pumpkin_data::dynamic::{self, BlockDefinition, BlockPropertyDefinition};
use pumpkin_data::{Block, BlockState, BlockStateId, Mirror, Rotation};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::{RandomImpl, legacy_rand::LegacyRand};
use pumpkin_world::generation::structure::template::{
    BlockStateResolver, PaletteEntry, StructureProcessor, StructureTemplate,
    register_dynamic_processor_list,
};

/// `color` has no vanilla property kind, `age` goes above the values that a vanilla property can
/// name, and `facing` is a vanilla kind.
static SPROUT: LazyLock<&'static Block> = LazyLock::new(|| {
    dynamic::register_block(BlockDefinition {
        name: "test:sprout".to_string(),
        display: Block::STONE.default_state.id,
        properties: vec![
            BlockPropertyDefinition::int("age", 0, 30, 0),
            BlockPropertyDefinition::enumeration("color", &["red", "green", "blue"], "red"),
            BlockPropertyDefinition::enumeration(
                "facing",
                &["north", "east", "south", "west"],
                "north",
            ),
        ],
        tags: Vec::new(),
    })
    .unwrap();
    dynamic::freeze().unwrap();
    Block::from_name("test:sprout").unwrap()
});

const BLUE: [(&str, &str); 3] = [("age", "30"), ("color", "blue"), ("facing", "north")];

fn state(properties: &[(&str, &str)]) -> BlockStateId {
    SPROUT
        .from_string_properties(properties)
        .to_state_id(&SPROUT)
}

fn entry_nbt(name: &str, properties: &[(&str, &str)]) -> NbtCompound {
    let mut entry = NbtCompound::new();
    entry.put_string("id", name.to_string());
    let mut compound = NbtCompound::new();
    for (key, value) in properties {
        compound.put_string(key, (*value).to_string());
    }
    entry.put_compound("properties", compound);
    entry
}

/// A template of one block with the palette entry `entry`, read after the mod registered.
fn template(entry: NbtCompound) -> StructureTemplate {
    LazyLock::force(&SPROUT);
    let ints = |values: [i32; 3]| values.map(NbtTag::Int).to_vec();
    let mut block = NbtCompound::new();
    block.put_list("pos", ints([0, 0, 0]));
    block.put_int("state", 0);
    let mut nbt = NbtCompound::new();
    nbt.put_list("size", ints([1, 1, 1]));
    nbt.put_list("palette", vec![NbtTag::Compound(entry)]);
    nbt.put_list("blocks", vec![NbtTag::Compound(block)]);
    StructureTemplate::from_nbt_compound(&nbt).unwrap()
}

fn placed(
    template: &StructureTemplate,
    rotation: Rotation,
    mirror: Mirror,
) -> Option<BlockStateId> {
    let entry = &template.palettes[0].blocks()[0].state;
    BlockStateResolver::resolve(entry, rotation, mirror).map(|state| state.id)
}

fn saved_entry(template: &StructureTemplate) -> NbtCompound {
    let saved = template.save();
    let [NbtTag::Compound(entry)] = saved.get_list("palette").unwrap() else {
        panic!("one palette entry")
    };
    entry.clone()
}

/// `StructureTemplate.Palette` holds `BlockState`s, read by `NbtUtils.readBlockState`.
#[test]
fn places_the_state_of_a_mod_block() {
    let blue = state(&BLUE);
    let template = template(entry_nbt("test:sprout", &BLUE));
    assert_eq!(placed(&template, Rotation::None, Mirror::None), Some(blue));
}

/// `StructureTemplate.placeInWorld` mirrors and rotates the whole state: a property that the
/// transform does not name keeps its value.
#[test]
fn turns_a_mod_block_without_losing_properties() {
    let template = template(entry_nbt("test:sprout", &BLUE));
    let east = state(&[("age", "30"), ("color", "blue"), ("facing", "east")]);
    let south = state(&[("age", "30"), ("color", "blue"), ("facing", "south")]);
    assert_eq!(
        placed(&template, Rotation::Clockwise90, Mirror::None),
        Some(east)
    );
    assert_eq!(
        placed(&template, Rotation::None, Mirror::LeftRight),
        Some(south)
    );

    let entry = &template.palettes[0].blocks()[0].state;
    let turned = entry.rotate(Rotation::Clockwise90);
    assert_eq!(
        BlockStateResolver::resolve_simple(&turned).map(|state| state.id),
        Some(east)
    );
}

/// `StructureTemplate.save` writes `NbtUtils.writeBlockState` for each palette entry.
#[test]
fn saves_every_property_of_a_mod_block() {
    let template = template(entry_nbt("test:sprout", &BLUE));
    assert_eq!(saved_entry(&template), entry_nbt("test:sprout", &BLUE));
}

/// `StructureTemplate.fillFromWorld` keeps the state of the world, which the entry of a capture
/// holds as its state id.
#[test]
fn saves_every_property_of_a_captured_mod_block() {
    let mut entry = PaletteEntry::new("test:sprout".to_string());
    entry.state_id = Some(state(&BLUE));
    assert_eq!(entry.to_nbt_compound(), entry_nbt("test:sprout", &BLUE));
}

#[test]
fn keeps_the_entry_of_an_absent_mod() {
    let entry = entry_nbt("gone:lamp", &[("glow", "bright")]);
    let template = template(entry.clone());
    assert_eq!(saved_entry(&template), entry);
    assert_eq!(placed(&template, Rotation::None, Mirror::None), None);
}

#[test]
fn keeps_a_value_that_has_no_state() {
    let entry = entry_nbt("test:sprout", &[("color", "pink"), ("facing", "west")]);
    let template = template(entry.clone());
    assert_eq!(saved_entry(&template), entry);
    assert_eq!(
        placed(&template, Rotation::None, Mirror::None),
        Some(state(&[("facing", "west")]))
    );
}

/// The `final_state` of a jigsaw block, which `BlockStateParser.parseForBlock` reads.
#[test]
fn reads_the_properties_of_a_mod_block_string() {
    let blue = state(&BLUE);
    let entry = PaletteEntry::from_string("test:sprout[age=30,color=blue,facing=north]");
    assert_eq!(
        BlockStateResolver::resolve_simple(&entry).map(|state| state.id),
        Some(blue)
    );
}

/// `ProcessorRule.outputState` is a full `BlockState`.
#[test]
fn a_rule_output_keeps_mod_properties() {
    let blue = state(&BLUE);
    let processors = register_dynamic_processor_list(
        "test:sprouting",
        r#"[{"processor_type":"minecraft:rule","rules":[{
            "input_predicate":{"predicate_type":"minecraft:always_true"},
            "output_state":{"id":"test:sprout",
                "properties":{"age":"30","color":"blue","facing":"north"}}}]}]"#,
    )
    .unwrap();
    let [StructureProcessor::Rule(rules)] = processors.as_ref() else {
        panic!("one rule processor")
    };
    assert_eq!(rules[0].output_state.id, blue);
}

/// `BlockStateMatchTest.test` and `RandomBlockStateMatchTest.test` compare the whole state.
#[test]
fn rule_predicates_compare_every_mod_property() {
    let blue = state(&[("color", "blue")]);
    let old_blue = state(&BLUE);
    let processors = register_dynamic_processor_list(
        "test:matching",
        r#"[{"processor_type":"minecraft:rule","rules":[
            {"input_predicate":{"predicate_type":"minecraft:blockstate_match",
                "block_state":{"id":"test:sprout","properties":{"color":"blue"}}},
             "output_state":"minecraft:stone"},
            {"input_predicate":{"predicate_type":"minecraft:random_blockstate_match",
                "probability":1.0,
                "block_state":{"id":"test:sprout","properties":{"color":"blue"}}},
             "output_state":"minecraft:stone"}]}]"#,
    )
    .unwrap();
    let [StructureProcessor::Rule(rules)] = processors.as_ref() else {
        panic!("one rule processor")
    };
    let mut random = LegacyRand::from_seed(0);
    for rule in rules {
        let mut matches = |id| {
            rule.input_predicate
                .test(BlockState::from_id(id), &mut random)
        };
        assert!(matches(blue));
        assert!(!matches(old_blue));
        assert!(!matches(SPROUT.default_state.id));
    }
}
