use crate::chunk_system::chunk_state::StagedChunkEnum;
use crate::generation::{generator::WorldGenerator, get_world_gen, proto_chunk::ProtoChunk};
use pumpkin_data::dimension::Dimension;
use pumpkin_util::world_seed::Seed;

/// A village generated, saved and read back with an empty structure cache is still found
/// at its position, through the `structures` tag of the chunk data.
#[test]
fn structure_starts_survive_a_save_and_a_cleared_cache() {
    use crate::chunk::ChunkData;
    use crate::chunk::format::anvil::SingleChunkDataSerializer;
    use crate::chunk_system::chunk_state::Chunk;
    use crate::generation::structure::{placement::GlobalStructureCache, start::pack_chunk_pos};
    use pumpkin_config::lighting::LightingEngineConfig;
    use pumpkin_data::structures::StructureKeys;
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
    use std::sync::Arc;

    let seed = Seed(1_782_124_772_053_846_960);
    let world_gen = get_world_gen(seed, Dimension::OVERWORLD, false, Vec::new(), String::new());
    let WorldGenerator::Noise(generator) = &*world_gen else {
        unreachable!()
    };
    // `/locate structure minecraft:village_plains` from 0 0 for this seed: the start chunk
    // and the located position, which `find_nearest_structure_start` takes minutes to find
    // in a debug build.
    let chunk_pos = Vector2::new(36, -126);
    let village_pos = BlockPos::new(583, 56, -2019);

    let mut proto = ProtoChunk::new(chunk_pos.x, chunk_pos.y, &world_gen);
    proto.step_to_biomes(generator);
    proto.set_structure_starts(generator);
    proto.set_structure_references(generator);
    assert!(proto.has_structure(StructureKeys::VillagePlains));

    let mut staged = Chunk::Proto(Box::new(proto));
    staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(chunk_data) = staged else {
        unreachable!()
    };
    let bytes = chunk_data.to_bytes().expect("chunk serializes");
    let reloaded = ChunkData::from_bytes(&bytes, chunk_pos).expect("chunk parses");

    let start = reloaded
        .structures
        .get_compound("starts")
        .and_then(|starts| starts.get_compound("minecraft:village_plains"))
        .expect("the village start is saved");
    // Vanilla 26.4 `StructureStart.createTag` writes no `id`: the key names the structure.
    assert_eq!(start.get_string("id"), None);
    assert_eq!(start.get_int("ChunkX"), Some(chunk_pos.x));
    assert_eq!(start.get_int("ChunkZ"), Some(chunk_pos.y));
    let first_piece = start
        .get_list("Children")
        .and_then(|children| children.first())
        .and_then(pumpkin_nbt::tag::NbtTag::extract_compound)
        .expect("the start has pieces");
    assert_eq!(first_piece.get_string("id"), Some("minecraft:jigsaw"));
    assert_eq!(first_piece.get_int_array("BB").map(<[i32]>::len), Some(6));
    let own_reference = reloaded
        .structures
        .get_compound("References")
        .and_then(|references| references.get("minecraft:village_plains"))
        .and_then(pumpkin_nbt::tag::NbtTag::extract_long_array)
        .expect("the chunk references its own start");
    assert!(own_reference.contains(&pack_chunk_pos(chunk_pos.x, chunk_pos.y)));

    // A new cache stands for a restarted server: only the chunk data knows the village.
    let cache = GlobalStructureCache::new();
    for start in reloaded.structure_starts() {
        cache.add_saved_start(start);
    }
    let found = cache.structure_starts_at(&village_pos, &reloaded.structure_references());
    assert!(
        found
            .iter()
            .any(|start| start.structure == StructureKeys::VillagePlains
                && start.chunk_pos == chunk_pos),
        "village at {village_pos:?} not found after reload: {found:?}"
    );

    // A chunk resumed past the structure stages keeps the tag it was read with.
    let mut full = Arc::into_inner(chunk_data).expect("only owner");
    full.status = pumpkin_data::chunk::ChunkStatus::Full;
    let resumed = ProtoChunk::from_chunk_data(&full, &world_gen);
    assert_eq!(resumed.structure_data(), full.structures);
    assert_eq!(
        full.structures, reloaded.structures,
        "save and load keep the structures tag"
    );
}

/// The village of `structure_starts_survive_a_save_and_a_cleared_cache` is written with the
/// fields that vanilla 26.4 writes (`StructureStart.createTag`, without `id`): the fixture is
/// the start of chunk 36 -126 from a world that the vanilla server generated with the same
/// seed (`tools/vanilla-oracle/record-starts.sh`).
#[test]
fn village_start_tag_matches_vanilla() {
    use pumpkin_nbt::{nbt_compress::read_gzip_compound_tag, tag::NbtTag};

    let expected = read_gzip_compound_tag(std::io::Cursor::new(include_bytes!(
        "../../../../../assets/tests/village_plains_start_36_-126.nbt"
    )))
    .expect("fixture parses");

    let seed = Seed(1_782_124_772_053_846_960);
    let world_gen = get_world_gen(seed, Dimension::OVERWORLD, false, Vec::new(), String::new());
    let WorldGenerator::Noise(generator) = &*world_gen else {
        unreachable!()
    };
    let mut proto = ProtoChunk::new(36, -126, &world_gen);
    proto.step_to_biomes(generator);
    proto.set_structure_starts(generator);
    let structures = proto.structure_data();
    let start = structures
        .get_compound("starts")
        .and_then(|starts| starts.get_compound("minecraft:village_plains"))
        .expect("the village start is written");

    let pieces = |start: &pumpkin_nbt::compound::NbtCompound| {
        start
            .get_list("Children")
            .unwrap_or_default()
            .iter()
            .filter_map(NbtTag::extract_compound)
            .cloned()
            .collect::<Vec<_>>()
    };
    let (written, vanilla) = (pieces(start), pieces(&expected));
    for (index, (written, vanilla)) in written.iter().zip(&vanilla).enumerate() {
        assert_eq!(written, vanilla, "piece {index}");
    }
    assert_eq!(written.len(), vanilla.len());
    assert_eq!(start, &expected);
}

/// Template structure starts are written with the fields that vanilla 26.4 writes: the fixture
/// holds the starts of a world that the vanilla server generated with the same seed, keyed by
/// structure (`tools/vanilla-oracle/record-starts.sh`). In 26.4 the cold ruin of 26.3 at chunk
/// 40 -176 is a warm one, so the cold ruin is the nearest one of 26.4. Vanilla saved them after placement, which moves some
/// pieces to the terrain height; this test stops before placement, so it leaves out the
/// fields that placement changes.
#[test]
fn template_start_tags_match_vanilla() {
    use pumpkin_nbt::{compound::NbtCompound, nbt_compress::read_gzip_compound_tag, tag::NbtTag};

    let expected = read_gzip_compound_tag(std::io::Cursor::new(include_bytes!(
        "../../../../../assets/tests/template_structure_starts.nbt"
    )))
    .expect("fixture parses");
    let without = |start: &NbtCompound, placement_fields: &[&str]| {
        let mut start = start.clone();
        if let Some(NbtTag::List(children)) = start.child_tags.get_mut("Children") {
            for child in children {
                if let NbtTag::Compound(piece) = child {
                    for field in placement_fields {
                        piece.child_tags.remove(*field);
                    }
                }
            }
        }
        start
    };

    let seed = Seed(1_782_124_772_053_846_960);
    let mut mismatches = Vec::new();
    for (structure, dimension, chunk_x, chunk_z, placement_fields) in [
        (
            "minecraft:igloo",
            Dimension::OVERWORLD,
            134,
            -224,
            &["BB"][..],
        ),
        (
            "minecraft:shipwreck",
            Dimension::OVERWORLD,
            0,
            -164,
            &["BB", "TPY", "height_adjusted"][..],
        ),
        (
            "minecraft:shipwreck_beached",
            Dimension::OVERWORLD,
            24,
            -142,
            &["BB", "TPY", "height_adjusted"][..],
        ),
        (
            "minecraft:ocean_ruin_warm",
            Dimension::OVERWORLD,
            29,
            -135,
            &["BB", "TPY"][..],
        ),
        (
            "minecraft:ocean_ruin_cold",
            Dimension::OVERWORLD,
            64,
            -199,
            &["BB", "TPY"][..],
        ),
        ("minecraft:end_city", Dimension::THE_END, 88, 24, &[][..]),
    ] {
        let world_gen = get_world_gen(seed, dimension, false, Vec::new(), String::new());
        let WorldGenerator::Noise(generator) = &*world_gen else {
            unreachable!()
        };
        let mut proto = ProtoChunk::new(chunk_x, chunk_z, &world_gen);
        proto.step_to_biomes(generator);
        proto.set_structure_starts(generator);
        let structures = proto.structure_data();
        let written = structures
            .get_compound("starts")
            .and_then(|starts| starts.get_compound(structure))
            .map(|start| without(start, placement_fields));
        let vanilla = expected
            .get_compound(structure)
            .map(|start| without(start, placement_fields));
        if written != vanilla {
            mismatches.push(structure);
        }
    }
    assert!(mismatches.is_empty(), "differ from vanilla: {mismatches:?}");
}

/// A chunk saved before the structure stages gets its starts and references in the tag
/// once generation resumes, instead of the empty tag it was saved with.
#[test]
fn structure_tag_is_rebuilt_for_a_chunk_saved_before_structure_stages() {
    use crate::chunk_system::chunk_state::Chunk;
    use crate::generation::structure::start::pack_chunk_pos;
    use pumpkin_config::lighting::LightingEngineConfig;

    let seed = Seed(1_782_124_772_053_846_960);
    let world_gen = get_world_gen(seed, Dimension::OVERWORLD, false, Vec::new(), String::new());
    let WorldGenerator::Noise(generator) = &*world_gen else {
        unreachable!()
    };
    // The start chunk of the village from `structure_starts_survive_a_save_and_a_cleared_cache`.
    let mut proto = ProtoChunk::new(36, -126, &world_gen);
    proto.step_to_biomes(generator);
    let mut staged = Chunk::Proto(Box::new(proto));
    staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(at_biomes) = staged else {
        unreachable!()
    };
    assert!(!at_biomes.structures.is_empty(), "the empty tag is written");

    let mut resumed = ProtoChunk::from_chunk_data(&at_biomes, &world_gen);
    assert_eq!(resumed.stage, StagedChunkEnum::Biomes);
    resumed.set_structure_starts(generator);
    resumed.set_structure_references(generator);
    let mut staged = Chunk::Proto(Box::new(resumed));
    staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(chunk_data) = staged else {
        unreachable!()
    };

    assert!(
        chunk_data
            .structures
            .get_compound("starts")
            .is_some_and(|starts| starts.get_compound("minecraft:village_plains").is_some()),
        "the village start is in the tag"
    );
    assert!(
        chunk_data
            .structures
            .get_compound("References")
            .and_then(|references| references.get("minecraft:village_plains"))
            .and_then(pumpkin_nbt::tag::NbtTag::extract_long_array)
            .is_some_and(|chunks| chunks.contains(&pack_chunk_pos(36, -126))),
        "the village reference is in the tag"
    );
}

/// Vanilla `WorldGenRegion.setBlock` removes the block entity of a block that a later piece or
/// feature replaces. A cold ocean ruin does it: its brick, cracked and mossy pieces have the same
/// position, and one puts gravel over the suspicious gravel of another.
#[test]
fn a_replaced_block_leaves_no_block_entity() {
    use crate::chunk_system::chunk_state::Chunk;
    use crate::generation::generator::{GeneratorInit, VanillaGenerator};
    use pumpkin_config::lighting::LightingEngineConfig;
    use pumpkin_data::Block;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_util::math::position::BlockPos;

    let generator = VanillaGenerator::new(Seed(270), Dimension::OVERWORLD);
    let generator = WorldGenerator::Noise(std::sync::Arc::new(generator));
    let mut proto = ProtoChunk::new(-1, 2, &generator);
    let mut place = |x: i32, block: &'static Block, id: Option<&str>| {
        proto.set_block_state(x, 40, 33, block.default_state);
        if let Some(id) = id {
            let mut nbt = NbtCompound::new();
            nbt.put_string("id", id.to_string());
            nbt.put_int("x", x);
            nbt.put_int("y", 40);
            nbt.put_int("z", 33);
            proto.add_block_entity(nbt);
        }
    };
    let brushable = Some("minecraft:brushable_block");
    // Kept, replaced by a block without and by one with a block entity.
    place(-16, &Block::SUSPICIOUS_GRAVEL, brushable);
    place(-15, &Block::SUSPICIOUS_GRAVEL, brushable);
    place(-15, &Block::GRAVEL, None);
    place(-14, &Block::SUSPICIOUS_GRAVEL, brushable);
    place(-14, &Block::CHEST, Some("minecraft:chest"));
    place(-13, &Block::SUSPICIOUS_GRAVEL, brushable);
    place(-13, &Block::CHEST, None);
    // The block of a mod or plugin entity is not known here.
    place(-12, &Block::GRAVEL, Some("example:marker"));
    // Vanilla saves a proto chunk with this id for a block entity without data.
    place(-11, &Block::CHEST, Some("DUMMY"));
    place(-10, &Block::GRAVEL, Some("DUMMY"));

    let mut chunk = Chunk::Proto(Box::new(proto));
    chunk.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(chunk) = chunk else {
        unreachable!()
    };
    let block_entities = chunk.pending_block_entities.lock().unwrap();
    let id = |x| {
        block_entities
            .get(&BlockPos::new(x, 40, 33))?
            .get_string("id")
    };
    assert_eq!(id(-16), brushable);
    assert_eq!(id(-15), None);
    assert_eq!(id(-14), Some("minecraft:chest"));
    assert_eq!(id(-13), None);
    assert_eq!(id(-12), Some("example:marker"));
    assert_eq!(id(-11), Some("minecraft:chest"));
    assert_eq!(id(-10), None);
}
