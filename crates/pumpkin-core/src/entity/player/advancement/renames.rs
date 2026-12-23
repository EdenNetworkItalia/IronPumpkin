//! The renames that vanilla `DataFixers` applies to the advancements file of a player
//! (`DataFixTypes.ADVANCEMENTS`), each with the data version of its fix.

use super::disk::{Date, Progress};
use pumpkin_util::identifier::Identifier;
use std::{
    collections::{BTreeMap, btree_map::Entry},
    sync::Arc,
};

type Renames = &'static [(i32, &'static str, &'static str)];

/// The advancement ids (`AdvancementsFix`, `AdvancementsRenameFix`).
const IDS: Renames = &[
    (
        1501,
        "recipes/brewing/speckled_melon",
        "recipes/brewing/glistering_melon_slice",
    ),
    (
        1501,
        "recipes/building_blocks/black_stained_hardened_clay",
        "recipes/building_blocks/black_terracotta",
    ),
    (
        1501,
        "recipes/building_blocks/blue_stained_hardened_clay",
        "recipes/building_blocks/blue_terracotta",
    ),
    (
        1501,
        "recipes/building_blocks/brown_stained_hardened_clay",
        "recipes/building_blocks/brown_terracotta",
    ),
    (
        1501,
        "recipes/building_blocks/cyan_stained_hardened_clay",
        "recipes/building_blocks/cyan_terracotta",
    ),
    (
        1501,
        "recipes/building_blocks/gray_stained_hardened_clay",
        "recipes/building_blocks/gray_terracotta",
    ),
    (
        1501,
        "recipes/building_blocks/green_stained_hardened_clay",
        "recipes/building_blocks/green_terracotta",
    ),
    (
        1501,
        "recipes/building_blocks/light_blue_stained_hardened_clay",
        "recipes/building_blocks/light_blue_terracotta",
    ),
    (
        1501,
        "recipes/building_blocks/light_gray_stained_hardened_clay",
        "recipes/building_blocks/light_gray_terracotta",
    ),
    (
        1501,
        "recipes/building_blocks/lime_stained_hardened_clay",
        "recipes/building_blocks/lime_terracotta",
    ),
    (
        1501,
        "recipes/building_blocks/magenta_stained_hardened_clay",
        "recipes/building_blocks/magenta_terracotta",
    ),
    (
        1501,
        "recipes/building_blocks/orange_stained_hardened_clay",
        "recipes/building_blocks/orange_terracotta",
    ),
    (
        1501,
        "recipes/building_blocks/pink_stained_hardened_clay",
        "recipes/building_blocks/pink_terracotta",
    ),
    (
        1501,
        "recipes/building_blocks/purple_stained_hardened_clay",
        "recipes/building_blocks/purple_terracotta",
    ),
    (
        1501,
        "recipes/building_blocks/red_stained_hardened_clay",
        "recipes/building_blocks/red_terracotta",
    ),
    (
        1501,
        "recipes/building_blocks/white_stained_hardened_clay",
        "recipes/building_blocks/white_terracotta",
    ),
    (
        1501,
        "recipes/building_blocks/yellow_stained_hardened_clay",
        "recipes/building_blocks/yellow_terracotta",
    ),
    (
        1501,
        "recipes/building_blocks/acacia_wooden_slab",
        "recipes/building_blocks/acacia_slab",
    ),
    (
        1501,
        "recipes/building_blocks/birch_wooden_slab",
        "recipes/building_blocks/birch_slab",
    ),
    (
        1501,
        "recipes/building_blocks/dark_oak_wooden_slab",
        "recipes/building_blocks/dark_oak_slab",
    ),
    (
        1501,
        "recipes/building_blocks/jungle_wooden_slab",
        "recipes/building_blocks/jungle_slab",
    ),
    (
        1501,
        "recipes/building_blocks/oak_wooden_slab",
        "recipes/building_blocks/oak_slab",
    ),
    (
        1501,
        "recipes/building_blocks/spruce_wooden_slab",
        "recipes/building_blocks/spruce_slab",
    ),
    (
        1501,
        "recipes/building_blocks/brick_block",
        "recipes/building_blocks/bricks",
    ),
    (
        1501,
        "recipes/building_blocks/chiseled_stonebrick",
        "recipes/building_blocks/chiseled_stone_bricks",
    ),
    (
        1501,
        "recipes/building_blocks/end_bricks",
        "recipes/building_blocks/end_stone_bricks",
    ),
    (
        1501,
        "recipes/building_blocks/lit_pumpkin",
        "recipes/building_blocks/jack_o_lantern",
    ),
    (
        1501,
        "recipes/building_blocks/magma",
        "recipes/building_blocks/magma_block",
    ),
    (
        1501,
        "recipes/building_blocks/melon_block",
        "recipes/building_blocks/melon",
    ),
    (
        1501,
        "recipes/building_blocks/mossy_stonebrick",
        "recipes/building_blocks/mossy_stone_bricks",
    ),
    (
        1501,
        "recipes/building_blocks/nether_brick",
        "recipes/building_blocks/nether_bricks",
    ),
    (
        1501,
        "recipes/building_blocks/pillar_quartz_block",
        "recipes/building_blocks/quartz_pillar",
    ),
    (
        1501,
        "recipes/building_blocks/red_nether_brick",
        "recipes/building_blocks/red_nether_bricks",
    ),
    (
        1501,
        "recipes/building_blocks/snow",
        "recipes/building_blocks/snow_block",
    ),
    (
        1501,
        "recipes/building_blocks/smooth_red_sandstone",
        "recipes/building_blocks/cut_red_sandstone",
    ),
    (
        1501,
        "recipes/building_blocks/smooth_sandstone",
        "recipes/building_blocks/cut_sandstone",
    ),
    (
        1501,
        "recipes/building_blocks/stonebrick",
        "recipes/building_blocks/stone_bricks",
    ),
    (
        1501,
        "recipes/building_blocks/stone_stairs",
        "recipes/building_blocks/cobblestone_stairs",
    ),
    (
        1501,
        "recipes/building_blocks/string_to_wool",
        "recipes/building_blocks/white_wool_from_string",
    ),
    (
        1501,
        "recipes/decorations/fence",
        "recipes/decorations/oak_fence",
    ),
    (
        1501,
        "recipes/decorations/purple_shulker_box",
        "recipes/decorations/shulker_box",
    ),
    (
        1501,
        "recipes/decorations/slime",
        "recipes/decorations/slime_block",
    ),
    (
        1501,
        "recipes/decorations/snow_layer",
        "recipes/decorations/snow",
    ),
    (
        1501,
        "recipes/misc/bone_meal_from_block",
        "recipes/misc/bone_meal_from_bone_block",
    ),
    (
        1501,
        "recipes/misc/bone_meal_from_bone",
        "recipes/misc/bone_meal",
    ),
    (
        1501,
        "recipes/misc/gold_ingot_from_block",
        "recipes/misc/gold_ingot_from_gold_block",
    ),
    (
        1501,
        "recipes/misc/iron_ingot_from_block",
        "recipes/misc/iron_ingot_from_iron_block",
    ),
    (
        1501,
        "recipes/redstone/fence_gate",
        "recipes/redstone/oak_fence_gate",
    ),
    (
        1501,
        "recipes/redstone/noteblock",
        "recipes/redstone/note_block",
    ),
    (
        1501,
        "recipes/redstone/trapdoor",
        "recipes/redstone/oak_trapdoor",
    ),
    (
        1501,
        "recipes/redstone/wooden_button",
        "recipes/redstone/oak_button",
    ),
    (
        1501,
        "recipes/redstone/wooden_door",
        "recipes/redstone/oak_door",
    ),
    (
        1501,
        "recipes/redstone/wooden_pressure_plate",
        "recipes/redstone/oak_pressure_plate",
    ),
    (
        1501,
        "recipes/transportation/boat",
        "recipes/transportation/oak_boat",
    ),
    (
        1501,
        "recipes/transportation/golden_rail",
        "recipes/transportation/powered_rail",
    ),
    (
        2100,
        "recipes/misc/sugar",
        "recipes/misc/sugar_from_sugar_cane",
    ),
    (
        2503,
        "recipes/misc/composter",
        "recipes/decorations/composter",
    ),
    (
        2846,
        "husbandry/play_jukebox_in_meadows",
        "adventure/play_jukebox_in_meadows",
    ),
    (
        2846,
        "adventure/caves_and_cliff",
        "adventure/fall_from_world_height",
    ),
    (
        2846,
        "adventure/ride_strider_in_overworld_lava",
        "nether/ride_strider_in_overworld_lava",
    ),
    (4311, "nether/use_lodestone", "adventure/use_lodestone"),
    (
        4769,
        "recipes/building_blocks/chiseled_stone_bricks_stone_from_stonecutting",
        "recipes/building_blocks/chiseled_stone_bricks_from_stone_stonecutting",
    ),
    (
        4769,
        "recipes/building_blocks/end_stone_brick_slab_from_end_stone_brick_stonecutting",
        "recipes/building_blocks/end_stone_brick_slab_from_end_stone_bricks_stonecutting",
    ),
    (
        4769,
        "recipes/building_blocks/end_stone_brick_stairs_from_end_stone_brick_stonecutting",
        "recipes/building_blocks/end_stone_brick_stairs_from_end_stone_bricks_stonecutting",
    ),
    (
        4769,
        "recipes/decorations/end_stone_brick_wall_from_end_stone_brick_stonecutting",
        "recipes/decorations/end_stone_brick_wall_from_end_stone_bricks_stonecutting",
    ),
    (
        4769,
        "recipes/building_blocks/mossy_stone_brick_slab_from_mossy_stone_brick_stonecutting",
        "recipes/building_blocks/mossy_stone_brick_slab_from_mossy_stone_bricks_stonecutting",
    ),
    (
        4769,
        "recipes/building_blocks/mossy_stone_brick_stairs_from_mossy_stone_brick_stonecutting",
        "recipes/building_blocks/mossy_stone_brick_stairs_from_mossy_stone_bricks_stonecutting",
    ),
    (
        4769,
        "recipes/building_blocks/mossy_stone_brick_wall_from_mossy_stone_brick_stonecutting",
        "recipes/decorations/mossy_stone_brick_wall_from_mossy_stone_bricks_stonecutting",
    ),
    (
        4769,
        "recipes/building_blocks/prismarine_brick_slab_from_prismarine_stonecutting",
        "recipes/building_blocks/prismarine_brick_slab_from_prismarine_bricks_stonecutting",
    ),
    (
        4769,
        "recipes/building_blocks/prismarine_brick_stairs_from_prismarine_stonecutting",
        "recipes/building_blocks/prismarine_brick_stairs_from_prismarine_bricks_stonecutting",
    ),
    (
        4769,
        "recipes/building_blocks/quartz_slab_from_stonecutting",
        "recipes/building_blocks/quartz_slab_from_quartz_block_stonecutting",
    ),
    (
        4769,
        "recipes/decorations/stone_brick_walls_from_stone_stonecutting",
        "recipes/decorations/stone_brick_wall_from_stone_stonecutting",
    ),
];

/// The advancements whose criteria are entity names (`V1460.registerTypes`).
const ENTITY_ADVANCEMENTS: [&str; 3] = [
    "adventure/kill_a_mob",
    "adventure/kill_all_mobs",
    "husbandry/bred_all_animals",
];

/// The entity names (`SimplestEntityRenameFix`).
const ENTITIES: Renames = &[
    (1483, "minecraft:puffer_fish", "minecraft:pufferfish"),
    (1486, "minecraft:salmon_mob", "minecraft:salmon"),
    (1486, "minecraft:cod_mob", "minecraft:cod"),
    (
        1510,
        "minecraft:commandblock_minecart",
        "minecraft:command_block_minecart",
    ),
    (1510, "minecraft:ender_crystal", "minecraft:end_crystal"),
    (1510, "minecraft:snowman", "minecraft:snow_golem"),
    (1510, "minecraft:evocation_illager", "minecraft:evoker"),
    (1510, "minecraft:evocation_fangs", "minecraft:evoker_fangs"),
    (1510, "minecraft:illusion_illager", "minecraft:illusioner"),
    (
        1510,
        "minecraft:vindication_illager",
        "minecraft:vindicator",
    ),
    (1510, "minecraft:villager_golem", "minecraft:iron_golem"),
    (1510, "minecraft:xp_orb", "minecraft:experience_orb"),
    (1510, "minecraft:xp_bottle", "minecraft:experience_bottle"),
    (
        1510,
        "minecraft:eye_of_ender_signal",
        "minecraft:eye_of_ender",
    ),
    (
        1510,
        "minecraft:fireworks_rocket",
        "minecraft:firework_rocket",
    ),
    (1928, "minecraft:illager_beast", "minecraft:ravager"),
    (
        2509,
        "minecraft:zombie_pigman",
        "minecraft:zombified_piglin",
    ),
];

/// The prefix of a criterion that `EntityTheRenameningFix` removes.
const BRED_PREFIX: &str = "minecraft:bred_";
const BRED_PREFIX_VERSION: i32 = 1510;

/// The advancement whose criteria are biomes (`V1460.registerTypes`).
const BIOME_ADVANCEMENT: &str = "adventure/adventuring_time";

/// The biomes (`NamespacedTypeRenameFix` with `References.BIOME`).
const BIOMES: Renames = &[
    (2552, "minecraft:nether", "minecraft:nether_wastes"),
    (2553, "minecraft:extreme_hills", "minecraft:mountains"),
    (2553, "minecraft:swampland", "minecraft:swamp"),
    (2553, "minecraft:hell", "minecraft:nether_wastes"),
    (2553, "minecraft:sky", "minecraft:the_end"),
    (2553, "minecraft:ice_flats", "minecraft:snowy_tundra"),
    (2553, "minecraft:ice_mountains", "minecraft:snowy_mountains"),
    (
        2553,
        "minecraft:mushroom_island",
        "minecraft:mushroom_fields",
    ),
    (
        2553,
        "minecraft:mushroom_island_shore",
        "minecraft:mushroom_field_shore",
    ),
    (2553, "minecraft:beaches", "minecraft:beach"),
    (2553, "minecraft:forest_hills", "minecraft:wooded_hills"),
    (
        2553,
        "minecraft:smaller_extreme_hills",
        "minecraft:mountain_edge",
    ),
    (2553, "minecraft:stone_beach", "minecraft:stone_shore"),
    (2553, "minecraft:cold_beach", "minecraft:snowy_beach"),
    (2553, "minecraft:roofed_forest", "minecraft:dark_forest"),
    (2553, "minecraft:taiga_cold", "minecraft:snowy_taiga"),
    (
        2553,
        "minecraft:taiga_cold_hills",
        "minecraft:snowy_taiga_hills",
    ),
    (
        2553,
        "minecraft:redwood_taiga",
        "minecraft:giant_tree_taiga",
    ),
    (
        2553,
        "minecraft:redwood_taiga_hills",
        "minecraft:giant_tree_taiga_hills",
    ),
    (
        2553,
        "minecraft:extreme_hills_with_trees",
        "minecraft:wooded_mountains",
    ),
    (2553, "minecraft:savanna_rock", "minecraft:savanna_plateau"),
    (2553, "minecraft:mesa", "minecraft:badlands"),
    (
        2553,
        "minecraft:mesa_rock",
        "minecraft:wooded_badlands_plateau",
    ),
    (
        2553,
        "minecraft:mesa_clear_rock",
        "minecraft:badlands_plateau",
    ),
    (
        2553,
        "minecraft:sky_island_low",
        "minecraft:small_end_islands",
    ),
    (
        2553,
        "minecraft:sky_island_medium",
        "minecraft:end_midlands",
    ),
    (2553, "minecraft:sky_island_high", "minecraft:end_highlands"),
    (2553, "minecraft:sky_island_barren", "minecraft:end_barrens"),
    (2553, "minecraft:void", "minecraft:the_void"),
    (
        2553,
        "minecraft:mutated_plains",
        "minecraft:sunflower_plains",
    ),
    (2553, "minecraft:mutated_desert", "minecraft:desert_lakes"),
    (
        2553,
        "minecraft:mutated_extreme_hills",
        "minecraft:gravelly_mountains",
    ),
    (2553, "minecraft:mutated_forest", "minecraft:flower_forest"),
    (2553, "minecraft:mutated_taiga", "minecraft:taiga_mountains"),
    (2553, "minecraft:mutated_swampland", "minecraft:swamp_hills"),
    (2553, "minecraft:mutated_ice_flats", "minecraft:ice_spikes"),
    (
        2553,
        "minecraft:mutated_jungle",
        "minecraft:modified_jungle",
    ),
    (
        2553,
        "minecraft:mutated_jungle_edge",
        "minecraft:modified_jungle_edge",
    ),
    (
        2553,
        "minecraft:mutated_birch_forest",
        "minecraft:tall_birch_forest",
    ),
    (
        2553,
        "minecraft:mutated_birch_forest_hills",
        "minecraft:tall_birch_hills",
    ),
    (
        2553,
        "minecraft:mutated_roofed_forest",
        "minecraft:dark_forest_hills",
    ),
    (
        2553,
        "minecraft:mutated_taiga_cold",
        "minecraft:snowy_taiga_mountains",
    ),
    (
        2553,
        "minecraft:mutated_redwood_taiga",
        "minecraft:giant_spruce_taiga",
    ),
    (
        2553,
        "minecraft:mutated_redwood_taiga_hills",
        "minecraft:giant_spruce_taiga_hills",
    ),
    (
        2553,
        "minecraft:mutated_extreme_hills_with_trees",
        "minecraft:modified_gravelly_mountains",
    ),
    (
        2553,
        "minecraft:mutated_savanna",
        "minecraft:shattered_savanna",
    ),
    (
        2553,
        "minecraft:mutated_savanna_rock",
        "minecraft:shattered_savanna_plateau",
    ),
    (2553, "minecraft:mutated_mesa", "minecraft:eroded_badlands"),
    (
        2553,
        "minecraft:mutated_mesa_rock",
        "minecraft:modified_wooded_badlands_plateau",
    ),
    (
        2553,
        "minecraft:mutated_mesa_clear_rock",
        "minecraft:modified_badlands_plateau",
    ),
    (
        2553,
        "minecraft:warm_deep_ocean",
        "minecraft:deep_warm_ocean",
    ),
    (
        2553,
        "minecraft:lukewarm_deep_ocean",
        "minecraft:deep_lukewarm_ocean",
    ),
    (
        2553,
        "minecraft:cold_deep_ocean",
        "minecraft:deep_cold_ocean",
    ),
    (
        2553,
        "minecraft:frozen_deep_ocean",
        "minecraft:deep_frozen_ocean",
    ),
    (2838, "minecraft:badlands_plateau", "minecraft:badlands"),
    (
        2838,
        "minecraft:bamboo_jungle_hills",
        "minecraft:bamboo_jungle",
    ),
    (
        2838,
        "minecraft:birch_forest_hills",
        "minecraft:birch_forest",
    ),
    (2838, "minecraft:dark_forest_hills", "minecraft:dark_forest"),
    (2838, "minecraft:desert_hills", "minecraft:desert"),
    (2838, "minecraft:desert_lakes", "minecraft:desert"),
    (
        2838,
        "minecraft:giant_spruce_taiga_hills",
        "minecraft:old_growth_spruce_taiga",
    ),
    (
        2838,
        "minecraft:giant_spruce_taiga",
        "minecraft:old_growth_spruce_taiga",
    ),
    (
        2838,
        "minecraft:giant_tree_taiga_hills",
        "minecraft:old_growth_pine_taiga",
    ),
    (
        2838,
        "minecraft:giant_tree_taiga",
        "minecraft:old_growth_pine_taiga",
    ),
    (
        2838,
        "minecraft:gravelly_mountains",
        "minecraft:windswept_gravelly_hills",
    ),
    (2838, "minecraft:jungle_edge", "minecraft:sparse_jungle"),
    (2838, "minecraft:jungle_hills", "minecraft:jungle"),
    (
        2838,
        "minecraft:modified_badlands_plateau",
        "minecraft:badlands",
    ),
    (
        2838,
        "minecraft:modified_gravelly_mountains",
        "minecraft:windswept_gravelly_hills",
    ),
    (
        2838,
        "minecraft:modified_jungle_edge",
        "minecraft:sparse_jungle",
    ),
    (2838, "minecraft:modified_jungle", "minecraft:jungle"),
    (
        2838,
        "minecraft:modified_wooded_badlands_plateau",
        "minecraft:wooded_badlands",
    ),
    (2838, "minecraft:mountain_edge", "minecraft:windswept_hills"),
    (2838, "minecraft:mountains", "minecraft:windswept_hills"),
    (
        2838,
        "minecraft:mushroom_field_shore",
        "minecraft:mushroom_fields",
    ),
    (
        2838,
        "minecraft:shattered_savanna",
        "minecraft:windswept_savanna",
    ),
    (
        2838,
        "minecraft:shattered_savanna_plateau",
        "minecraft:windswept_savanna",
    ),
    (2838, "minecraft:snowy_mountains", "minecraft:snowy_plains"),
    (2838, "minecraft:snowy_taiga_hills", "minecraft:snowy_taiga"),
    (
        2838,
        "minecraft:snowy_taiga_mountains",
        "minecraft:snowy_taiga",
    ),
    (2838, "minecraft:snowy_tundra", "minecraft:snowy_plains"),
    (2838, "minecraft:stone_shore", "minecraft:stony_shore"),
    (2838, "minecraft:swamp_hills", "minecraft:swamp"),
    (2838, "minecraft:taiga_hills", "minecraft:taiga"),
    (2838, "minecraft:taiga_mountains", "minecraft:taiga"),
    (
        2838,
        "minecraft:tall_birch_forest",
        "minecraft:old_growth_birch_forest",
    ),
    (
        2838,
        "minecraft:tall_birch_hills",
        "minecraft:old_growth_birch_forest",
    ),
    (
        2838,
        "minecraft:wooded_badlands_plateau",
        "minecraft:wooded_badlands",
    ),
    (2838, "minecraft:wooded_hills", "minecraft:forest"),
    (
        2838,
        "minecraft:wooded_mountains",
        "minecraft:windswept_forest",
    ),
    (2838, "minecraft:lofty_peaks", "minecraft:jagged_peaks"),
    (2838, "minecraft:snowcapped_peaks", "minecraft:frozen_peaks"),
    (2843, "minecraft:deep_warm_ocean", "minecraft:warm_ocean"),
];

/// The advancement of the two `CriteriaRenameFix`.
const CAT_ADVANCEMENT: &str = "husbandry/complete_catalogue";

const CATS: Renames = &[
    (3086, "textures/entity/cat/tabby.png", "minecraft:tabby"),
    (3086, "textures/entity/cat/black.png", "minecraft:black"),
    (3086, "textures/entity/cat/red.png", "minecraft:red"),
    (3086, "textures/entity/cat/siamese.png", "minecraft:siamese"),
    (
        3086,
        "textures/entity/cat/british_shorthair.png",
        "minecraft:british",
    ),
    (3086, "textures/entity/cat/calico.png", "minecraft:calico"),
    (3086, "textures/entity/cat/persian.png", "minecraft:persian"),
    (3086, "textures/entity/cat/ragdoll.png", "minecraft:ragdoll"),
    (3086, "textures/entity/cat/white.png", "minecraft:white"),
    (3086, "textures/entity/cat/jellie.png", "minecraft:jellie"),
    (
        3086,
        "textures/entity/cat/all_black.png",
        "minecraft:all_black",
    ),
    (3097, "minecraft:british", "minecraft:british_shorthair"),
];

type Criteria = BTreeMap<Arc<str>, Date>;

/// Upgrades the records of an older file.
pub(super) fn upgrade(records: &mut BTreeMap<Identifier, Progress>, from_version: i32) {
    for &(version, from, to) in IDS {
        if version > from_version
            && let Some(renamed) = records.remove(&Identifier::vanilla_static(from))
        {
            match records.entry(Identifier::vanilla_static(to)) {
                Entry::Vacant(entry) => {
                    entry.insert(renamed);
                }
                Entry::Occupied(mut entry) => {
                    for (name, date) in renamed.criteria {
                        insert_earliest(&mut entry.get_mut().criteria, name, date);
                    }
                }
            }
        }
    }

    let mut rename = |advancement: &'static str, renames: Renames, are_ids: bool| {
        let Some(record) = records.get_mut(&Identifier::vanilla_static(advancement)) else {
            return;
        };
        if are_ids {
            normalize_ids(&mut record.criteria, from_version);
        }
        for &(version, from, to) in renames {
            if version > from_version
                && let Some(date) = record.criteria.remove(from)
            {
                insert_earliest(&mut record.criteria, Arc::from(to), date);
            }
        }
    };
    for advancement in ENTITY_ADVANCEMENTS {
        rename(advancement, ENTITIES, true);
    }
    rename(BIOME_ADVANCEMENT, BIOMES, true);
    rename(CAT_ADVANCEMENT, CATS, false);
}

/// Adds the namespace that 1.12 leaves out (`NamespacedSchema.ensureNamespaced`) and removes the
/// prefix of bred animals.
fn normalize_ids(criteria: &mut Criteria, from_version: i32) {
    for (name, date) in std::mem::take(criteria) {
        let mut id = if name.contains(':') {
            name
        } else {
            Arc::from(format!("minecraft:{name}"))
        };
        if from_version < BRED_PREFIX_VERSION
            && let Some(animal) = id.strip_prefix(BRED_PREFIX)
        {
            id = Arc::from(format!("minecraft:{animal}"));
        }
        insert_earliest(criteria, id, date);
    }
}

/// Several old names can become one new name: the first date that the player reached stays.
fn insert_earliest(criteria: &mut Criteria, name: Arc<str>, date: Date) {
    criteria
        .entry(name)
        .and_modify(|kept| kept.0 = kept.0.min(date.0))
        .or_insert(date);
}
