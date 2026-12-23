//! The vanilla sources of the post-processing marks of world generation (`PostProcessing`).

use pumpkin_data::{
    Block, BlockState, configured_feature::ConfiguredFeature, dimension::Dimension,
    placed_feature::PlacedFeature,
};
use pumpkin_util::{
    math::{position::BlockPos, vector3::Vector3},
    random::{RandomGenerator, xoroshiro128::Xoroshiro},
    world_seed::Seed,
};

use crate::ProtoChunk;
use crate::generation::{
    feature::{configured_features::CONFIGURED_FEATURES, placed_features::tests::TestPortal},
    generator::{GeneratorInit, VanillaGenerator, WorldGenerator},
    proto_chunk::GenerationCache,
};

fn chunk_with(state: impl Fn(i32) -> &'static BlockState) -> ProtoChunk {
    let world_gen = WorldGenerator::Noise(std::sync::Arc::new(VanillaGenerator::new(
        Seed(42),
        Dimension::OVERWORLD,
    )));
    let mut chunk = ProtoChunk::new(0, 0, &world_gen);
    for y in -64..320 {
        let state = state(y);
        if state.is_air() {
            continue;
        }
        for x in 0..16 {
            for z in 0..16 {
                chunk.set_block_state(x, y, z, state);
            }
        }
    }
    chunk.prime_heightmaps();
    chunk.snapshot_wg_heightmaps();
    chunk
}

fn marked(chunk: &ProtoChunk) -> Vec<Vector3<i32>> {
    chunk
        .post_processing
        .positions(chunk.x, chunk.z, i32::from(chunk.bottom_y()) >> 4)
        .map(|pos| pos.0)
        .collect()
}

fn positions_of(chunk: &ProtoChunk, block: &Block) -> Vec<Vector3<i32>> {
    let mut found = Vec::new();
    for y in -64..320 {
        for x in 0..16 {
            for z in 0..16 {
                let pos = Vector3::new(x, y, z);
                if chunk.get_block_state(&pos).to_block_id() == block.id {
                    found.push(pos);
                }
            }
        }
    }
    found
}

fn generate(chunk: &mut ProtoChunk, feature: ConfiguredFeature, seed: u64, origin: BlockPos) {
    let mut random = RandomGenerator::Xoroshiro(Xoroshiro::from_seed(seed));
    CONFIGURED_FEATURES[&feature].generate(
        chunk,
        &TestPortal,
        -64,
        384,
        PlacedFeature::DesertWell,
        &mut random,
        origin,
    );
}

/// Vanilla `WorldGenRegion.setBlock` marks the position of the `postProcess` property of the
/// placed block: `Blocks.BROWN_MUSHROOM` and `Blocks.RED_MUSHROOM` mark themselves,
/// `Blocks.SOUL_SAND` and `Blocks.MAGMA_BLOCK` mark the block above, so that
/// `LevelChunk.postProcessGeneration` ticks the water there into a bubble column.
#[test]
fn feature_blocks_mark_their_post_process_position() {
    let stone = Block::STONE.default_state;
    let mut chunk = chunk_with(|y| {
        if y <= 63 {
            stone
        } else {
            Block::AIR.default_state
        }
    });
    generate(
        &mut chunk,
        ConfiguredFeature::BrownMushroom,
        1,
        BlockPos::new(3, 64, 3),
    );
    generate(
        &mut chunk,
        ConfiguredFeature::RedMushroom,
        1,
        BlockPos::new(5, 64, 5),
    );
    assert_eq!(
        chunk.get_block_state(&Vector3::new(3, 64, 3)),
        Block::BROWN_MUSHROOM.default_state.id
    );
    assert_eq!(
        chunk.get_block_state(&Vector3::new(5, 64, 5)),
        Block::RED_MUSHROOM.default_state.id
    );
    GenerationCache::set_block_state(
        &mut chunk,
        &Vector3::new(7, 63, 7),
        Block::SOUL_SAND.default_state,
    );
    GenerationCache::set_block_state(
        &mut chunk,
        &Vector3::new(9, 63, 9),
        Block::MAGMA_BLOCK.default_state,
    );
    // A block without the property marks nothing.
    GenerationCache::set_block_state(
        &mut chunk,
        &Vector3::new(11, 63, 11),
        Block::NETHERRACK.default_state,
    );
    assert_eq!(
        marked(&chunk),
        [
            Vector3::new(3, 64, 3),
            Vector3::new(5, 64, 5),
            Vector3::new(7, 64, 7),
            Vector3::new(9, 64, 9),
        ]
    );
}

/// Vanilla `UnderwaterMagmaFeature` places with `WorldGenRegion.setBlock`: every magma block
/// marks the water above it.
#[test]
fn underwater_magma_marks_the_water_above() {
    let mut chunk = chunk_with(|y| match y {
        ..=50 => Block::SAND.default_state,
        51..=62 => Block::WATER.default_state,
        _ => Block::AIR.default_state,
    });
    generate(
        &mut chunk,
        ConfiguredFeature::UnderwaterMagma,
        3,
        BlockPos::new(8, 53, 8),
    );
    let magma = positions_of(&chunk, &Block::MAGMA_BLOCK);
    let mut above: Vec<_> = magma
        .iter()
        .map(|pos| Vector3::new(pos.x, pos.y + 1, pos.z))
        .collect();
    assert!(
        above
            .iter()
            .any(|pos| chunk.get_block_state(pos) == Block::WATER.default_state.id),
        "no magma block under water: {magma:?}"
    );
    let mut marks = marked(&chunk);
    marks.sort_by_key(|pos| (pos.x, pos.y, pos.z));
    above.sort_by_key(|pos| (pos.x, pos.y, pos.z));
    assert_eq!(marks, above);
}

/// Vanilla `OreFeature` writes through `BulkSectionAccess`, not `WorldGenRegion.setBlock`: its
/// magma and soul sand mark nothing.
#[test]
fn ore_magma_and_soul_sand_mark_nothing() {
    let mut chunk = chunk_with(|y| {
        if (40..=80).contains(&y) {
            Block::NETHERRACK.default_state
        } else {
            Block::AIR.default_state
        }
    });
    for (feature, block, y) in [
        (ConfiguredFeature::OreMagma, &Block::MAGMA_BLOCK, 50),
        (ConfiguredFeature::OreSoulSand, &Block::SOUL_SAND, 70),
    ] {
        // A small vein can miss every block: try seeds until one places.
        let placed = (0..32).any(|seed| {
            generate(&mut chunk, feature, seed, BlockPos::new(8, y, 8));
            !positions_of(&chunk, block).is_empty()
        });
        assert!(placed, "{feature:?} placed nothing");
    }
    assert!(marked(&chunk).is_empty());
}

/// Vanilla `StructurePiece.placeBlock` writes with `WorldGenRegion.setBlock`: the soul sand of
/// the nether fortress marks the block above, as the property of the block says.
#[test]
fn a_structure_piece_block_marks_its_post_process_position() {
    use crate::generation::structure::{piece::StructurePieceType, structures::StructurePiece};
    use pumpkin_util::math::block_box::BlockBox;

    let piece = StructurePiece::new(
        StructurePieceType::Jigsaw,
        BlockBox::new(0, 60, 0, 15, 70, 15),
        0,
    );
    let mut chunk = chunk_with(|_| Block::AIR.default_state);
    let chunk_box = BlockBox::new(0, -64, 0, 15, 319, 15);
    piece.add_block(
        &mut chunk,
        Block::SOUL_SAND.default_state,
        2,
        64,
        3,
        &chunk_box,
    );
    piece.add_block(
        &mut chunk,
        Block::NETHER_WART.default_state,
        2,
        65,
        3,
        &chunk_box,
    );
    assert_eq!(marked(&chunk), [Vector3::new(2, 65, 3)]);
}

/// The overworld proto chunk at `(chunk_x, chunk_z)` of seed 0 after the noise stage.
fn noise_chunk(chunk_x: i32, chunk_z: i32) -> ProtoChunk {
    let world_gen = crate::generation::get_world_gen(
        Seed(0),
        Dimension::OVERWORLD,
        false,
        Vec::new(),
        String::new(),
    );
    let WorldGenerator::Noise(generator) = &*world_gen else {
        unreachable!()
    };
    let mut chunk = ProtoChunk::new(chunk_x, chunk_z, &world_gen);
    chunk.step_to_biomes(generator);
    chunk.set_structure_starts(generator);
    chunk.set_structure_references(generator);
    chunk.step_to_noise(generator);
    chunk
}

/// Vanilla `NoiseBasedChunkGenerator.doFill` marks a fluid where
/// `Aquifer.NoiseBasedAquifer.computeSubstance` sets `shouldScheduleFluidUpdate`: the water of
/// one aquifer next to another aquifer or to the air of a cave. The full chunk ticks it, so it
/// flows.
#[test]
fn noise_marks_the_aquifer_fluids_that_flow() {
    let mut flowing = Vec::new();
    let mut stats = Vec::new();
    for (chunk_x, chunk_z) in (-6..6).flat_map(|x| (-6..6).map(move |z| (x, z))) {
        if !flowing.is_empty() {
            break;
        }
        let chunk = noise_chunk(chunk_x, chunk_z);
        let marks = marked(&chunk);
        let water = marks
            .iter()
            .filter(|pos| chunk.get_block_state(pos) == Block::WATER.default_state.id)
            .count();
        stats.push((marks.len(), water));
        for pos in marks {
            let state = chunk.get_block_state(&pos);
            assert!(
                pumpkin_data::fluid::Fluid::of_block_state(state).id
                    != pumpkin_data::fluid::Fluid::EMPTY.id,
                "a mark without fluid at {pos:?}"
            );
            if state == Block::WATER.default_state.id
                && air_neighbour_in_chunk(&chunk, pos).is_some()
            {
                flowing.push(pos);
            }
        }
    }
    let (marks, water) = stats
        .iter()
        .fold((0, 0), |(m, w), (marks, water)| (m + marks, w + water));
    assert!(
        !flowing.is_empty(),
        "no marked water next to air in {} chunks, {marks} marks, {water} on water",
        stats.len()
    );
}

/// An air block of the same chunk below `pos` or beside it, where water at `pos` flows.
fn air_neighbour_in_chunk(chunk: &ProtoChunk, pos: Vector3<i32>) -> Option<Vector3<i32>> {
    [(0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)]
        .into_iter()
        .map(|(dx, dy, dz)| Vector3::new(pos.x + dx, pos.y + dy, pos.z + dz))
        .find(|neighbour| {
            neighbour.x >> 4 == chunk.x
                && neighbour.z >> 4 == chunk.z
                && chunk.get_block_state(neighbour) == Block::AIR.default_state.id
        })
}

/// Vanilla `Blender.generateBorderTicks`: a chunk of the old generation marks its leaves and
/// fluids one block below, at, and one block above the bottom and the top of the old area, and
/// up to the `MOTION_BLOCKING` height in the border columns next to a chunk of the new
/// generation. Waterlogged leaves get two marks.
#[test]
fn the_blender_marks_the_border_of_the_old_generation() {
    use crate::generation::blender::{blending_data::BlendingData, generate_border_ticks};
    use pumpkin_data::block_properties::OakLeavesLikeProperties;

    let leaves = Block::OAK_LEAVES.default_state;
    let mut waterlogged = OakLeavesLikeProperties::from_state_id(leaves.id);
    waterlogged.waterlogged = true;
    let waterlogged = BlockState::from_id(waterlogged.to_state_id(&Block::OAK_LEAVES));

    let mut chunk = chunk_with(|_| Block::AIR.default_state);
    chunk.set_block_state(3, 0, 3, leaves);
    chunk.set_block_state(5, -1, 5, Block::WATER.default_state);
    chunk.set_block_state(0, 100, 7, leaves);
    chunk.set_block_state(8, 100, 8, leaves);
    chunk.set_block_state(15, 50, 3, waterlogged);

    // A chunk of the new generation marks nothing.
    generate_border_ticks(&mut chunk);
    assert!(marked(&chunk).is_empty());

    chunk.blending_data = Some(BlendingData {
        min_y: 0,
        max_y: 256,
        heights: Vec::new(),
        densities: Vec::new(),
        biomes: Vec::new(),
    });
    generate_border_ticks(&mut chunk);
    assert_eq!(
        marked(&chunk),
        [
            Vector3::new(5, -1, 5),
            Vector3::new(3, 0, 3),
            Vector3::new(15, 50, 3),
            Vector3::new(15, 50, 3),
            Vector3::new(0, 100, 7),
        ]
    );
}

/// Places the igloo top with the template piece of vanilla `IglooPieces`.
fn igloo_top(chunk: &mut ProtoChunk) {
    use crate::generation::structure::{
        structures::{StructurePieceBase, igloo::IglooPiece},
        template::get_template,
    };
    use pumpkin_util::math::block_box::BlockBox;

    chunk.prime_heightmaps();
    chunk.snapshot_wg_heightmaps();
    let template = get_template("igloo/top").expect("the igloo template");
    let mut piece = IglooPiece::new(
        template,
        "igloo/top".to_string(),
        Vector3::new(0, 90, 0),
        pumpkin_data::Rotation::None,
        0,
    );
    let mut random = RandomGenerator::Xoroshiro(Xoroshiro::from_seed(0));
    piece.place(
        chunk,
        &TestPortal,
        &mut random,
        0,
        &BlockBox::new(0, -64, 0, 15, 319, 15),
    );
}

/// Vanilla `TemplateStructurePiece.postProcess` places with `knownShape` false, so
/// `StructureTemplate.placeInWorld` updates the shape of every placed block and of the outside
/// neighbours of its faces. Here they are marked for the full chunk, as the template feature
/// does.
#[test]
fn a_template_structure_piece_marks_its_blocks_and_outside_neighbours() {
    let stone = Block::STONE.default_state;
    let mut chunk = chunk_with(|y| {
        if y <= 63 {
            stone
        } else {
            Block::AIR.default_state
        }
    });
    igloo_top(&mut chunk);
    let snow = positions_of(&chunk, &Block::SNOW_BLOCK);
    assert!(!snow.is_empty(), "the igloo was not placed");
    let marks = marked(&chunk);
    // A neighbour of a placed block is placed too, or outside the placed volume: both marked.
    for pos in &snow {
        for (dx, dy, dz) in [
            (0, 0, 0),
            (1, 0, 0),
            (-1, 0, 0),
            (0, 1, 0),
            (0, -1, 0),
            (0, 0, 1),
            (0, 0, -1),
        ] {
            let neighbour = Vector3::new(pos.x + dx, pos.y + dy, pos.z + dz);
            if (0..16).contains(&neighbour.x) && (0..16).contains(&neighbour.z) {
                assert!(marks.contains(&neighbour), "{neighbour:?} is not marked");
            }
        }
    }
}

/// The noise, surface rule and carver marks of whole chunks against the `terrain-marks` captures
/// of `tools/vanilla-oracle` (`NoiseBasedChunkGenerator.buildTerrain`, seed 0): the aquifer
/// fluids that `Aquifer.shouldScheduleFluidUpdate` names, the carved fluids, and the water
/// (swamp, frozen ocean) and lava (nether) that `ChunkTerrainBuilder.fillColumn` gets from a
/// surface rule.
fn assert_terrain_marks_match_vanilla(dimension: Dimension, data: &str) {
    use crate::generation::proto_chunk_test::surface_biomes;

    let world_gen =
        crate::generation::get_world_gen(Seed(0), dimension, false, Vec::new(), String::new());
    let WorldGenerator::Noise(generator) = &*world_gen else {
        unreachable!()
    };
    let key = |pos: &Vector3<i32>| (pos.x, pos.y, pos.z);
    for line in data.lines() {
        let (chunk_pos, marks) = line.split_once(':').unwrap();
        let (chunk_x, chunk_z) = chunk_pos.split_once(' ').unwrap();
        let (chunk_x, chunk_z) = (chunk_x.parse().unwrap(), chunk_z.parse().unwrap());
        let expected: std::collections::BTreeSet<(i32, i32, i32)> = marks
            .split_whitespace()
            .map(|mark| {
                let mut values = mark.split(',').map(|value| value.parse().unwrap());
                (
                    values.next().unwrap(),
                    values.next().unwrap(),
                    values.next().unwrap(),
                )
            })
            .collect();
        assert!(!expected.is_empty(), "{chunk_pos}");

        let mut chunk = ProtoChunk::new(chunk_x, chunk_z, &world_gen);
        chunk.step_to_biomes(generator);
        chunk.stage = crate::chunk_system::StagedChunkEnum::StructureReferences;
        chunk.step_to_noise(generator);
        chunk.step_to_surface(generator, &surface_biomes(&world_gen, chunk_x, chunk_z));
        chunk.step_to_carvers(generator);
        let marks: std::collections::BTreeSet<_> = marked(&chunk).iter().map(key).collect();
        let describe = |positions: Vec<&(i32, i32, i32)>| -> Vec<String> {
            positions
                .into_iter()
                .take(20)
                .map(|&(x, y, z)| {
                    let state = chunk.get_block_state(&Vector3::new(x, y, z));
                    format!("{x},{y},{z} {}", Block::from_state_id(state).name)
                })
                .collect()
        };
        assert!(
            marks == expected,
            "chunk {chunk_pos}: {} marks, vanilla {}, missing {:?}, extra {:?}",
            marks.len(),
            expected.len(),
            describe(expected.difference(&marks).collect()),
            describe(marks.difference(&expected).collect()),
        );
    }
}

#[test]
fn overworld_terrain_marks_match_vanilla() {
    assert_terrain_marks_match_vanilla(
        Dimension::OVERWORLD,
        include_str!("testdata/terrain_marks_overworld.txt"),
    );
}

#[test]
fn nether_terrain_marks_match_vanilla() {
    assert_terrain_marks_match_vanilla(
        Dimension::THE_NETHER,
        include_str!("testdata/terrain_marks_nether.txt"),
    );
}

/// Vanilla `FallenTreeFeature.getDecorationSetter` writes with flag 19, and flag 16 skips the mark
/// of `WorldGenRegion.setBlock`. A mark would remove the mushrooms in daylight.
#[test]
fn the_mushrooms_of_a_fallen_tree_get_no_mark() {
    let mut mushrooms = 0;
    for seed in 0..100 {
        let mut chunk = chunk_with(|y| {
            if (60..=63).contains(&y) {
                Block::GRASS_BLOCK.default_state
            } else {
                Block::AIR.default_state
            }
        });
        generate(
            &mut chunk,
            ConfiguredFeature::FallenOakTree,
            seed,
            BlockPos::new(8, 64, 8),
        );
        for x in 0..16 {
            for z in 0..16 {
                let block = chunk.get_block_state(&Vector3::new(x, 65, z)).to_block_id();
                mushrooms +=
                    u32::from(block == Block::RED_MUSHROOM.id || block == Block::BROWN_MUSHROOM.id);
            }
        }
        // The blocks above the logs are the mushrooms, placed after the logs, or air.
        assert!(marked(&chunk).is_empty(), "seed {seed}");
    }
    assert!(mushrooms > 0);
}
