//! The loot tables and loot seeds of whole structures, compared with vanilla.
//!
//! Each line of `testdata/loot_oracle/*.jsonl` is one start of the `structure-loot` mode of
//! `tools/vanilla-oracle`: vanilla `Structure.generate` in a flat world, then
//! `StructureStart.placeInChunk` for each chunk of the start (x, then z) with the random of
//! `ChunkGenerator.applyBiomeDecoration`. `loot` lists the block entities and the chest minecarts
//! with a loot table: position, table and seed. One missing or extra draw of a piece changes every
//! later seed of that chunk.

use std::collections::HashMap;

use pumpkin_data::{
    Block, BlockState, dimension::Dimension, structures::Structure, structures::StructureKeys,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::world_seed::Seed;

use super::{HeightSampler, StructureGeneratorContext, StructureInstance, create_chunk_random};
use crate::ProtoChunk;
use crate::generation::GlobalRandomConfig;
use crate::generation::feature::placed_features::tests::TestPortal;
use crate::generation::generator::{WorldGenerator, flat::FlatGenerator};
use crate::generation::proto_chunk_test::stage_parity::TestGridCache;
use crate::generation::structure::generate_structure_position_checked;

const MIN_Y: i32 = -64;

/// The flat worlds of the oracle that have structures.
#[derive(Clone, Copy)]
enum World {
    /// Sand up to y 50, water up to y 62, air above.
    Ocean,
    /// Stone up to y 60, sand up to y 63, air above.
    Beach,
}

impl World {
    const fn state(self, y: i32) -> &'static BlockState {
        match self {
            Self::Ocean if y <= 50 => Block::SAND.default_state,
            Self::Ocean if y <= 62 => Block::WATER.default_state,
            Self::Beach if y <= 60 => Block::STONE.default_state,
            Self::Beach if y <= 63 => Block::SAND.default_state,
            _ => Block::AIR.default_state,
        }
    }
}

impl HeightSampler for World {
    fn estimate_height(&mut self, _block_x: i32, _block_z: i32) -> i32 {
        match self {
            Self::Ocean => 63,
            Self::Beach => 64,
        }
    }

    fn estimate_ocean_floor_height(&mut self, _block_x: i32, _block_z: i32) -> i32 {
        match self {
            Self::Ocean => 50,
            Self::Beach => 63,
        }
    }

    fn sample_column_block(
        &mut self,
        _block_x: i32,
        _block_z: i32,
        y: i32,
    ) -> Option<&'static BlockState> {
        Some(self.state(y))
    }
}

/// `x, y, z, loot table, loot seed`.
type Loot = (i64, i64, i64, String, i64);

/// The loot of an oracle case and the loot that Pumpkin generates for it, both sorted.
fn run(case: &serde_json::Value) -> (Vec<Loot>, Vec<Loot>) {
    let mut world = match case["world"].as_str().unwrap() {
        "ocean" => World::Ocean,
        "beach" => World::Beach,
        other => panic!("{other}"),
    };
    let seed = case["seed"].as_i64().unwrap();
    let chunk_pos = |i: usize| case["chunk"][i].as_i64().unwrap() as i32;
    let (chunk_x, chunk_z) = (chunk_pos(0), chunk_pos(1));
    let key = StructureKeys::from_name(case["structure"].as_str().unwrap()).unwrap();

    let context = StructureGeneratorContext {
        seed,
        chunk_x,
        chunk_z,
        random: create_chunk_random(seed, chunk_x, chunk_z),
        sea_level: 63,
        min_y: MIN_Y,
        height: 384,
        height_sampler: Some(&mut world),
        structure_key: Some(key),
    };
    let start = generate_structure_position_checked(key, Structure::get(&key), context, |_| true)
        .expect("the structure starts");
    let bounds = start.get_bounding_box();

    let generator = WorldGenerator::Flat(Box::new(FlatGenerator::new(
        Seed(seed as u64),
        Dimension::OVERWORLD,
        Vec::new(),
        String::new(),
    )));
    let mut cache = TestGridCache {
        center_pos: (chunk_x, chunk_z),
        chunks: HashMap::new(),
    };
    let min = (bounds.min.x >> 4, bounds.min.z >> 4);
    let max = (bounds.max.x >> 4, bounds.max.z >> 4);
    for x in min.0.min(chunk_x) - 1..=max.0.max(chunk_x) + 1 {
        for z in min.1.min(chunk_z) - 1..=max.1.max(chunk_z) + 1 {
            let mut chunk = ProtoChunk::new(x, z, &generator);
            for y in MIN_Y..64 {
                let state = world.state(y);
                for block in 0..256 {
                    chunk.set_block_state(x * 16 + block % 16, y, z * 16 + block / 16, state);
                }
            }
            chunk.recompute_heightmaps_from_blocks();
            cache.chunks.insert((x, z), chunk);
        }
    }
    let start_chunk = cache.chunks.get_mut(&(chunk_x, chunk_z)).unwrap();
    start_chunk
        .structure_starts
        .insert(key, StructureInstance::Start(start));

    let random_config = GlobalRandomConfig::new(seed as u64, false);
    for x in min.0..=max.0 {
        for z in min.1..=max.1 {
            cache.center_pos = (x, z);
            ProtoChunk::generate_structures(&mut cache, &TestPortal, &random_config);
        }
    }

    // Pumpkin starts a mansion one block higher than vanilla `Structure.getLowestY`.
    let y_offset = i64::from(key == StructureKeys::Mansion);
    let mut loot = Vec::new();
    let mut add = |x: i64, y: i64, z: i64, nbt: &NbtCompound| {
        if let Some(table) = nbt.get_string("LootTable") {
            let seed = nbt.get_long("LootTableSeed").unwrap_or(0);
            loot.push((x, y - y_offset, z, table.to_string(), seed));
        }
    };
    for chunk in cache.chunks.values_mut() {
        // The last record of a position wins, as in the finished chunk.
        let block_entities: HashMap<_, _> = chunk
            .take_pending_block_entities()
            .into_iter()
            .map(|nbt| (["x", "y", "z"].map(|name| nbt.get_int(name).unwrap()), nbt))
            .collect();
        for ([x, y, z], nbt) in &block_entities {
            add(i64::from(*x), i64::from(*y), i64::from(*z), nbt);
        }
        for (nbt, _) in chunk.take_pending_structure_entities() {
            let pos = nbt.get_list("Pos").unwrap();
            let [x, y, z] =
                std::array::from_fn(|i| pos[i].extract_double().unwrap().floor() as i64);
            add(x, y, z, &nbt);
        }
    }
    // Vanilla `DesertPyramidStructure.afterPlace` picks other positions: not ported.
    loot.retain(|entry| entry.3 != "minecraft:archaeology/desert_pyramid");
    loot.sort_unstable();

    let mut expected: Vec<Loot> = case["loot"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            let number = |i: usize| entry[i].as_i64().unwrap();
            let table = entry[3].as_str().unwrap().to_string();
            (number(0), number(1), number(2), table, number(4))
        })
        .collect();
    expected.retain(|entry| entry.3 != "minecraft:archaeology/desert_pyramid");
    expected.sort_unstable();
    (loot, expected)
}

fn check(data: &str) {
    let mut failures = Vec::new();
    for line in data.lines() {
        let case: serde_json::Value = serde_json::from_str(line).unwrap();
        let (loot, expected) = run(&case);
        if loot != expected {
            let missing: Vec<_> = expected.iter().filter(|l| !loot.contains(l)).collect();
            let extra: Vec<_> = loot.iter().filter(|l| !expected.contains(l)).collect();
            failures.push(format!(
                "{} seed {} {} {}: {} of {} missing\n  vanilla {:?}\n  pumpkin {:?}",
                case["structure"],
                case["seed"],
                case["template"],
                case["rotation"],
                missing.len(),
                expected.len(),
                &missing[..missing.len().min(4)],
                &extra[..extra.len().min(4)],
            ));
        }
    }
    assert!(
        failures.is_empty(),
        "{} of {} starts differ\n{}",
        failures.len(),
        data.lines().count(),
        failures.join("\n")
    );
}

macro_rules! loot_tests {
    ($($name:ident: $file:literal;)+) => {$(
        #[test]
        fn $name() {
            check(include_str!(concat!("testdata/loot_oracle/", $file, ".jsonl")));
        }
    )+};
}

loot_tests! {
    ocean_ruin_loot_matches_vanilla: "ocean_ruin";
    shipwreck_loot_matches_vanilla: "shipwreck";
    igloo_loot_matches_vanilla: "igloo";
    ruined_portal_loot_matches_vanilla: "ruined_portal";
    buried_treasure_loot_matches_vanilla: "buried_treasure";
    desert_pyramid_loot_matches_vanilla: "desert_pyramid";
    jungle_pyramid_loot_matches_vanilla: "jungle_pyramid";
    mansion_loot_matches_vanilla: "mansion";
    end_city_loot_matches_vanilla: "end_city";
    mineshaft_loot_matches_vanilla: "mineshaft";
    stronghold_loot_matches_vanilla: "stronghold";
    fortress_loot_matches_vanilla: "fortress";
    bastion_loot_matches_vanilla: "bastion_remnant";
    village_loot_matches_vanilla: "village_plains";
    trial_chambers_loot_matches_vanilla: "trial_chambers";
}
