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

/// A mansion that an older build saved one block higher keeps its height in the chunks that
/// generate later, whether its start chunk loads before or after the start is computed.
#[test]
fn a_saved_mansion_keeps_its_height() {
    use crate::generation::generator::VanillaGenerator;
    use crate::generation::structure::start::StructureStart;
    use pumpkin_data::structures::StructureKeys;
    use pumpkin_nbt::tag::NbtTag;

    let seed = Seed(1_782_124_772_053_846_960);
    // A mansion of `testdata/mansion_starts.jsonl` that vanilla starts at y 62.
    let (start_x, start_z) = (574, 20);
    let new_generator =
        || get_world_gen(seed, Dimension::OVERWORLD, false, Vec::new(), String::new());
    let mansion_height = |world_gen: &WorldGenerator, generator: &VanillaGenerator| {
        let mut chunk = ProtoChunk::new(start_x + 1, start_z, world_gen);
        chunk.step_to_biomes(generator);
        chunk.set_structure_starts(generator);
        chunk.set_structure_references(generator);
        let (_, collector) = chunk
            .structure_references
            .iter()
            .find(|(key, _)| *key == StructureKeys::Mansion)
            .expect("the mansion reaches the next chunk");
        let mut collector = collector.lock().unwrap();
        collector.get_bounding_box().min.y
    };

    let world_gen = new_generator();
    let WorldGenerator::Noise(generator) = &*world_gen else {
        unreachable!()
    };
    assert_eq!(mansion_height(&world_gen, generator), 62);
    let mut start_chunk = ProtoChunk::new(start_x, start_z, &world_gen);
    start_chunk.step_to_biomes(generator);
    start_chunk.set_structure_starts(generator);
    let structures = start_chunk.structure_data();
    let saved_at = |min_y: i32| {
        let mut tag = structures
            .get_compound("starts")
            .and_then(|starts| starts.get_compound("minecraft:mansion"))
            .expect("the mansion is saved")
            .clone();
        let Some(NbtTag::List(children)) = tag.child_tags.get_mut("Children") else {
            unreachable!()
        };
        for child in children {
            if let NbtTag::Compound(piece) = child
                && let Some(NbtTag::IntArray(piece_box)) = piece.child_tags.get_mut("BB")
            {
                piece_box[1] += min_y - 62;
                piece_box[4] += min_y - 62;
            }
        }
        StructureStart::load(StructureKeys::Mansion, &tag).expect("the start loads")
    };

    // The start is in the cache already.
    generator
        .global_structure_cache
        .add_saved_start(saved_at(63));
    assert_eq!(mansion_height(&world_gen, generator), 63);

    // The start chunk loads first.
    let world_gen = new_generator();
    let WorldGenerator::Noise(generator) = &*world_gen else {
        unreachable!()
    };
    generator
        .global_structure_cache
        .add_saved_start(saved_at(63));
    assert_eq!(mansion_height(&world_gen, generator), 63);
}

/// A chunk that generation resumes gets its known starts again. The start of an absent mod, and
/// the references to it, stay as they are.
#[test]
fn an_unknown_start_survives_a_resume() {
    use crate::chunk::ChunkData;
    use crate::chunk::format::anvil::SingleChunkDataSerializer;
    use crate::chunk_system::chunk_state::Chunk;
    use pumpkin_config::lighting::LightingEngineConfig;
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
    use pumpkin_util::math::vector2::Vector2;

    let seed = Seed(1_782_124_772_053_846_960);
    let world_gen = get_world_gen(seed, Dimension::OVERWORLD, false, Vec::new(), String::new());
    let WorldGenerator::Noise(generator) = &*world_gen else {
        unreachable!()
    };
    // The start chunk of a village.
    let pos = Vector2::new(36, -126);
    let generate = |mut proto: ProtoChunk| {
        proto.step_to_biomes(generator);
        proto.set_structure_starts(generator);
        proto.set_structure_references(generator);
        proto
    };
    let level_chunk = |proto: ProtoChunk| {
        let mut staged = Chunk::Proto(Box::new(proto));
        staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
        let Chunk::Level(chunk) = staged else {
            unreachable!()
        };
        std::sync::Arc::into_inner(chunk).unwrap()
    };
    let mut chunk = level_chunk(generate(ProtoChunk::new(pos.x, pos.y, &world_gen)));
    let mut tower = NbtCompound::new();
    tower.put_int("height", 9);
    let references = NbtTag::LongArray(vec![5, 6]);
    for (part, tag) in [
        ("starts", NbtTag::Compound(tower)),
        ("References", references),
    ] {
        let mut kept = chunk.structures.get_compound(part).unwrap().clone();
        kept.put("gone:tower", tag);
        chunk.structures.put_compound(part, kept);
    }

    let resumed = ProtoChunk::from_chunk_data(&chunk, &world_gen);
    assert_eq!(resumed.stage, StagedChunkEnum::StructureReferences);
    assert_eq!(level_chunk(resumed).structures, chunk.structures);

    // An Anvil file gives a chunk of the structure stages back as an empty one.
    let reloaded = ChunkData::from_bytes(&chunk.to_bytes().unwrap(), pos).unwrap();
    let resumed = ProtoChunk::from_chunk_data(&reloaded, &world_gen);
    assert_eq!(resumed.stage, StagedChunkEnum::Empty);
    let resumed = level_chunk(generate(resumed));
    assert_eq!(resumed.structures, chunk.structures);
    let known = resumed.structure_starts();
    assert!(!known.is_empty() && known.iter().all(|start| start.chunk_pos == pos));
}

/// The raw blocks and biomes go through a proto chunk, and only a changed block loses its entry.
#[test]
fn unknown_blocks_survive_a_resume() {
    use crate::chunk::ChunkData;
    use crate::chunk::unread::PaletteLayer;
    use crate::chunk_system::chunk_state::Chunk;
    use crate::generation::proto_chunk::WorldgenPhaseSnapshot;
    use pumpkin_config::lighting::LightingEngineConfig;
    use pumpkin_data::{Block, dynamic};
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
    use pumpkin_util::math::position::BlockPos;

    let _ = dynamic::freeze();
    let world_gen = get_world_gen(
        Seed(0),
        Dimension::OVERWORLD,
        false,
        Vec::new(),
        String::new(),
    );
    let placeholder = dynamic::unknown_block().unwrap().default_state;
    let lamp = NbtTag::String("gone:lamp".into());
    let chunk = ChunkData::empty(0, 0);
    for x in 0..3 {
        chunk.set_block_absolute_y(x, 70, 5, placeholder.id);
        assert!(chunk.section.put_unread_block(x, 70, 5, lamp.clone()));
    }
    // Mods can use a vanilla block entity type.
    let chest = |x: i32| {
        let mut chest = NbtCompound::new();
        chest.put_string(
            "id",
            ["gone:chest", "minecraft:chest"][x as usize % 2].to_string(),
        );
        for (key, value) in [("x", x), ("y", 70), ("z", 5)] {
            chest.put_int(key, value);
        }
        (BlockPos::new(x, 70, 5), chest)
    };
    let mut pending = chunk.pending_block_entities.lock().unwrap();
    pending.extend((0..3).map(chest));
    drop(pending);
    let biome = NbtTag::String("minecraft:not_a_biome".into());
    let cell = PaletteLayer::NoiseBiomes.index(1, 2, 3);
    let unread = &chunk.section.unread;
    unread.put(PaletteLayer::NoiseBiomes, 6, cell, biome.clone());

    let mut proto = ProtoChunk::from_chunk_data(&chunk, &world_gen);
    proto.set_block_state(0, 70, 5, Block::STONE.default_state);
    // A phase that is rolled back gives the replaced block its entry again.
    let mut snapshot = WorldgenPhaseSnapshot::new(&proto);
    snapshot.set_block_state(&mut proto, 1, 70, 5, Block::STONE.default_state);
    snapshot.restore(&mut proto, None);

    let mut staged = Chunk::Proto(Box::new(proto));
    staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(chunk) = staged else {
        unreachable!()
    };
    let section = &chunk.section;
    let kept = [0, 1, 2].map(|x| section.unread_block(x, 70, 5));
    assert_eq!(kept, [None, Some(lamp.clone()), Some(lamp)]);
    // The block entity goes with the block that the generator replaced.
    let pending = chunk.pending_block_entities.lock().unwrap();
    assert_eq!(*pending, (1..3).map(chest).collect());
    assert_eq!(section.get_block_absolute_y(1, 70, 5), Some(placeholder.id));
    let kept = section.unread.get(PaletteLayer::NoiseBiomes, 6, cell);
    assert_eq!(kept, Some(biome));
}

/// A chunk of a dimension that was taller. Generation sees the part in the dimension, and the
/// level chunk has the sections above it again, as a full chunk has them from its file.
#[test]
fn sections_above_the_dimension_survive_a_resume() {
    use crate::chunk::format::anvil::SingleChunkDataSerializer;
    use crate::chunk::palette::BiomePalette;
    use crate::chunk::{ChunkData, ChunkSections};
    use crate::chunk_system::chunk_state::Chunk;
    use pumpkin_config::lighting::LightingEngineConfig;
    use pumpkin_data::{Block, biome::Biome, chunk::ChunkStatus, dynamic};
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2};

    let _ = dynamic::freeze();
    let world_gen = get_world_gen(
        Seed(0),
        Dimension::OVERWORLD,
        false,
        Vec::new(),
        String::new(),
    );
    let placeholder = dynamic::unknown_block().unwrap().default_state.id;
    let stone = Block::STONE.default_state.id;
    let lamp = NbtTag::String("gone:lamp".into());

    // The Overworld ends at 320, this chunk at 400. The section at 336 is empty.
    let mut chunk = ChunkData::empty(0, 0);
    chunk.section = ChunkSections::new(29, -64);
    chunk.status = ChunkStatus::Features;
    let mut biomes = chunk.section.biome_sections.write().unwrap();
    biomes.fill(BiomePalette::Homogeneous(Biome::PLAINS.id));
    biomes[26] = BiomePalette::Homogeneous(Biome::DESERT.id);
    drop(biomes);
    let chest_block = Block::CHEST.default_state.id;
    for (y, state) in [
        (319, stone),
        (320, stone),
        (369, chest_block),
        (370, placeholder),
    ] {
        chunk.set_block_absolute_y(1, y, 2, state);
    }
    let mut chest = NbtCompound::new();
    chest.put_string("id", "minecraft:chest".to_string());
    for (key, value) in [("x", 1), ("y", 369), ("z", 2)] {
        chest.put_int(key, value);
    }
    let chest_pos = BlockPos::new(1, 369, 2);
    let mut pending = chunk.pending_block_entities.lock().unwrap();
    pending.insert(chest_pos, chest.clone());
    drop(pending);
    assert!(chunk.section.put_unread_block(1, 370, 2, lamp.clone()));

    let proto = ProtoChunk::from_chunk_data(&chunk, &world_gen);
    let mut staged = Chunk::Proto(Box::new(proto));
    staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(resumed) = staged else {
        unreachable!()
    };
    let resumed = ChunkData::from_bytes(&resumed.to_bytes().unwrap(), Vector2::new(0, 0)).unwrap();
    let section = &resumed.section;
    // The empty sections at the top need no place.
    assert_eq!(section.count, 28);
    let blocks = [319, 320, 370].map(|y| section.get_block_absolute_y(1, y, 2));
    assert_eq!(blocks, [Some(stone), Some(stone), Some(placeholder)]);
    let pending = resumed.pending_block_entities.lock().unwrap();
    assert_eq!(pending.get(&chest_pos), Some(&chest));
    assert_eq!(section.unread_block(1, 370, 2), Some(lamp));
    let biomes = [321, 345, 353, 369].map(|y| section.get_rough_biome_absolute_y(1, y, 2));
    let (plains, desert) = (Some(Biome::PLAINS.id), Some(Biome::DESERT.id));
    assert_eq!(biomes, [plains, plains, desert, plains]);
}

/// A chunk of a dimension that was deeper. The level chunk starts at the bottom of the dimension,
/// and each save has the lower sections with their block entities and ticks again.
#[test]
fn sections_below_the_dimension_survive_a_resume() {
    use crate::chunk::format::anvil::SingleChunkDataSerializer;
    use crate::chunk::{ChunkData, ChunkSections};
    use crate::chunk_system::chunk_state::Chunk;
    use crate::tick::{ScheduledTick, TickPriority};
    use pumpkin_config::lighting::LightingEngineConfig;
    use pumpkin_data::{Block, chunk::ChunkStatus};
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2};

    let world_gen = get_world_gen(
        Seed(0),
        Dimension::OVERWORLD,
        false,
        Vec::new(),
        String::new(),
    );
    let stone = Block::STONE.default_state.id;
    let mut chunk = ChunkData::empty(0, 0);
    chunk.section = ChunkSections::new(28, -128);
    chunk.status = ChunkStatus::Features;
    let chest_pos = BlockPos::new(1, -100, 2);
    for y in [-128, -65, -64, 40] {
        chunk.set_block_absolute_y(1, y, 2, stone);
    }
    chunk.set_block_absolute_y(1, -100, 2, Block::CHEST.default_state.id);
    let mut chest = NbtCompound::new();
    chest.put_string("id", "minecraft:chest".to_string());
    for (key, value) in [("x", 1), ("y", -100), ("z", 2)] {
        chest.put_int(key, value);
    }
    let mut pending = chunk.pending_block_entities.lock().unwrap();
    pending.insert(chest_pos, chest.clone());
    drop(pending);
    let tick = |y| ScheduledTick {
        delay: 9,
        priority: TickPriority::Normal,
        position: BlockPos::new(1, y, 2),
        value: &Block::STONE,
    };
    chunk.block_ticks.schedule_tick(&tick(-100), 0, 0);
    chunk.block_ticks.schedule_tick(&tick(40), 0, 1);

    let proto = ProtoChunk::from_chunk_data(&chunk, &world_gen);
    let mut staged = Chunk::Proto(Box::new(proto));
    staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(resumed) = staged else {
        unreachable!()
    };
    assert_eq!((resumed.section.min_y, resumed.section.count), (-64, 24));
    assert!(resumed.pending_block_entities.lock().unwrap().is_empty());
    assert_eq!(resumed.block_ticks.to_vec().len(), 1);

    let saved = ChunkData::from_bytes(&resumed.to_bytes().unwrap(), Vector2::new(0, 0)).unwrap();
    let section = &saved.section;
    assert_eq!((section.min_y, section.count), (-128, 28));
    let blocks = [-128, -65, -64, 40].map(|y| section.get_block_absolute_y(1, y, 2));
    assert_eq!(blocks, [Some(stone); 4]);
    let pending = saved.pending_block_entities.lock().unwrap();
    assert_eq!(pending.get(&chest_pos), Some(&chest));
    assert_eq!(saved.block_ticks.to_vec().len(), 2);
}

/// The dimension starts lower than the saved chunk, so each part of a section moves up.
#[test]
fn a_lower_dimension_bottom_keeps_the_sections_together() {
    use crate::chunk::format::LightContainer;
    use crate::chunk::palette::{BiomePalette, SectionBiomePalette};
    use crate::chunk::unread::PaletteLayer;
    use crate::chunk::{ChunkData, ChunkSections};
    use crate::chunk_system::chunk_state::Chunk;
    use pumpkin_config::lighting::LightingEngineConfig;
    use pumpkin_data::{Block, biome::Biome, chunk::ChunkStatus};
    use pumpkin_nbt::tag::NbtTag;

    let world_gen = get_world_gen(
        Seed(0),
        Dimension::OVERWORLD,
        false,
        Vec::new(),
        String::new(),
    );
    let (stone, desert) = (Block::STONE.default_state.id, Biome::DESERT.id);
    let mut chunk = ChunkData::empty(0, 0);
    chunk.section = ChunkSections::new(16, 0);
    chunk.status = ChunkStatus::Features;
    chunk.set_block_absolute_y(1, 17, 2, stone);
    chunk.section.biome_sections.write().unwrap()[1] = BiomePalette::Homogeneous(desert);
    let mut block_biomes = vec![SectionBiomePalette::Homogeneous(Biome::PLAINS.id); 16];
    block_biomes[1] = SectionBiomePalette::Homogeneous(desert);
    *chunk.section.block_biomes.write().unwrap() = Some(block_biomes.into());
    let kept = NbtTag::String("minecraft:not_a_biome".into());
    let unread = &chunk.section.unread;
    unread.put(PaletteLayer::NoiseBiomes, 1, 0, kept.clone());
    let light: Vec<_> = (0..16).map(LightContainer::Empty).collect();
    chunk.light_engine.lock().unwrap().sky_light = light.into();

    let proto = ProtoChunk::from_chunk_data(&chunk, &world_gen);
    let mut staged = Chunk::Proto(Box::new(proto));
    staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
    let Chunk::Level(resumed) = staged else {
        unreachable!()
    };
    let section = &resumed.section;
    assert_eq!((section.min_y, section.count), (-64, 24));
    assert_eq!(section.get_block_absolute_y(1, 17, 2), Some(stone));
    assert_eq!(section.get_rough_biome_absolute_y(1, 17, 2), Some(desert));
    assert_eq!(
        section.unread.get(PaletteLayer::NoiseBiomes, 5, 0),
        Some(kept)
    );
    let block_biomes = section.block_biomes.read().unwrap();
    assert_eq!(block_biomes.as_ref().unwrap()[5].get(0, 0, 0), desert);
    let light = resumed.light_engine.lock().unwrap();
    assert!(matches!(light.sky_light[5], LightContainer::Empty(1)));
}

/// A half generated chunk of a deeper dimension holds a structure mob below the bottom. Each save
/// before the spawn stage has it once. The world decides about it at that stage.
#[test]
fn a_structure_mob_below_the_dimension_stays_in_the_save() {
    use crate::chunk::format::anvil::SingleChunkDataSerializer;
    use crate::chunk::{ChunkData, ChunkSections};
    use crate::chunk_system::chunk_state::Chunk;
    use pumpkin_config::lighting::LightingEngineConfig;
    use pumpkin_data::chunk::ChunkStatus;
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
    use pumpkin_util::math::vector2::Vector2;

    let world_gen = get_world_gen(
        Seed(0),
        Dimension::OVERWORLD,
        false,
        Vec::new(),
        String::new(),
    );
    let mob = |y: f64| {
        let mut mob = NbtCompound::new();
        mob.put_string("id", "minecraft:villager".into());
        mob.put_list("Pos", [1.5, y, 2.5].map(NbtTag::Double).to_vec());
        mob
    };
    let mut chunk = ChunkData::empty(0, 0);
    chunk.section = ChunkSections::new(28, -128);
    chunk.status = ChunkStatus::Features;
    let entities = [mob(-100.0), mob(40.0)].map(NbtTag::Compound).to_vec();
    chunk
        .preserved_tags
        .lock()
        .unwrap()
        .put_list("entities", entities);

    let mut uuids = Vec::new();
    for _ in 0..2 {
        let proto = ProtoChunk::from_chunk_data(&chunk, &world_gen);
        let mut staged = Chunk::Proto(Box::new(proto));
        staged.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
        let Chunk::Level(level) = staged else {
            unreachable!()
        };
        chunk = ChunkData::from_bytes(&level.to_bytes().unwrap(), Vector2::new(0, 0)).unwrap();
        assert_eq!(chunk.status, ChunkStatus::Features);
        let kept = chunk.preserved_tags.lock().unwrap();
        let kept = kept.get_list("entities").unwrap().iter();
        let mut kept: Vec<_> = kept.filter_map(NbtTag::extract_compound).cloned().collect();
        // Each save after the first one keeps the UUIDs.
        uuids.push([0, 1].map(|index| kept[index].get_uuid("UUID").unwrap()));
        for nbt in &mut kept {
            nbt.child_tags.remove("UUID");
        }
        assert_eq!(kept, [mob(-100.0), mob(40.0)]);
    }
    assert_eq!(uuids[0], uuids[1]);
}
