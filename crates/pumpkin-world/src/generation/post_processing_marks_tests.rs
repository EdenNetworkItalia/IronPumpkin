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
    let world_gen = WorldGenerator::Noise(Box::new(VanillaGenerator::new(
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
