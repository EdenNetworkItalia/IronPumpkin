//! The tags packet after a data pack load: a `Real` client gets the ids of mod entries, a
//! `Display` client only the vanilla ids of each tag. The content registry and the tags in use
//! are process-wide, so this file is its own test binary with one test.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

use std::collections::{BTreeMap, HashMap};

use pumpkin_data::dynamic::{self, BlockDefinition, ContentIds};
use pumpkin_data::dynamic_registries::{self, MobEffectDefinition};
use pumpkin_data::effect::{MobEffectCategory, StatusEffect};
use pumpkin_data::loaded_tags::{self, ResolvedTag};
use pumpkin_data::tag::RegistryKey;
use pumpkin_data::{Block, BlockId};
use pumpkin_protocol::java::client::config::CUpdateTags;
use pumpkin_protocol::ser::NetworkReadExt;
use pumpkin_protocol::{ClientPacket, EncodingKey};
use pumpkin_util::version::JavaMinecraftVersion;

/// Registry id -> tag name -> member ids.
type Tags = BTreeMap<String, BTreeMap<String, Vec<i32>>>;

fn sent_tags(ids: ContentIds) -> Tags {
    let mut body = Vec::new();
    CUpdateTags::new(&loaded_tags::snapshot())
        .write_packet_data(
            &mut body,
            &EncodingKey::new(JavaMinecraftVersion::V_26_3, ids),
        )
        .unwrap();
    let mut read = body.as_slice();
    let mut registries = Tags::new();
    for _ in 0..read.get_var_int().unwrap().0 {
        let registry = read.get_str().unwrap().to_string();
        let mut tags = BTreeMap::new();
        for _ in 0..read.get_var_int().unwrap().0 {
            let name = read.get_str().unwrap().to_string();
            let len = read.get_var_int().unwrap().0;
            let ids = (0..len).map(|_| read.get_var_int().unwrap().0).collect();
            tags.insert(name, ids);
        }
        registries.insert(registry, tags);
    }
    assert!(read.is_empty());
    registries
}

fn one_tag(name: &str, ids: &[u16]) -> BTreeMap<String, ResolvedTag> {
    BTreeMap::from([(
        name.to_owned(),
        ResolvedTag {
            values: Vec::new(),
            ids: ids.to_vec(),
        },
    )])
}

#[test]
fn pack_tags_reach_each_client_with_the_ids_it_knows() {
    dynamic::register_block(BlockDefinition {
        name: "test:ore".to_owned(),
        display: Block::STONE.default_state.id,
        properties: Vec::new(),
        tags: Vec::new(),
    })
    .unwrap();
    dynamic_registries::register_mob_effect(MobEffectDefinition {
        name: "test:shock".to_owned(),
        category: MobEffectCategory::Harmful,
        color: 0,
        attribute_modifiers: Vec::new(),
    })
    .unwrap();
    dynamic::freeze().unwrap();
    let ore = Block::from_name("test:ore").unwrap().id.as_u16();
    let dirt = BlockId::DIRT.as_u16();
    let speed = u16::from(StatusEffect::SPEED.id);
    let shock = u16::from(StatusEffect::from_minecraft_name("test:shock").unwrap().id);

    // A registry that no pack tags is not in the packet.
    assert!(!sent_tags(ContentIds::Real).contains_key("minecraft:mob_effect"));

    loaded_tags::load(HashMap::from([
        (
            RegistryKey::Block,
            one_tag("minecraft:mineable/pickaxe", &[dirt, ore]),
        ),
        (RegistryKey::MobEffect, one_tag("test:bad", &[speed, shock])),
    ]));

    for (ids, blocks, effects) in [
        (ContentIds::Display, vec![dirt], vec![speed]),
        (ContentIds::Real, vec![dirt, ore], vec![speed, shock]),
    ] {
        let tags = sent_tags(ids);
        let members = |ids: &[u16]| ids.iter().map(|&id| i32::from(id)).collect::<Vec<_>>();
        assert_eq!(
            tags["minecraft:block"]["minecraft:mineable/pickaxe"],
            members(&blocks),
            "{ids:?}"
        );
        assert_eq!(
            tags["minecraft:mob_effect"]["test:bad"],
            members(&effects),
            "{ids:?}"
        );
    }
}
