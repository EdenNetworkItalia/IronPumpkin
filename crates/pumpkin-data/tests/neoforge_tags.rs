//! The `NeoForge` tag ids that the `Tags` classes name exist in the generated tag maps, one test
//! row per registry.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

use pumpkin_data::Block;
use pumpkin_data::fluid::Fluid;
use pumpkin_data::item::Item;
use pumpkin_data::tag::{RegistryKey, get_latest_map, get_tag_ids, get_tag_values};

#[test]
fn block_tags_exist() {
    let farmlands = get_tag_ids(RegistryKey::Block, "neoforge:villager_farmlands").unwrap();
    assert_eq!(*farmlands, [u16::from(Block::FARMLAND.id)]);
    for tag in [
        "neoforge:enderman_place_on_blacklist",
        "neoforge:needs_wood_tool",
        "neoforge:needs_gold_tool",
        "neoforge:needs_netherite_tool",
    ] {
        assert!(get_tag_ids(RegistryKey::Block, tag).is_some(), "{tag}");
    }
}

#[test]
fn item_tags_follow_the_conventional_tags() {
    let bows = get_tag_ids(RegistryKey::Item, "neoforge:skeleton_usable_bows").unwrap();
    assert_eq!(*bows, [Item::BOW.id]);
    let fuels = get_tag_ids(RegistryKey::Item, "neoforge:enchanting_fuels").unwrap();
    assert_eq!(*fuels, [Item::LAPIS_LAZULI.id]);
    for tag in [
        "neoforge:piglin_usable_crossbows",
        "neoforge:pillager_usable_crossbows",
    ] {
        assert_eq!(
            *get_tag_ids(RegistryKey::Item, tag).unwrap(),
            [Item::CROSSBOW.id],
            "{tag}"
        );
    }
}

#[test]
fn damage_type_tags_resolve_nested_tags() {
    let magic = get_tag_values(RegistryKey::DamageType, "neoforge:is_magic").unwrap();
    assert!(magic.contains("magic"));
    assert!(magic.contains("wither"));
    for tag in [
        "neoforge:is_poison",
        "neoforge:is_wither",
        "neoforge:is_environment",
        "neoforge:is_physical",
        "neoforge:is_technical",
        "neoforge:no_flinch",
    ] {
        assert!(
            get_tag_values(RegistryKey::DamageType, tag).is_some(),
            "{tag}"
        );
    }
}

#[test]
fn world_clock_tags_exist() {
    for tag in [
        "neoforge:ignores/pause_command",
        "neoforge:ignores/advance_time_rule",
    ] {
        assert!(get_tag_ids(RegistryKey::WorldClock, tag).is_some(), "{tag}");
    }
}

#[test]
fn biome_tag_poplar_exists() {
    let values = get_tag_values(RegistryKey::WorldgenBiome, "c:primary_wood_type/poplar").unwrap();
    assert_eq!(values.iter().collect::<Vec<_>>(), ["dappled_forest"]);
}

/// Members that `NeoForge` 26.4.1 generates and 26.3 did not.
#[test]
fn members_follow_neoforge_26_4_1() {
    let contains = |key, tag: &str, id: u16| get_tag_ids(key, tag).unwrap().contains(&id);
    for block in [Block::BRITTLE_ICE, Block::CHISELED_PACKED_ICE] {
        assert!(contains(RegistryKey::Block, "c:ice", block.id.into()));
    }
    for item in [Item::BRITTLE_ICE, Item::CHISELED_PACKED_ICE] {
        assert!(contains(RegistryKey::Item, "c:ice", item.id));
    }
    let poplar = u16::from(Block::POPLAR_FENCE.id);
    assert!(contains(RegistryKey::Block, "c:fences/wooden", poplar));
    for (tag, item) in [
        ("c:music_discs", Item::MUSIC_DISC_FLURRY),
        ("c:dyed/black", Item::BLACK_CONCRETE_SLAB),
    ] {
        assert!(contains(RegistryKey::Item, tag, item.id), "{tag}");
    }
    for tag in ["c:is_icy", "c:is_cold/overworld", "c:is_underground"] {
        let biomes = get_tag_values(RegistryKey::WorldgenBiome, tag).unwrap();
        assert!(biomes.contains("ice_caves"), "{tag}");
    }
}

#[test]
fn fluid_tags_exist() {
    for tag in [
        "neoforge:converts_zombies_to_drowned",
        "neoforge:dismounts_entities",
    ] {
        let fluids = get_tag_ids(RegistryKey::Fluid, tag);
        assert_eq!(fluids.as_deref(), Some(&[Fluid::WATER.id][..]), "{tag}");
    }
    let lighter = get_tag_ids(RegistryKey::Fluid, "c:lighter_than_air");
    assert_eq!(lighter.as_deref(), Some(&[][..]));
}

/// `NeoForge` appends its usable weapon tags to the vanilla preferred weapon tags, so a data pack
/// that fills one of them reaches the mobs.
#[test]
fn preferred_weapon_tags_reference_the_usable_tags() {
    for (tag, reference) in [
        ("piglin_preferred_weapons", "piglin_usable_crossbows"),
        ("pillager_preferred_weapons", "pillager_usable_crossbows"),
        ("skeleton_preferred_weapons", "skeleton_usable_bows"),
        ("wither_skeleton_disliked_weapons", "skeleton_usable_bows"),
    ] {
        let built_in = get_latest_map(RegistryKey::Item)
            .get(&format!("minecraft:{tag}"))
            .unwrap();
        let reference = format!("#neoforge:{reference}");
        assert!(
            built_in
                .built_in_entries()
                .iter()
                .any(|entry| entry.trim_end_matches('?') == reference),
            "{tag}"
        );
    }
}
