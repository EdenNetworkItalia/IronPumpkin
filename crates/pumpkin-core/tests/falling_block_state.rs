//! A falling block keeps the state of a mod block over a save and a load. The content registry is
//! process-wide and freezes once, so this file is its own test binary.
#![expect(clippy::unwrap_used, reason = "a test fails on the first error")]

mod support;

use pumpkin_core::entity::r#type::load_entity_from_nbt;
use pumpkin_data::Block;
use pumpkin_data::dynamic::{self, BlockDefinition, BlockPropertyDefinition};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::vector3::Vector3;

/// Vanilla `FallingBlockEntity.addAdditionalSaveData` stores the whole `BlockState`.
#[test]
fn a_falling_block_keeps_every_mod_property() {
    dynamic::register_block(BlockDefinition {
        name: "test:sprout".to_string(),
        display: Block::STONE.default_state.id,
        properties: vec![
            BlockPropertyDefinition::int("age", 0, 30, 0),
            BlockPropertyDefinition::enumeration("color", &["red", "green", "blue"], "red"),
        ],
        tags: Vec::new(),
    })
    .unwrap();
    let server = support::server();
    let world = server.worlds.load()[0].clone();

    let mut properties = NbtCompound::new();
    properties.put_string("age", "30".to_string());
    properties.put_string("color", "blue".to_string());
    let mut state = NbtCompound::new();
    state.put_string("id", "test:sprout".to_string());
    state.put_compound("properties", properties);
    let mut record = NbtCompound::new();
    record.put_string("id", "minecraft:falling_block".to_string());
    record.put_list("Pos", [8.5, 64.0, 8.5].map(NbtTag::Double).to_vec());
    record.put_compound("BlockState", state.clone());

    let entity = load_entity_from_nbt(&record, Vector3::default(), &world).unwrap();
    let mut saved = NbtCompound::new();
    entity.save_nbt(&mut saved);
    assert_eq!(saved.get_compound("BlockState"), Some(&state));
}
