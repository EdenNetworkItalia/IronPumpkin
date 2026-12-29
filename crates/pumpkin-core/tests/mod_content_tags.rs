//! Data pack tags with blocks and tags of mods, and what each client kind gets of them.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

use std::{fs, path::Path};

use pumpkin_core::data::datapack::DatapackManager;
use pumpkin_core::server::recipe::RecipeManager;
use pumpkin_data::Block;
use pumpkin_data::dynamic::{self, BlockDefinition, ContentIds, ContentKind, TagDefinition};
use pumpkin_data::loaded_tags;
use pumpkin_data::tag::{self, RegistryKey, Taggable};

fn register(name: &str, tag: &str) -> u16 {
    let definition = BlockDefinition {
        name: name.to_owned(),
        display: Block::STONE.default_state.id,
        properties: Vec::new(),
        tags: vec![tag.to_owned()],
    };
    dynamic::register_block(definition).unwrap();
    dynamic::register_tag(TagDefinition {
        kind: ContentKind::Block,
        name: tag.to_owned(),
        values: vec!["minecraft:redstone_lamp".to_owned()],
    })
    .unwrap();
    dynamic::freeze().unwrap();
    Block::from_name(name).unwrap().id.as_u16()
}

fn tag_file(world: &Path, tag: &str, json: &str) {
    let (namespace, path) = tag.split_once(':').unwrap();
    let file = world.join(format!(
        "datapacks/tags/data/{namespace}/tags/block/{path}.json"
    ));
    fs::create_dir_all(file.parent().unwrap()).unwrap();
    fs::write(file, json).unwrap();
}

fn load(world: &Path, packs: &[&str]) {
    let packs: Vec<String> = packs.iter().map(ToString::to_string).collect();
    DatapackManager::new().load_all(world, &packs, &RecipeManager::default());
}

fn ids(tag: &str) -> Vec<u16> {
    loaded_tags::ids(RegistryKey::Block, tag).unwrap().to_vec()
}

fn sent(ids: ContentIds, tag: &str) -> Option<Vec<u16>> {
    loaded_tags::snapshot()
        .network(RegistryKey::Block, ids)
        .into_iter()
        .find(|(name, _)| *name == tag)
        .map(|(_, members)| members.into_owned())
}

#[test]
fn a_data_pack_changes_the_tags_of_mod_content() {
    let ruby = register("mymod:ruby_block", "mymod:gem_blocks");
    let [stone, dirt, lamp] =
        [&Block::STONE, &Block::DIRT, &Block::REDSTONE_LAMP].map(|block| block.id.as_u16());
    let world = tempfile::tempdir().unwrap();
    let world = world.path();
    let root = world.join("datapacks/tags");
    fs::create_dir_all(&root).unwrap();
    fs::write(root.join("pack.mcmeta"), r#"{"pack":{"description":""}}"#).unwrap();
    tag_file(
        world,
        "minecraft:dirt",
        r#"{"values":["mymod:ruby_block"]}"#,
    );
    tag_file(
        world,
        "mymod:gem_blocks",
        r#"{"values":["minecraft:dirt"]}"#,
    );
    tag_file(
        world,
        "pack:all",
        r##"{"values":["minecraft:stone","#mymod:gem_blocks",{"id":"gone:block","required":false}]}"##,
    );
    tag_file(
        world,
        "minecraft:base_stone_overworld",
        r#"{"values":[],"remove":["mymod:ruby_block"]}"#,
    );
    let base_stone = &tag::Block::MINECRAFT_BASE_STONE_OVERWORLD;
    let block = Block::from_name("mymod:ruby_block").unwrap();

    load(world, &[]);
    assert_eq!(ids("mymod:gem_blocks"), [lamp, ruby]);
    assert!(!block.has_tag(&tag::Block::MINECRAFT_DIRT));
    // Through its display block.
    assert!(block.has_tag(base_stone));

    load(world, &["file/tags"]);
    assert_eq!(ids("mymod:gem_blocks"), [lamp, ruby, dirt]);
    assert_eq!(ids("pack:all"), [stone, lamp, ruby, dirt]);
    assert!(block.has_tag(&tag::Block::MINECRAFT_DIRT));
    assert!(!block.has_tag(base_stone));
    assert!(Block::STONE.has_tag(base_stone));

    // A vanilla client knows the pack tag without the mod block, and no tag that a mod registers.
    assert_eq!(
        sent(ContentIds::Display, "pack:all"),
        Some(vec![stone, lamp, dirt])
    );
    assert_eq!(sent(ContentIds::Display, "mymod:gem_blocks"), None);
    assert!(
        !sent(ContentIds::Display, "minecraft:dirt")
            .unwrap()
            .contains(&ruby)
    );
    assert_eq!(
        sent(ContentIds::Real, "pack:all"),
        Some(vec![stone, lamp, ruby, dirt])
    );
    assert_eq!(
        sent(ContentIds::Real, "mymod:gem_blocks"),
        Some(vec![lamp, ruby, dirt])
    );
    assert!(
        sent(ContentIds::Real, "minecraft:dirt")
            .unwrap()
            .contains(&ruby)
    );

    load(world, &[]);
    assert_eq!(ids("mymod:gem_blocks"), [lamp, ruby]);
    assert!(!loaded_tags::exists(RegistryKey::Block, "pack:all"));
    assert!(!block.has_tag(&tag::Block::MINECRAFT_DIRT));
}
