//! Configured features compared with vanilla 26.4.
//!
//! Each file in `testdata/` is the output of the Java oracle in `tools/vanilla-oracle`, which says
//! how to record it again. The oracle loads the world registries and the block tags from the
//! vanilla data pack of the 26.4 server jar, as a server does, and runs the vanilla configured
//! feature with `new XoroshiroRandomSource(seed)`. A `<feature>:<index>` capture runs entry
//! `<index>` of a simple random selector through `FeaturePlacer`. Its level is one vanilla
//! `ProtoChunk` at chunk (0, 0) for every chunk position, as the Pumpkin `ProtoChunk` of the test
//! wraps x and z with `& 15`. A `region=3x3` capture runs on the nine chunks around chunk (0, 0),
//! each its own `ProtoChunk`, as a `WorldGenRegion` of the feature step; the test uses a
//! `TestGridCache` of the same chunks. The biome is plains and the sea level is 63. The first line
//! gives the result of `place` and the next `nextInt()` of the random. Each other line is a block
//! that differs from the start world, sorted by x, y and z, with its vanilla block state id.
//!
//! Vanilla updates the shapes of a template at placement. Pumpkin updates speleothems and potent
//! sulfur at placement too, and marks the other blocks for the full chunk, so a marked block is
//! compared by its block alone.

use pumpkin_data::{Block, BlockState, BlockStateId};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_util::random::{RandomGenerator, RandomImpl, xoroshiro128::Xoroshiro};

use super::configured_features::{CONFIGURED_FEATURES, ConfiguredFeature};
use super::placed_features::tests::{TestPortal, empty_chunk};
use crate::ProtoChunk;
use crate::generation::get_world_gen;
use crate::generation::proto_chunk::GenerationCache;
use crate::generation::proto_chunk_test::stage_parity::TestGridCache;

#[derive(Clone, Copy)]
enum World {
    /// Sand up to y 63, air above.
    Desert,
    /// Air from y 60 to 72, stone elsewhere.
    Cave,
    /// Air from y -30 to -20, deepslate elsewhere.
    DeepDark,
    /// Sand up to y 50, water up to y 62, air above.
    Ocean,
    /// Dirt up to y 50, water up to y 62, air above.
    River,
}

impl World {
    fn state(self, y: i32) -> &'static BlockState {
        match self {
            Self::Desert if y <= 63 => Block::SAND.default_state,
            Self::Cave if !(60..=72).contains(&y) => Block::STONE.default_state,
            Self::DeepDark if !(-30..=-20).contains(&y) => Block::DEEPSLATE.default_state,
            Self::Ocean if y <= 50 => Block::SAND.default_state,
            Self::River if y <= 50 => Block::DIRT.default_state,
            Self::Ocean | Self::River if y <= 62 => Block::WATER.default_state,
            _ => Block::AIR.default_state,
        }
    }

    fn chunk(self) -> ProtoChunk {
        let mut chunk = empty_chunk();
        self.fill(&mut chunk);
        chunk
    }

    /// The nine chunks around chunk (0, 0), each filled with this world.
    fn region(self) -> TestGridCache {
        let world_gen = get_world_gen(
            pumpkin_util::world_seed::Seed(42),
            pumpkin_data::dimension::Dimension::OVERWORLD,
            false,
            Vec::new(),
            String::new(),
        );
        let mut chunks = std::collections::HashMap::new();
        for chunk_x in -1..=1 {
            for chunk_z in -1..=1 {
                let mut chunk = ProtoChunk::new(chunk_x, chunk_z, &world_gen);
                self.fill(&mut chunk);
                chunks.insert((chunk_x, chunk_z), chunk);
            }
        }
        TestGridCache {
            center_pos: (0, 0),
            chunks,
        }
    }

    fn fill(self, chunk: &mut ProtoChunk) {
        for y in -64..320 {
            let state = self.state(y);
            if state.id == BlockStateId::AIR {
                continue;
            }
            for x in 0..16 {
                for z in 0..16 {
                    chunk.set_block_state(x, y, z, state);
                }
            }
        }
    }
}

struct Expected {
    placed: bool,
    next_int: i32,
    blocks: Vec<(i32, i32, i32, u16)>,
}

fn parse(data: &str) -> Expected {
    let mut lines = data.lines();
    let header = lines.next().expect("oracle header");
    let field = |name: &str| {
        header
            .split_whitespace()
            .find_map(|word| word.strip_prefix(name))
            .unwrap_or_else(|| panic!("missing {name} in {header}"))
    };
    let blocks = lines
        .map(|line| {
            let tuple = line
                .split("//")
                .next()
                .unwrap()
                .trim()
                .trim_end_matches(',')
                .trim_start_matches('(')
                .trim_end_matches(')');
            let values: Vec<i32> = tuple
                .split(',')
                .map(|value| value.trim().parse().unwrap())
                .collect();
            (values[0], values[1], values[2], values[3] as u16)
        })
        .collect();
    Expected {
        placed: field("placed=") == "true",
        next_int: field("next=").parse().unwrap(),
        blocks,
    }
}

fn assert_matches_vanilla(
    feature: pumpkin_data::configured_feature::ConfiguredFeature,
    world: World,
    seed: u64,
    origin: BlockPos,
    data: &str,
) {
    assert_place_matches_vanilla(
        &format!("{feature:?}"),
        world,
        seed,
        data,
        &mut world.chunk(),
        &[(0, 0)],
        |chunk, random| {
            CONFIGURED_FEATURES[&feature].generate(
                chunk,
                &TestPortal,
                -64,
                384,
                pumpkin_data::placed_feature::PlacedFeature::DesertWell,
                random,
                origin,
            )
        },
    );
}

/// Compares a feature that leaves its chunk with a `region=3x3` capture.
fn assert_region_matches_vanilla(
    feature: pumpkin_data::configured_feature::ConfiguredFeature,
    world: World,
    seed: u64,
    origin: BlockPos,
    data: &str,
) {
    let chunks: Vec<_> = (-1..=1)
        .flat_map(|x| (-1..=1).map(move |z| (x, z)))
        .collect();
    assert_place_matches_vanilla(
        &format!("{feature:?}"),
        world,
        seed,
        data,
        &mut world.region(),
        &chunks,
        |region, random| {
            CONFIGURED_FEATURES[&feature].generate(
                region,
                &TestPortal,
                -64,
                384,
                pumpkin_data::placed_feature::PlacedFeature::DesertWell,
                random,
                origin,
            )
        },
    );
}

/// Compares one entry of a simple random selector with a `<feature>:<index>` capture.
fn assert_selector_entry_matches_vanilla(
    feature: pumpkin_data::configured_feature::ConfiguredFeature,
    index: usize,
    world: World,
    seed: u64,
    origin: BlockPos,
    data: &str,
) {
    let ConfiguredFeature::SimpleRandomSelector(selector) = &CONFIGURED_FEATURES[&feature] else {
        panic!("{feature:?} is not a simple random selector");
    };
    assert_place_matches_vanilla(
        &format!("{feature:?}:{index}"),
        world,
        seed,
        data,
        &mut world.chunk(),
        &[(0, 0)],
        |chunk, random| {
            selector.features[index].generate(
                chunk,
                &TestPortal,
                -64,
                384,
                pumpkin_data::placed_feature::PlacedFeature::WarmOceanVegetation,
                random,
                origin,
            )
        },
    );
}

/// Places a feature on `level` and compares the blocks of `chunks` with the capture.
fn assert_place_matches_vanilla<C: GenerationCache>(
    feature: &str,
    world: World,
    seed: u64,
    data: &str,
    level: &mut C,
    chunks: &[(i32, i32)],
    place: impl FnOnce(&mut C, &mut RandomGenerator) -> bool,
) {
    let expected = parse(data);
    let mut random = RandomGenerator::Xoroshiro(Xoroshiro::from_seed(seed));
    let placed = place(level, &mut random);

    let marked: Vec<Vector3<i32>> = chunks
        .iter()
        .flat_map(|&(chunk_x, chunk_z)| {
            level
                .get_chunk(chunk_x, chunk_z)
                .expect("the chunk is in the level")
                .post_processing
                .positions(chunk_x, chunk_z, -4)
                .map(|pos| pos.0)
                .collect::<Vec<_>>()
        })
        .collect();
    let key = |&(x, y, z, state): &(i32, i32, i32, u16)| {
        if marked.contains(&Vector3::new(x, y, z)) {
            (
                x,
                y,
                z,
                0x1_0000 | u32::from(BlockStateId::new_or_air(state).to_block_id().as_u16()),
            )
        } else {
            (x, y, z, u32::from(state))
        }
    };
    let mut blocks = Vec::new();
    let min_x = chunks.iter().map(|&(x, _)| x * 16).min().unwrap_or(0);
    let max_x = chunks.iter().map(|&(x, _)| x * 16 + 16).max().unwrap_or(0);
    let min_z = chunks.iter().map(|&(_, z)| z * 16).min().unwrap_or(0);
    let max_z = chunks.iter().map(|&(_, z)| z * 16 + 16).max().unwrap_or(0);
    for x in min_x..max_x {
        for y in -64..320 {
            for z in min_z..max_z {
                let state = GenerationCache::get_block_state(level, &Vector3::new(x, y, z));
                if state != world.state(y).id {
                    blocks.push(key(&(x, y, z, state.as_u16())));
                }
            }
        }
    }
    let expected_blocks: Vec<_> = expected.blocks.iter().map(key).collect();
    let differences: Vec<_> = blocks
        .iter()
        .filter(|block| !expected_blocks.contains(block))
        .map(|block| ("extra", *block))
        .chain(
            expected_blocks
                .iter()
                .filter(|block| !blocks.contains(block))
                .map(|block| ("missing", *block)),
        )
        .collect();
    assert!(
        differences.is_empty(),
        "{feature} seed {seed}: {differences:?}"
    );
    assert_eq!(placed, expected.placed, "{feature} seed {seed}: result");
    assert_eq!(
        random.next_i32(),
        expected.next_int,
        "{feature} seed {seed}: random"
    );
}

/// Compares the post-processing marks of a feature with a `marks` capture, or with a
/// `region-marks` capture when `level` has the nine chunks around chunk (0, 0).
fn assert_marks_match_vanilla<C: GenerationCache>(
    feature: pumpkin_data::configured_feature::ConfiguredFeature,
    level: &mut C,
    chunks: &[(i32, i32)],
    seed: u64,
    origin: BlockPos,
    data: &str,
) {
    let mut random = RandomGenerator::Xoroshiro(Xoroshiro::from_seed(seed));
    let placed = CONFIGURED_FEATURES[&feature].generate(
        level,
        &TestPortal,
        -64,
        384,
        pumpkin_data::placed_feature::PlacedFeature::DesertWell,
        &mut random,
        origin,
    );
    let mut marks: Vec<_> = chunks
        .iter()
        .flat_map(|&(chunk_x, chunk_z)| {
            level
                .get_chunk(chunk_x, chunk_z)
                .expect("the chunk is in the level")
                .post_processing
                .positions(chunk_x, chunk_z, -4)
                .map(|pos| (pos.0.x, pos.0.y, pos.0.z))
                .collect::<Vec<_>>()
        })
        .collect();
    let mut lines = data.lines();
    let header = lines.next().expect("oracle header");
    let mut expected: Vec<(i32, i32, i32)> = lines
        .map(|line| {
            let mut values = line
                .trim_matches(|c| "(),".contains(c))
                .split(',')
                .map(|value| value.trim().parse().unwrap());
            (
                values.next().unwrap(),
                values.next().unwrap(),
                values.next().unwrap(),
            )
        })
        .collect();
    marks.sort_unstable();
    expected.sort_unstable();
    assert!(!expected.is_empty(), "{header}");
    assert_eq!(marks, expected, "{header}");
    assert!(placed && header.contains("placed=true"), "{header}");
    assert!(
        header.ends_with(&format!("next={}", random.next_i32())),
        "{header}"
    );
}

/// Vanilla `DiskFeature.placeColumn` calls `Feature.markAboveForPostProcessing`: the water above
/// the disk.
#[test]
fn disk_marks_match_vanilla() {
    use pumpkin_data::configured_feature::ConfiguredFeature::{DiskClay, DiskGravel};
    for (feature, seed, data) in [
        (
            DiskGravel,
            1,
            include_str!("testdata/marks/disk_gravel_seed_1.txt"),
        ),
        (
            DiskClay,
            2,
            include_str!("testdata/marks/disk_clay_seed_2.txt"),
        ),
    ] {
        assert_marks_match_vanilla(
            feature,
            &mut World::River.chunk(),
            &[(0, 0)],
            seed,
            BlockPos(Vector3::new(8, 50, 8)),
            data,
        );
    }
}

/// Vanilla `FallenTreeFeature.placeLogBlock` calls `Feature.markAboveForPostProcessing`.
#[test]
fn fallen_tree_marks_match_vanilla() {
    assert_marks_match_vanilla(
        pumpkin_data::configured_feature::ConfiguredFeature::FallenOakTree,
        &mut World::River.chunk(),
        &[(0, 0)],
        1,
        BlockPos(Vector3::new(8, 51, 8)),
        include_str!("testdata/marks/fallen_oak_tree_seed_1.txt"),
    );
}

/// Vanilla `MultifaceGrowthFeature.placeGrowthIfPossible` marks the lichen, and
/// `MultifaceSpreader.SpreadConfig.placeBlock` each spread face.
#[test]
fn glow_lichen_marks_match_vanilla() {
    assert_marks_match_vanilla(
        pumpkin_data::configured_feature::ConfiguredFeature::GlowLichen,
        &mut World::Cave.chunk(),
        &[(0, 0)],
        1,
        BlockPos(Vector3::new(8, 72, 8)),
        include_str!("testdata/marks/glow_lichen_seed_1.txt"),
    );
}

/// Vanilla `SculkVeinBlock.attemptPlaceSculk` spreads its veins with `postProcess` during world
/// generation: every placed face is a mark, also a second one at the same position.
#[test]
fn sculk_vein_marks_match_vanilla() {
    use pumpkin_data::configured_feature::ConfiguredFeature::SculkPatchDeepDark;
    let chunks: Vec<_> = (-1..=1)
        .flat_map(|x| (-1..=1).map(move |z| (x, z)))
        .collect();
    assert_marks_match_vanilla(
        SculkPatchDeepDark,
        &mut World::DeepDark.region(),
        &chunks,
        1,
        DEEP_DARK_ORIGIN,
        include_str!("testdata/marks/sculk_patch_deep_dark_seed_1.txt"),
    );
}

const DESERT_ORIGIN: BlockPos = BlockPos(Vector3::new(8, 63, 8));
const CAVE_ORIGIN: BlockPos = BlockPos(Vector3::new(8, 60, 8));
const DEEP_DARK_ORIGIN: BlockPos = BlockPos(Vector3::new(8, -30, 8));
const OCEAN_ORIGIN: BlockPos = BlockPos(Vector3::new(8, 51, 8));

#[test]
fn desert_well_matches_vanilla() {
    use pumpkin_data::configured_feature::ConfiguredFeature::DesertWell;
    for (seed, data) in [
        (1, include_str!("testdata/desert_well_seed_1.txt")),
        (7, include_str!("testdata/desert_well_seed_7.txt")),
    ] {
        assert_matches_vanilla(DesertWell, World::Desert, seed, DESERT_ORIGIN, data);
    }
}

#[test]
fn sulfur_spring_matches_vanilla() {
    use pumpkin_data::configured_feature::ConfiguredFeature::SulfurSpring;
    for (seed, data) in [
        (1, include_str!("testdata/sulfur_spring_seed_1.txt")),
        (5, include_str!("testdata/sulfur_spring_seed_5.txt")),
    ] {
        assert_matches_vanilla(SulfurSpring, World::Cave, seed, CAVE_ORIGIN, data);
    }
}

#[test]
fn sulfur_pool_matches_vanilla() {
    use pumpkin_data::configured_feature::ConfiguredFeature::SulfurPool;
    let data = include_str!("testdata/sulfur_pool_seed_1.txt");
    assert_matches_vanilla(SulfurPool, World::Cave, 1, CAVE_ORIGIN, data);
}

#[test]
fn sculk_patch_matches_vanilla() {
    use pumpkin_data::configured_feature::ConfiguredFeature::{
        SculkPatchAncientCity, SculkPatchDeepDark,
    };
    // The patch spreads up to 12 blocks from the origin, out of its chunk, so the captures run on
    // a region. Seed 2 stops the sequence at the catalyst: the sculk stays and `place` gives
    // false. Seed 1 of the ancient city places shriekers.
    for (feature, seed, data) in [
        (
            SculkPatchDeepDark,
            1,
            include_str!("testdata/sculk_patch_deep_dark_seed_1.txt"),
        ),
        (
            SculkPatchDeepDark,
            2,
            include_str!("testdata/sculk_patch_deep_dark_seed_2.txt"),
        ),
        (
            SculkPatchAncientCity,
            1,
            include_str!("testdata/sculk_patch_ancient_city_seed_1.txt"),
        ),
    ] {
        assert_region_matches_vanilla(feature, World::DeepDark, seed, DEEP_DARK_ORIGIN, data);
    }
}

/// The coral block feature places its block and the coral decoration: `random_block` providers
/// in a `rotated` provider.
#[test]
fn coral_block_matches_vanilla() {
    use pumpkin_data::configured_feature::ConfiguredFeature::CoralHornBlock;
    for (seed, data) in [
        (1, include_str!("testdata/coral_horn_block_seed_1.txt")),
        (2, include_str!("testdata/coral_horn_block_seed_2.txt")),
        (3, include_str!("testdata/coral_horn_block_seed_3.txt")),
    ] {
        assert_matches_vanilla(CoralHornBlock, World::Ocean, seed, OCEAN_ORIGIN, data);
    }
}

/// The coral tree and the coral claw entries of `warm_ocean_vegetation` place through their
/// `feature` field.
#[test]
fn coral_tree_and_claw_match_vanilla() {
    use pumpkin_data::configured_feature::ConfiguredFeature::WarmOceanVegetation;
    for (index, seed, data) in [
        (
            0,
            1,
            include_str!("testdata/warm_ocean_vegetation_0_seed_1.txt"),
        ),
        (
            0,
            2,
            include_str!("testdata/warm_ocean_vegetation_0_seed_2.txt"),
        ),
        (
            1,
            1,
            include_str!("testdata/warm_ocean_vegetation_1_seed_1.txt"),
        ),
        (
            1,
            2,
            include_str!("testdata/warm_ocean_vegetation_1_seed_2.txt"),
        ),
        (
            1,
            3,
            include_str!("testdata/warm_ocean_vegetation_1_seed_3.txt"),
        ),
        (
            2,
            1,
            include_str!("testdata/warm_ocean_vegetation_2_seed_1.txt"),
        ),
    ] {
        assert_selector_entry_matches_vanilla(
            WarmOceanVegetation,
            index,
            World::Ocean,
            seed,
            OCEAN_ORIGIN,
            data,
        );
    }
}
