//! Cost of `has_tag`: a tag as generated, a tag that a data pack changed and a mod entry.
#![allow(
    clippy::all,
    clippy::pedantic,
    clippy::nursery,
    clippy::cargo,
    clippy::unwrap_used
)]

use std::collections::{BTreeMap, HashMap};
use std::hint::black_box;

use criterion::{Criterion, criterion_group, criterion_main};
use pumpkin_data::dynamic::{self, BlockDefinition};
use pumpkin_data::loaded_tags::{self, ResolvedTag, Tag};
use pumpkin_data::tag::{self, RegistryKey, Taggable, get_latest_map};
use pumpkin_data::{Block, BlockId};

/// Puts the block tags in use with `member` added to `changed`, as a data pack load does.
fn load_with_a_changed_tag(changed: &Tag, member: &Block) {
    let tags: BTreeMap<String, ResolvedTag> = get_latest_map(RegistryKey::Block)
        .values()
        .map(|tag| {
            let mut resolved = ResolvedTag {
                values: tag.values().iter().map(str::to_owned).collect(),
                ids: tag.ids().to_vec(),
            };
            if tag.name() == changed.name() {
                resolved.values.push(member.name.to_owned());
                resolved.ids.push(member.id.as_u16());
            }
            (tag.name().to_owned(), resolved)
        })
        .collect();
    loaded_tags::load(HashMap::from([(RegistryKey::Block, tags)]));
}

/// The first 64 blocks, checked against `tag`.
fn count(blocks: &[&'static Block], tag: &'static Tag) -> usize {
    blocks
        .iter()
        .filter(|block| black_box(**block).has_tag(black_box(tag)))
        .count()
}

fn bench_has_tag(c: &mut Criterion) {
    dynamic::register_block(BlockDefinition {
        name: "bench:block".to_owned(),
        display: Block::STONE.default_state.id,
        properties: Vec::new(),
        tags: Vec::new(),
    })
    .unwrap();
    dynamic::freeze().unwrap();

    let unchanged = &tag::Block::MINECRAFT_ANVIL;
    let changed = &tag::Block::MINECRAFT_WOOL;
    let joined = &tag::Block::MINECRAFT_MINEABLE_PICKAXE;
    load_with_a_changed_tag(changed, &Block::STONE);
    assert!(Block::STONE.has_tag(changed));

    let blocks: Vec<&'static Block> = (0..64)
        .map(|id| Block::from_id(BlockId::new(id).unwrap()))
        .collect();
    let mod_block = Block::from_name("bench:block").unwrap();
    assert!(mod_block.has_tag(joined));
    let mod_blocks = vec![mod_block; 64];

    c.bench_function("has_tag/unchanged", |b| {
        b.iter(|| count(&blocks, unchanged))
    });
    c.bench_function("has_tag/changed", |b| b.iter(|| count(&blocks, changed)));
    c.bench_function("has_tag/mod_entry", |b| {
        b.iter(|| count(&mod_blocks, joined))
    });
}

criterion_group!(benches, bench_has_tag);
criterion_main!(benches);
