//! Whole structures compared with vanilla: the loot tables and loot seeds, and for some starts
//! every block.
//!
//! Each line of `testdata/loot_oracle/*.jsonl` is one start of the `structure-loot` or
//! `structure-blocks` mode of `tools/vanilla-oracle`: vanilla `Structure.generate` in a world without
//! noise, then `StructureStart.placeInChunk` for each chunk of the start (x, then z) with the random
//! of `ChunkGenerator.applyBiomeDecoration`. `loot` lists the block entities and the chest minecarts
//! with a loot table: position, table and seed. One missing or extra draw of a piece changes every
//! later seed of that chunk. `allays` has the number of allays of each marker of a mansion, and
//! `blocks` every block that differs from the start world.

use std::collections::{BTreeMap, HashMap, HashSet};

use pumpkin_data::{
    Block, BlockState, BlockStateId, dimension::Dimension, structures::Structure,
    structures::StructureKeys,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::{math::vector3::Vector3, world_seed::Seed};

use super::{
    HeightSampler, StructureGeneratorContext, StructureInstance, StructurePosition,
    create_chunk_random,
};
use crate::ProtoChunk;
use crate::generation::GlobalRandomConfig;
use crate::generation::feature::placed_features::tests::TestPortal;
use crate::generation::generator::{WorldGenerator, flat::FlatGenerator};
use crate::generation::proto_chunk_test::stage_parity::TestGridCache;
use crate::generation::structure::generate_structure_position_checked;

const MIN_Y: i32 = -64;
/// Above the highest ground of every start world.
const MAX_GROUND_Y: i32 = 74;

/// The worlds of the oracle that have structures.
#[derive(Clone, Copy)]
enum World {
    /// Sand up to y 50, water up to y 62, air above.
    Ocean,
    /// Stone up to y 60, sand up to y 63, air above.
    Beach,
    /// The ground of the beach with an uneven top, where every second chunk is higher.
    Hills,
}

impl World {
    /// The first free block above the ground.
    const fn top(self, x: i32, z: i32) -> i32 {
        match self {
            Self::Ocean => 51,
            Self::Beach => 64,
            Self::Hills => 65 + (x + 2 * z).rem_euclid(7) + 3 * (x >> 4).rem_euclid(2),
        }
    }

    const fn state(self, x: i32, y: i32, z: i32) -> &'static BlockState {
        let top = self.top(x, z);
        match self {
            Self::Beach | Self::Hills if y < top - 3 => Block::STONE.default_state,
            _ if y < top => Block::SAND.default_state,
            Self::Ocean if y <= 62 => Block::WATER.default_state,
            _ => Block::AIR.default_state,
        }
    }
}

impl HeightSampler for World {
    fn estimate_height(&mut self, block_x: i32, block_z: i32) -> i32 {
        match self {
            Self::Ocean => 63,
            Self::Beach | Self::Hills => self.top(block_x, block_z),
        }
    }

    fn estimate_ocean_floor_height(&mut self, block_x: i32, block_z: i32) -> i32 {
        self.top(block_x, block_z) - 1
    }

    fn sample_column_block(
        &mut self,
        block_x: i32,
        block_z: i32,
        y: i32,
    ) -> Option<&'static BlockState> {
        Some(self.state(block_x, y, block_z))
    }
}

/// `x, y, z, loot table, loot seed`.
type Loot = (i64, i64, i64, String, i64);

/// One start in one world.
#[derive(Clone, Copy)]
struct Start {
    key: StructureKeys,
    world: World,
    seed: i64,
    chunk: (i32, i32),
}

impl Start {
    fn parse(case: &serde_json::Value) -> Self {
        let chunk = |i: usize| case["chunk"][i].as_i64().unwrap() as i32;
        Self {
            key: StructureKeys::from_name(case["structure"].as_str().unwrap()).unwrap(),
            world: match case["world"].as_str().unwrap() {
                "ocean" => World::Ocean,
                "beach" => World::Beach,
                "hills" => World::Hills,
                other => panic!("{other}"),
            },
            seed: case["seed"].as_i64().unwrap(),
            chunk: (chunk(0), chunk(1)),
        }
    }

    fn position(mut self, saved_height: Option<i32>) -> StructurePosition {
        let (key, seed, (chunk_x, chunk_z)) = (self.key, self.seed, self.chunk);
        StructurePosition::compute_at_saved_height(
            saved_height,
            key,
            &mut self.world,
            |height_sampler| {
                let context = StructureGeneratorContext {
                    seed,
                    chunk_x,
                    chunk_z,
                    random: create_chunk_random(seed, chunk_x, chunk_z),
                    sea_level: 63,
                    min_y: MIN_Y,
                    height: 384,
                    height_sampler: Some(height_sampler),
                    structure_key: Some(key),
                };
                generate_structure_position_checked(key, Structure::get(&key), context, |_| true)
            },
        )
        .expect("the structure starts")
    }

    /// The chunks that `position` reaches, by x and then z.
    fn chunks(position: &StructurePosition) -> Vec<(i32, i32)> {
        let bounds = position.get_bounding_box();
        (bounds.min.x >> 4..=bounds.max.x >> 4)
            .flat_map(|x| (bounds.min.z >> 4..=bounds.max.z >> 4).map(move |z| (x, z)))
            .collect()
    }

    /// The start world around `chunks`.
    fn region(self, chunks: &[(i32, i32)]) -> TestGridCache {
        let generator = WorldGenerator::Flat(Box::new(FlatGenerator::new(
            Seed(self.seed as u64),
            Dimension::OVERWORLD,
            Vec::new(),
            String::new(),
        )));
        let mut region = HashMap::new();
        for &(center_x, center_z) in chunks.iter().chain([&self.chunk]) {
            for (x, z) in (center_x - 1..=center_x + 1)
                .flat_map(|x| (center_z - 1..=center_z + 1).map(move |z| (x, z)))
            {
                region.entry((x, z)).or_insert_with(|| {
                    let mut chunk = ProtoChunk::new(x, z, &generator);
                    for y in MIN_Y..MAX_GROUND_Y {
                        for block in 0..256 {
                            let (block_x, block_z) = (x * 16 + block % 16, z * 16 + block / 16);
                            let state = self.world.state(block_x, y, block_z);
                            if !state.is_air() {
                                chunk.set_block_state(block_x, y, block_z, state);
                            }
                        }
                    }
                    chunk.recompute_heightmaps_from_blocks();
                    chunk
                });
            }
        }
        TestGridCache {
            center_pos: self.chunk,
            chunks: region,
        }
    }

    fn place(
        self,
        region: &mut TestGridCache,
        position: &StructurePosition,
        chunks: impl IntoIterator<Item = (i32, i32)>,
    ) {
        region
            .chunks
            .get_mut(&self.chunk)
            .unwrap()
            .structure_starts
            .insert(self.key, StructureInstance::Start(position.clone()));
        let random_config = GlobalRandomConfig::new(self.seed as u64, false);
        for chunk in chunks {
            region.center_pos = chunk;
            ProtoChunk::generate_structures(region, &TestPortal, &random_config);
        }
    }

    /// The blocks that differ from the start world, by y, then z, then x.
    fn changed(self, region: &TestGridCache) -> BTreeMap<(i32, i32, i32), BlockStateId> {
        let mut changed = BTreeMap::new();
        for (&(chunk_x, chunk_z), chunk) in &region.chunks {
            for y in MIN_Y..320 {
                for block in 0..256 {
                    let (x, z) = (chunk_x * 16 + block % 16, chunk_z * 16 + block / 16);
                    let state = ProtoChunk::get_block_state(chunk, &Vector3::new(x, y, z));
                    if state != self.world.state(x, y, z).id {
                        changed.insert((y, z, x), state);
                    }
                }
            }
        }
        changed
    }
}

/// The differences between the blocks of an oracle case and of `region`. Pumpkin updates the
/// shape of a marked block later than vanilla, so such a block is compared by its block alone.
fn block_differences(
    blocks: &serde_json::Value,
    start: Start,
    region: &TestGridCache,
) -> Vec<String> {
    const CELLS: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/-_*=()<>[]{}!?#$%&@^~:;,|";
    let int = |value: &serde_json::Value| value.as_i64().unwrap() as i32;
    let min: [i32; 3] = std::array::from_fn(|i| int(&blocks["min"][i]));
    let size: [i32; 3] = std::array::from_fn(|i| int(&blocks["size"][i]));
    let palette: Vec<_> = blocks["palette"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| BlockStateId::new_or_air(int(id) as u16))
        .collect();
    let expected: BTreeMap<_, _> = blocks["cells"]
        .as_str()
        .unwrap()
        .bytes()
        .enumerate()
        .filter(|&(_, cell)| cell != b'.')
        .map(|(index, cell)| {
            let index = index as i32;
            let pos = (
                min[1] + index / (size[0] * size[2]),
                min[2] + index / size[0] % size[2],
                min[0] + index % size[0],
            );
            let state = CELLS.iter().position(|&other| other == cell).unwrap();
            (pos, palette[state])
        })
        .collect();
    let changed = start.changed(region);
    let marked: HashSet<_> = region
        .chunks
        .iter()
        .flat_map(|(&(x, z), chunk)| chunk.post_processing.positions(x, z, -4))
        .map(|pos| (pos.0.y, pos.0.z, pos.0.x))
        .collect();
    let positions: std::collections::BTreeSet<_> = expected.keys().chain(changed.keys()).collect();
    let name = |state: BlockStateId| {
        let block = state.to_block();
        let properties = block
            .properties(state)
            .map(|properties| properties.to_props());
        format!("{} {properties:?}", block.name)
    };
    positions
        .into_iter()
        .filter_map(|&pos @ (y, z, x)| {
            let world = start.world.state(x, y, z).id;
            let vanilla = expected.get(&pos).copied().unwrap_or(world);
            let pumpkin = changed.get(&pos).copied().unwrap_or(world);
            let same = if marked.contains(&pos) {
                vanilla.to_block_id() == pumpkin.to_block_id()
            } else {
                vanilla == pumpkin
            };
            (!same).then(|| {
                format!(
                    "  {:?}: vanilla {}, pumpkin {}",
                    [x - min[0], y - min[1], z - min[2]],
                    name(vanilla),
                    name(pumpkin)
                )
            })
        })
        .collect()
}

/// The differences between an oracle case and the start that Pumpkin places for it.
fn differences(case: &serde_json::Value) -> Vec<String> {
    let start = Start::parse(case);
    let position = start.position(None);
    let chunks = Start::chunks(&position);
    let mut region = start.region(&chunks);
    start.place(&mut region, &position, chunks);

    let mut differences = if case["blocks"].is_null() {
        Vec::new()
    } else {
        block_differences(&case["blocks"], start, &region)
    };

    let mut loot = Vec::new();
    let mut add = |x: i64, y: i64, z: i64, nbt: &NbtCompound| {
        if let Some(table) = nbt.get_string("LootTable") {
            let seed = nbt.get_long("LootTableSeed").unwrap_or(0);
            loot.push((x, y, z, table.to_string(), seed));
        }
    };
    let mut allays: BTreeMap<[i64; 3], i64> = BTreeMap::new();
    for chunk in region.chunks.values_mut() {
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
            if nbt.get_string("id") == Some("minecraft:allay") {
                *allays.entry([x, y, z]).or_default() += 1;
            }
        }
    }
    let numbers = |entry: &serde_json::Value, i: usize| entry[i].as_i64().unwrap();
    let expected: Vec<Loot> = case["loot"]
        .as_array()
        .unwrap()
        .iter()
        .map(|entry| {
            let table = entry[3].as_str().unwrap().to_string();
            let [x, y, z, seed] = [0, 1, 2, 4].map(|i| numbers(entry, i));
            (x, y, z, table, seed)
        })
        .collect();
    let missing = expected.iter().filter(|entry| !loot.contains(entry));
    differences.extend(missing.map(|entry| format!("  only in vanilla: {entry:?}")));
    let extra = loot.iter().filter(|entry| !expected.contains(entry));
    differences.extend(extra.map(|entry| format!("  only in pumpkin: {entry:?}")));

    let expected_allays: BTreeMap<_, _> = case["allays"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|entry| ([0, 1, 2].map(|i| numbers(entry, i)), numbers(entry, 3)))
        .collect();
    if allays != expected_allays {
        differences.push(format!(
            "  allays: vanilla {expected_allays:?}, pumpkin {allays:?}"
        ));
    }
    differences
}

fn check(data: &str) {
    let mut failures = Vec::new();
    for line in data.lines() {
        let case: serde_json::Value = serde_json::from_str(line).unwrap();
        let differences = differences(&case);
        if !differences.is_empty() {
            failures.push(format!(
                "{} {} seed {} {} {}: {} differences\n{}",
                case["structure"],
                case["world"],
                case["seed"],
                case["template"],
                case["rotation"],
                differences.len(),
                differences[..differences.len().min(12)].join("\n"),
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
    pillager_outpost_loot_matches_vanilla: "pillager_outpost";
    ancient_city_loot_matches_vanilla: "ancient_city";
    trail_ruins_loot_matches_vanilla: "trail_ruins";
    abandoned_camp_loot_matches_vanilla: "abandoned_camp";
    bastion_loot_matches_vanilla: "bastion_remnant";
    village_loot_matches_vanilla: "village_plains";
    trial_chambers_loot_matches_vanilla: "trial_chambers";
}

/// `testdata/mansion_starts.jsonl` is the `noise-starts` mode of `tools/vanilla-oracle`: the boxes
/// of vanilla mansions on the noise terrain of the overworld.
#[test]
fn mansions_start_at_the_vanilla_height_on_noise_terrain() {
    use crate::generation::get_world_gen;

    let mut generator = None;
    for line in include_str!("testdata/mansion_starts.jsonl").lines() {
        let case: serde_json::Value = serde_json::from_str(line).unwrap();
        let int = |value: &serde_json::Value| value.as_i64().unwrap() as i32;
        let world_gen = generator.get_or_insert_with(|| {
            let seed = Seed(case["seed"].as_i64().unwrap() as u64);
            get_world_gen(seed, Dimension::OVERWORLD, false, Vec::new(), String::new())
        });
        let WorldGenerator::Noise(noise) = &**world_gen else {
            unreachable!()
        };
        let (x, z) = (int(&case["chunk"][0]), int(&case["chunk"][1]));
        let mut proto = ProtoChunk::new(x, z, world_gen);
        proto.step_to_biomes(noise);
        proto.set_structure_starts(noise);
        let Some(StructureInstance::Start(start)) =
            proto.structure_starts.get(&StructureKeys::Mansion)
        else {
            panic!("no mansion at {x} {z}");
        };
        let bounds = start.get_bounding_box();
        assert_eq!(
            [
                bounds.min.x,
                bounds.min.y,
                bounds.min.z,
                bounds.max.x,
                bounds.max.y,
                bounds.max.z
            ],
            std::array::from_fn(|i| int(&case["box"][i])),
            "mansion at {x} {z}"
        );
    }
}

/// A world of an older build can hold half of a structure. The other half continues it at the
/// height of the saved start, also where this build computes another height. Older builds started
/// a mansion one block higher.
#[test]
fn a_half_generated_structure_continues_at_its_saved_height() {
    for (key, saved_height) in [
        (StructureKeys::Mansion, Some(66)),
        (StructureKeys::DesertPyramid, None),
        (StructureKeys::DesertPyramid, Some(71)),
    ] {
        let start = Start {
            key,
            world: World::Hills,
            seed: 1,
            chunk: (5, 5),
        };
        let position = start.position(saved_height);
        let chunks = Start::chunks(&position);
        let mut whole = start.region(&chunks);
        start.place(&mut whole, &position, chunks.clone());

        let position = start.position(saved_height);
        let mut halves = start.region(&chunks);
        let (first, second): (Vec<_>, Vec<_>) = chunks.iter().partition(|chunk| chunk.0 <= 5);
        assert!(!first.is_empty() && !second.is_empty());
        start.place(&mut halves, &position, first);
        // The restart: the start is built from the seed again, and only its saved box is known.
        let resumed = start.position(position.min_y());
        assert_eq!(resumed.min_y(), position.min_y());
        start.place(&mut halves, &resumed, second);

        assert!(
            start.changed(&whole) == start.changed(&halves),
            "{} at {saved_height:?}",
            key.to_name()
        );
    }
}

/// A resumed chunk whose structure lost its saved start gets no part of it.
#[test]
fn a_lost_structure_is_not_continued() {
    let start = Start {
        key: StructureKeys::Mansion,
        world: World::Hills,
        seed: 1,
        chunk: (5, 5),
    };
    let position = start.position(None);
    let chunks = Start::chunks(&position);
    let mut region = start.region(&chunks);
    for chunk in region.chunks.values_mut() {
        chunk.lost_structures.push(StructureKeys::Mansion);
    }
    start.place(&mut region, &position, chunks);
    assert!(start.changed(&region).is_empty());
}
