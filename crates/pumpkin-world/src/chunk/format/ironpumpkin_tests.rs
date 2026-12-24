use super::tests::{test_chunk, test_section};
use super::*;
use pumpkin_data::Block;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;

fn repeater_state() -> BlockStateId {
    Block::REPEATER
        .from_properties(&[
            pumpkin_data::Property::Facing(pumpkin_data::block_properties::Facing::East),
            pumpkin_data::Property::Delay(2),
            pumpkin_data::Property::Locked(false),
            pumpkin_data::Property::Powered(false),
        ])
        .to_state_id(&Block::REPEATER)
}

#[test]
fn chunk_palette_writes_the_26_3_block_state_keys() {
    // 26.3 `StateHolder.codec` dispatches on `id` and reads `properties`.
    let chunk = ChunkData::empty(0, 0);
    chunk.set_block_absolute_y(1, 70, 2, repeater_state());

    let bytes = chunk.to_bytes().unwrap();
    let mut cursor = std::io::Cursor::new(&bytes[..]);
    let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
    let root = pumpkin_nbt::Nbt::read(&mut reader).unwrap().root_tag;

    let sections = root.get_list("sections").unwrap();
    let section = sections
        .iter()
        .filter_map(NbtTag::extract_compound)
        .find(|section| section.get_byte("Y") == Some(4))
        .unwrap();
    let palette = section
        .get_compound("block_states")
        .and_then(|block_states| block_states.get_list("palette"))
        .unwrap();
    let repeater = palette
        .iter()
        .filter_map(NbtTag::extract_compound)
        .find(|entry| entry.get_string("id") == Some("minecraft:repeater"))
        .expect("the palette has a repeater entry under `id`");
    let properties = repeater.get_compound("properties").unwrap();
    assert_eq!(properties.get_string("facing"), Some("east"));
    assert_eq!(properties.get_string("delay"), Some("2"));
    assert_eq!(properties.get_string("locked"), Some("false"));
    assert_eq!(properties.get_string("powered"), Some("false"));

    for entry in palette.iter().filter_map(NbtTag::extract_compound) {
        assert!(entry.get_string("Name").is_none());
        assert!(entry.get_compound("Properties").is_none());
    }
}

#[test]
fn chunk_palette_reads_both_key_shapes_and_bare_names() {
    // 26.3 writes `id` and `properties`, 26.2 and older wrote `Name` and `Properties`,
    // and a palette entry can also be a bare block name.
    let mut new_entry = NbtCompound::new();
    new_entry.put_string("id", "minecraft:repeater".to_string());
    let mut new_properties = NbtCompound::new();
    new_properties.put_string("facing", "east".to_string());
    new_properties.put_string("delay", "2".to_string());
    new_properties.put_string("locked", "false".to_string());
    new_properties.put_string("powered", "false".to_string());
    new_entry.put_compound("properties", new_properties.clone());

    let mut old_entry = NbtCompound::new();
    old_entry.put_string("Name", "minecraft:repeater".to_string());
    old_entry.put_compound("Properties", new_properties);

    let palette = NbtTag::List(vec![
        NbtTag::Compound(new_entry),
        NbtTag::Compound(old_entry),
        NbtTag::String("minecraft:stone".to_string().into()),
    ]);
    let result = extract_u16_array(&palette).expect("should extract palette");
    assert_eq!(
        &*result,
        &[
            repeater_state(),
            repeater_state(),
            Block::STONE.default_state.id
        ]
    );
}

#[test]
fn signs_read_from_data_older_than_5002_get_the_op_flag() {
    use crate::chunk::ChunkData;
    use pumpkin_util::math::vector2::Vector2;

    // `SignsOpFlagFix` is registered at schema 5002 in `DataFixers`: it sets
    // `allow_op_features` on every sign and hanging sign of older data.
    let pos = BlockPos::new(1, -60, 2);
    let flag_after_load = |data_version: Option<i32>, id: &str| {
        let mut sign = NbtCompound::new();
        sign.put_string("id", id.to_string());
        sign.put_int("x", pos.0.x);
        sign.put_int("y", pos.0.y);
        sign.put_int("z", pos.0.z);

        let mut nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        match data_version {
            Some(version) => nbt.root_tag.put_int("DataVersion", version),
            None => {
                nbt.root_tag.child_tags.remove("DataVersion");
            }
        }
        nbt.root_tag
            .put_list("block_entities", vec![NbtTag::Compound(sign)]);

        let chunk = ChunkData::from_bytes(&nbt.write().unwrap(), Vector2::new(0, 0)).unwrap();
        let block_entities = chunk.pending_block_entities.lock().unwrap();
        block_entities[&pos].get_bool("allow_op_features")
    };

    for id in ["minecraft:sign", "minecraft:hanging_sign"] {
        assert_eq!(flag_after_load(Some(5001), id), Some(true));
        assert_eq!(flag_after_load(Some(5002), id), None);
        assert_eq!(flag_after_load(Some(WORLD_DATA_VERSION), id), None);
        // 26.2.
        assert_eq!(flag_after_load(Some(4903), id), Some(true));
        // Vanilla reads a missing version as the oldest one.
        assert_eq!(flag_after_load(None, id), Some(true));
    }
    assert_eq!(flag_after_load(Some(4903), "minecraft:chest"), None);
}

#[test]
fn signs_read_from_a_pump_chunk_older_than_5002_get_the_op_flag() {
    use crate::chunk::ChunkData;
    use pumpkin_util::math::vector2::Vector2;

    // The pump header stores the data version after the magic and the format byte.
    const DATA_VERSION_OFFSET: usize = 5;
    let pos = BlockPos::new(1, -60, 2);
    let flag_after_load = |data_version: i32, id: &str| {
        let chunk = ChunkData::empty(0, 0);
        let mut sign = NbtCompound::new();
        sign.put_string("id", id.to_string());
        sign.put_int("x", pos.0.x);
        sign.put_int("y", pos.0.y);
        sign.put_int("z", pos.0.z);
        chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .insert(pos, sign);

        let mut bytes = chunk.internal_to_pump_bytes().expect("pump bytes").to_vec();
        bytes[DATA_VERSION_OFFSET..DATA_VERSION_OFFSET + 4]
            .copy_from_slice(&data_version.to_be_bytes());
        let loaded = ChunkData::internal_from_pump_bytes(&bytes, Vector2::new(0, 0)).unwrap();
        let block_entities = loaded.pending_block_entities.lock().unwrap();
        block_entities[&pos].get_bool("allow_op_features")
    };

    for id in ["minecraft:sign", "minecraft:hanging_sign"] {
        // IronPumpkin wrote pump chunks at 4903 before it wrote 5023.
        assert_eq!(flag_after_load(4903, id), Some(true));
        assert_eq!(flag_after_load(WORLD_DATA_VERSION, id), None);
    }
    assert_eq!(flag_after_load(4903, "minecraft:chest"), None);
}

#[test]
fn chunk_with_a_missing_section_loads_plains() {
    use crate::chunk::ChunkData;
    use pumpkin_util::math::vector2::Vector2;

    // Sections -4 and -2 are saved, section -3 is not.
    let bytes = test_chunk(vec![
        test_section(-4, "minecraft:stone", true),
        test_section(-2, "minecraft:stone", true),
    ])
    .write()
    .unwrap();

    let chunk = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("chunk parses");
    assert_eq!(
        chunk.section.get_rough_biome_absolute_y(0, -48, 0),
        Some(Biome::PLAINS.id)
    );
}

#[test]
fn extract_u16_array_reads_the_26_3_bare_names() {
    use crate::block::state_nbt::fixtures;

    // `BlockState.CODEC` of 26.3 writes the default state of a block as its name alone.
    let vanilla_grass = fixtures::read(fixtures::ENDER_GRASS_26_3)
        .get("carriedBlockState")
        .unwrap()
        .clone();
    assert!(matches!(vanilla_grass, NbtTag::String(_)));
    let list_tag = NbtTag::List(vec![
        NbtTag::String("minecraft:air".into()),
        NbtTag::String("minecraft:stone".into()),
        vanilla_grass,
        NbtTag::String("test:missing_bare_block".into()),
    ]);
    let result = extract_u16_array(&list_tag).expect("should extract palette");

    assert_eq!(
        result.as_ref(),
        [
            BlockStateId::AIR,
            Block::STONE.default_state.id,
            Block::GRASS_BLOCK.default_state.id,
            BlockStateId::AIR,
        ]
    );
}

#[test]
fn chunk_with_a_26_3_bare_name_palette_keeps_its_blocks() {
    use crate::chunk::ChunkData;
    use pumpkin_util::math::vector2::Vector2;

    let mut block_states = NbtCompound::new();
    block_states.put(
        "palette",
        NbtTag::List(vec![
            NbtTag::String("minecraft:air".into()),
            NbtTag::String("minecraft:stone".into()),
        ]),
    );
    block_states.put("data", NbtTag::LongArray(vec![1; 256]));
    let mut section = test_section(-4, "minecraft:dirt", true);
    section.put("block_states", NbtTag::Compound(block_states));
    let bytes = test_chunk(vec![section]).write().unwrap();

    let chunk = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("chunk parses");
    assert_eq!(
        chunk.section.get_block_absolute_y(0, -64, 0),
        Some(Block::STONE.default_state.id)
    );
}

#[test]
fn palette_entries_equal_the_vanilla_26_3_compounds() {
    use crate::block::state_nbt::{block_state_from_nbt, fixtures};
    use pumpkin_util::math::vector2::Vector2;

    // Vanilla 26.3 writes a non-default state as this compound. A default state is a bare
    // name there, which `vanilla_26_3_chunk.rs` in pumpkin-core compares by state.
    let vanilla: Vec<NbtCompound> = [
        (fixtures::ENDER_GRASS_SNOWY_26_3, "carriedBlockState"),
        (fixtures::DISPLAY_STAIRS_26_3, "block_state"),
    ]
    .iter()
    .map(|(hex_bytes, key)| fixtures::read(hex_bytes).get_compound(key).unwrap().clone())
    .collect();

    let chunk = ChunkData::empty(0, 0);
    let mut states = Vec::new();
    for (x, entry) in vanilla.iter().enumerate() {
        let state = block_state_from_nbt(&NbtTag::Compound(entry.clone())).unwrap();
        chunk.set_block_absolute_y(x, 64, 0, state);
        states.push(state);
    }

    let bytes = chunk.to_bytes().unwrap();
    let mut cursor = std::io::Cursor::new(&bytes[..]);
    let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
        pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
    );
    let root = pumpkin_nbt::Nbt::read(&mut reader).unwrap().root_tag;
    let section = root
        .get_list("sections")
        .unwrap()
        .iter()
        .filter_map(NbtTag::extract_compound)
        .find(|section| section.get_byte("Y") == Some(4))
        .unwrap();
    let palette = section
        .get_compound("block_states")
        .unwrap()
        .get_list("palette")
        .unwrap();
    for entry in &vanilla {
        assert!(
            palette
                .iter()
                .any(|tag| tag.extract_compound() == Some(entry)),
            "the palette has no entry equal to {entry:?}"
        );
    }

    let loaded = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).unwrap();
    for (x, state) in states.iter().enumerate() {
        assert_eq!(loaded.section.get_block_absolute_y(x, 64, 0), Some(*state));
    }
}

/// The chunk and entity writers declare `WORLD_DATA_VERSION`, the version of vanilla 26.4
/// (`SharedConstants.getCurrentVersion().dataVersion()`, which `SerializableChunkData.write`
/// writes).
#[test]
fn chunk_and_entity_writers_declare_the_world_data_version() {
    use pumpkin_util::math::vector2::Vector2;

    let data_version = |bytes: &[u8]| {
        let mut cursor = std::io::Cursor::new(bytes);
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
            pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
        );
        pumpkin_nbt::Nbt::read(&mut reader)
            .unwrap()
            .root_tag
            .get_int("DataVersion")
    };

    let chunk = ChunkData::empty(0, 0).to_bytes().unwrap();
    assert_eq!(data_version(&chunk), Some(WORLD_DATA_VERSION));

    let mut enderman = NbtCompound::new();
    enderman.put_string("id", "minecraft:enderman".to_string());
    enderman.put_compound(
        "carriedBlockState",
        crate::block::state_nbt::block_state_to_nbt(Block::STONE.default_state.id),
    );
    let entities = ChunkEntityData::new(Vector2::new(0, 0), vec![enderman])
        .to_bytes()
        .unwrap();
    assert_eq!(data_version(&entities), Some(WORLD_DATA_VERSION));
}

#[test]
fn extract_u8_array_maps_an_unknown_biome_to_plains_and_warns_once() {
    let name = "missing_bare_biome";
    let list_tag = NbtTag::List(vec![
        NbtTag::String(name.to_string().into()),
        NbtTag::String("minecraft:not_a_biome".to_string().into()),
        NbtTag::String("minecraft:the_void".to_string().into()),
        NbtTag::Compound(NbtCompound::new()),
    ]);
    // Id 0 is badlands.
    assert_ne!(Biome::PLAINS.id, 0);
    for _ in 0..3 {
        let result = extract_u8_array(&list_tag)
            .expect("should extract biome palette")
            .expect("a list is a palette");
        assert_eq!(
            result.as_ref(),
            [
                Biome::PLAINS.id,
                Biome::PLAINS.id,
                Biome::THE_VOID.id,
                Biome::PLAINS.id
            ]
        );
    }
    assert!(!first_report(&UNKNOWN_PALETTE_BIOMES, name));
    // A name of another namespace may be the biome of a plugin that registers it later.
    let foreign = NbtTag::List(vec![NbtTag::String(
        "test:missing_biome".to_string().into(),
    )]);
    assert!(matches!(
        extract_u8_array(&foreign),
        Err(ChunkParsingError::MissingCustomBiome(missing)) if &*missing == "test:missing_biome"
    ));
}

#[test]
fn extract_u16_array_loads_an_unknown_bare_name_as_air_and_warns_once() {
    let name = "test:missing_bare_block";
    let list_tag = NbtTag::List(vec![
        NbtTag::String(name.to_string().into()),
        NbtTag::String("minecraft:stone".to_string().into()),
    ]);
    for _ in 0..3 {
        let result = extract_u16_array(&list_tag).expect("should extract block palette");
        assert_eq!(
            result.as_ref(),
            [BlockStateId::AIR, Block::STONE.default_state.id]
        );
    }
    assert!(!first_report(
        &crate::block::state_nbt::UNKNOWN_PALETTE_BLOCKS,
        name
    ));
}

/// An unknown biome without a namespace or in `minecraft` loads as plains. One of another
/// namespace may belong to a plugin that registers it later, so the chunk waits for it
/// (`MissingCustomBiome`, upstream's rule, which the owner kept on 2026-12-17).
#[test]
fn chunk_with_an_unknown_biome_loads_plains() {
    use crate::chunk::ChunkData;
    use pumpkin_util::math::vector2::Vector2;

    let load = |biome: &str| {
        let mut section = test_section(-4, "minecraft:stone", false);
        let mut biomes = NbtCompound::new();
        biomes.put(
            "palette",
            NbtTag::List(vec![NbtTag::String(biome.to_string().into())]),
        );
        section.put("biomes", NbtTag::Compound(biomes));
        ChunkData::from_bytes(
            &test_chunk(vec![section]).write().unwrap(),
            Vector2::new(0, 0),
        )
    };

    for biome in ["unknown_chunk_biome", "minecraft:unknown_chunk_biome"] {
        let chunk = load(biome).expect("chunk parses");
        assert_eq!(
            chunk.section.get_rough_biome_absolute_y(0, -64, 0),
            Some(Biome::PLAINS.id)
        );
    }
    assert!(matches!(
        load("test:unknown_chunk_biome"),
        Err(ChunkReadingError::ParsingError(ChunkParsingError::MissingCustomBiome(name)))
            if &*name == "test:unknown_chunk_biome"
    ));
}

/// A small chunk with a `structures` tag in the layout of vanilla 26.3
/// `SerializableChunkData`: one village start with one piece, and references. Written by
/// hand, the repository has no region file from the vanilla server. The piece's extra
/// fields are not the real `PoolElementStructurePiece` layout: the test proves that the
/// box comes from `BB` and that fields Pumpkin does not read are kept on save.
fn vanilla_chunk_with_structures() -> pumpkin_nbt::Nbt {
    use crate::generation::structure::start::pack_chunk_pos;

    let mut pool_element = NbtCompound::new();
    pool_element.put_string(
        "element_type",
        "minecraft:legacy_single_pool_element".into(),
    );
    pool_element.put_string(
        "location",
        "minecraft:village/plains/town_centers/plains_fountain_01".into(),
    );
    pool_element.put_string("projection", "rigid".into());
    let mut piece = NbtCompound::new();
    piece.put_string("id", "minecraft:jigsaw".into());
    piece.put("BB", NbtTag::IntArray(vec![-31, 63, 17, -22, 72, 26]));
    piece.put_int("O", 0);
    piece.put_int("GD", 0);
    piece.put_int("pos_x", -31);
    piece.put_int("pos_y", 63);
    piece.put_int("pos_z", 17);
    piece.put_int("ground_level_delta", 1);
    piece.put("pool_element", NbtTag::Compound(pool_element));
    piece.put_string("rotation", "NONE".into());
    piece.put_list("junctions", Vec::new());

    let mut start = NbtCompound::new();
    start.put_string("id", "minecraft:village_plains".into());
    start.put_int("ChunkX", -2);
    start.put_int("ChunkZ", 1);
    start.put_int("references", 0);
    start.put_list("Children", vec![NbtTag::Compound(piece)]);
    let mut starts = NbtCompound::new();
    starts.put("minecraft:village_plains", NbtTag::Compound(start));

    let mut references = NbtCompound::new();
    references.put(
        "minecraft:village_plains",
        NbtTag::LongArray(vec![pack_chunk_pos(-2, 1)]),
    );
    // Vanilla drops a reference more than 8 chunks away and an unknown structure.
    references.put(
        "minecraft:mineshaft",
        NbtTag::LongArray(vec![pack_chunk_pos(-2, 1), pack_chunk_pos(20, 1)]),
    );
    references.put(
        "othermod:tower",
        NbtTag::LongArray(vec![pack_chunk_pos(-2, 1)]),
    );

    let mut structures = NbtCompound::new();
    structures.put("starts", NbtTag::Compound(starts));
    structures.put("References", NbtTag::Compound(references));

    let mut root = NbtCompound::new();
    root.put_int("DataVersion", 4903);
    root.put_int("xPos", -2);
    root.put_int("zPos", 1);
    root.put_int("yPos", -4);
    root.put_string("Status", "minecraft:full".to_string());
    root.put_list("sections", Vec::new());
    root.put("structures", NbtTag::Compound(structures));
    pumpkin_nbt::Nbt::new(String::new(), root)
}

#[test]
fn vanilla_structures_tag_feeds_the_lookup_and_survives_a_save() {
    use crate::chunk::ChunkData;
    use crate::generation::structure::placement::GlobalStructureCache;
    use pumpkin_data::structures::StructureKeys;
    use pumpkin_util::math::{block_box::BlockBox, position::BlockPos, vector2::Vector2};

    let bytes = vanilla_chunk_with_structures().write().unwrap();
    let chunk = ChunkData::from_bytes(&bytes, Vector2::new(-2, 1))
        .expect("chunk with a structures tag parses");

    let references = chunk.structure_references();
    let mut structures: Vec<_> = references.iter().map(|(key, _)| *key).collect();
    structures.sort_by_key(StructureKeys::to_name);
    assert_eq!(
        structures,
        [StructureKeys::Mineshaft, StructureKeys::VillagePlains]
    );
    assert!(
        references
            .iter()
            .all(|(_, start)| *start == Vector2::new(-2, 1))
    );

    let cache = GlobalStructureCache::new();
    for start in chunk.structure_starts() {
        cache.add_saved_start(start);
    }
    let found = cache.structure_starts_at(&BlockPos::new(-26, 70, 20), &references);
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].structure, StructureKeys::VillagePlains);
    assert_eq!(
        found[0].bounding_box,
        BlockBox::new(-43, 51, 5, -10, 84, 38)
    );

    // Saving writes the tag back as it was read, with the fields Pumpkin does not use.
    let saved = ChunkData::from_bytes(
        &chunk.to_bytes().expect("chunk serializes"),
        Vector2::new(-2, 1),
    )
    .expect("saved chunk parses");
    assert_eq!(saved.structures, chunk.structures);
    assert_eq!(
        saved
            .structures
            .get_compound("starts")
            .and_then(|starts| starts.get_compound("minecraft:village_plains"))
            .and_then(|start| start.get_list("Children"))
            .and_then(|children| children.first())
            .and_then(NbtTag::extract_compound)
            .and_then(|piece| piece.get_int("ground_level_delta")),
        Some(1)
    );
}

/// A chunk whose biome palette names a biome with and without the `minecraft:` prefix.
fn chunk_with_biome_palette() -> pumpkin_nbt::Nbt {
    let mut section = test_section(-4, "minecraft:stone", false);
    let mut biomes = NbtCompound::new();
    biomes.put(
        "palette",
        NbtTag::List(vec![
            NbtTag::String("minecraft:plains".into()),
            NbtTag::String("desert".into()),
            NbtTag::String("minecraft:the_void".into()),
        ]),
    );
    // 64 cells with 2 bits each, 32 cells per long, cycling through the three palette entries.
    let mut data = [0i64; 2];
    for cell in 0..64usize {
        data[cell / 32] |= ((cell % 3) as i64) << (2 * (cell % 32));
    }
    biomes.put("data", NbtTag::LongArray(data.to_vec()));
    section.put("biomes", NbtTag::Compound(biomes));
    test_chunk(vec![section])
}

#[test]
fn palette_name_keeps_its_namespace() {
    use pumpkin_data::dynamic::namespaced_name;

    assert_eq!(namespaced_name("plains"), "minecraft:plains");
    assert_eq!(namespaced_name("minecraft:plains"), "minecraft:plains");
    assert_eq!(namespaced_name("mymod:foo"), "mymod:foo");
}

#[test]
fn saved_biome_palette_prefixes_vanilla_names() {
    use crate::chunk::ChunkData;
    use pumpkin_util::math::vector2::Vector2;

    let bytes = chunk_with_biome_palette().write().unwrap();
    let chunk = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).unwrap();
    let bytes = chunk.to_bytes().unwrap();
    let mut cursor = std::io::Cursor::new(&bytes[..]);
    let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
        pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
    );
    let root = pumpkin_nbt::Nbt::read(&mut reader).unwrap().root_tag;
    let palette: Vec<&str> = root
        .get_list("sections")
        .and_then(|sections| sections.first())
        .and_then(NbtTag::extract_compound)
        .and_then(|section| section.get_compound("biomes"))
        .and_then(|biomes| biomes.get_list("palette"))
        .unwrap()
        .iter()
        .filter_map(NbtTag::extract_string)
        .collect();
    assert_eq!(
        palette,
        ["minecraft:plains", "minecraft:desert", "minecraft:the_void"]
    );
}

/// Chunks that master 0cffec7d4 wrote, before the upstream lighting engine (#247): a full chunk
/// and a `features` chunk in the Anvil NBT shape, and the full chunk in pump version 1. Each one
/// holds the blocks, light and plugin data of `before_lighting_chunk`; the Anvil ones also hold
/// its post-processing marks.
mod saved_before_the_lighting_engine {
    use super::*;
    use crate::chunk::{ChunkData, post_processing::PostProcessing};
    use pumpkin_data::chunk::ChunkStatus;
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2};

    const FULL_NBT: &[u8] = include_bytes!("../../../../../assets/tests/chunks_0cffec7d4/full.nbt");
    const FEATURES_NBT: &[u8] =
        include_bytes!("../../../../../assets/tests/chunks_0cffec7d4/features.nbt");
    const FULL_PUMP: &[u8] =
        include_bytes!("../../../../../assets/tests/chunks_0cffec7d4/full.pump");

    const POS: Vector2<i32> = Vector2::new(3, -2);

    /// The construction of the fixture writer that ran on master.
    fn before_lighting_chunk() -> ChunkData {
        let chunk = ChunkData::empty(3, -2);
        chunk.set_block_absolute_y(1, 60, 2, Block::STONE.default_state.id);
        chunk.set_block_absolute_y(1, 61, 2, Block::OAK_FENCE.default_state.id);
        chunk.set_block_absolute_y(7, -50, 9, Block::GLOWSTONE.default_state.id);
        {
            let mut marks = chunk.post_processing.lock().unwrap();
            marks.mark((61 >> 4) + 4, 24, PostProcessing::pack(1, 61, 2));
            marks.mark((-50 >> 4) + 4, 24, PostProcessing::pack(7, -50, 9));
        };
        {
            let count = chunk.section.count;
            let mut light = chunk.light_engine.lock().unwrap();
            light.sky_light = (0..count)
                .map(|index| match index {
                    0..=3 => LightContainer::Empty(0),
                    4 => {
                        let mut container = LightContainer::new_filled(0);
                        for x in 0..16 {
                            for y in 0..16 {
                                for z in 0..16 {
                                    container.set(x, y, z, ((x + y + z) % 16) as u8);
                                }
                            }
                        }
                        container
                    }
                    5 => LightContainer::new_filled(9),
                    _ => LightContainer::Empty(15),
                })
                .collect();
            light.block_light = (0..count)
                .map(|index| {
                    if index == 0 {
                        let mut container = LightContainer::new_filled(0);
                        container.set(7, 14, 9, 15);
                        container.set(7, 13, 9, 14);
                        container
                    } else {
                        LightContainer::Empty(0)
                    }
                })
                .collect();
        };
        chunk
    }

    fn light_levels(chunk: &ChunkData) -> (Vec<u8>, Vec<u8>) {
        let light = chunk.light_engine.lock().unwrap();
        let levels = |containers: &[LightContainer]| {
            let mut out = Vec::new();
            for container in containers {
                for x in 0..16 {
                    for y in 0..16 {
                        for z in 0..16 {
                            out.push(container.get(x, y, z));
                        }
                    }
                }
            }
            out
        };
        (levels(&light.sky_light), levels(&light.block_light))
    }

    fn marks(chunk: &ChunkData) -> Vec<BlockPos> {
        let mut marks: Vec<_> = chunk
            .post_processing
            .lock()
            .unwrap()
            .positions(chunk.x, chunk.z, chunk.section.min_y >> 4)
            .collect();
        marks.sort_by_key(|pos| (pos.0.x, pos.0.y, pos.0.z));
        marks
    }

    fn plugin_counter(chunk: &ChunkData) -> Option<i32> {
        chunk
            .custom_data
            .lock()
            .unwrap()
            .get_compound("ironpumpkin_fixture")
            .and_then(|plugin| plugin.get_int("counter"))
    }

    /// The stored sky sections (up to the top full array) and all block light. The pump version 1
    /// writer stored no uniform section, and the sections above the top array read back as 0,
    /// on master as after the merge: only the Anvil reader restores open sky.
    fn stored_light_levels(chunk: &ChunkData) -> (Vec<u8>, Vec<u8>) {
        let (mut sky, block) = light_levels(chunk);
        sky.truncate(6 * 4096);
        (sky, block)
    }

    /// `anvil`: the chunk came through the Anvil NBT shape, which keeps the post-processing marks
    /// and restores open sky.
    fn assert_same_content(chunk: &ChunkData, expected: &ChunkData, anvil: bool) {
        for (x, y, z, block) in [
            (1, 60, 2, &Block::STONE),
            (1, 61, 2, &Block::OAK_FENCE),
            (7, -50, 9, &Block::GLOWSTONE),
        ] {
            assert_eq!(
                chunk.section.get_block_absolute_y(x, y, z),
                Some(block.default_state.id)
            );
        }
        assert!(
            chunk
                .light_populated
                .load(std::sync::atomic::Ordering::Relaxed)
        );
        assert_eq!(plugin_counter(chunk), Some(7));
        if anvil {
            assert_eq!(light_levels(chunk), light_levels(expected));
            assert_eq!(marks(chunk), marks(expected));
            assert_eq!(
                marks(chunk),
                [BlockPos::new(49, 61, -30), BlockPos::new(55, -50, -23)]
            );
        } else {
            assert_eq!(stored_light_levels(chunk), stored_light_levels(expected));
        }
    }

    /// A panic of a decoder is caught, but its chunk stays refused.
    #[test]
    fn broken_chunk_bytes_never_panic_the_decoder() {
        let mut state = 0x1234_5679u64;
        let mut below = |end: usize| {
            state ^= state << 13;
            state ^= state >> 7;
            state ^= state << 17;
            (state >> 16) as usize % end
        };
        for source in [FULL_NBT, FULL_PUMP] {
            for _ in 0..1500 {
                let mut bytes = source.to_vec();
                for _ in 0..=below(3) {
                    let at = below(bytes.len());
                    match below(4) {
                        0 => bytes[at] = below(256) as u8,
                        1 => bytes[at] = 0xFF,
                        2 => bytes[at] ^= 1 << below(8),
                        _ => bytes.truncate(at.max(32)),
                    }
                }
                let _ = ChunkData::from_bytes(&bytes.into(), POS);
            }
        }
    }

    #[test]
    fn a_full_chunk_keeps_its_blocks_marks_light_and_plugin_data() {
        let expected = before_lighting_chunk();
        let chunk = ChunkData::internal_from_bytes(FULL_NBT, POS).unwrap();
        assert_eq!(chunk.status, ChunkStatus::Full);
        assert_same_content(&chunk, &expected, true);

        // Saved again by this build, and read back.
        let bytes = chunk.internal_to_bytes().unwrap();
        let resaved = ChunkData::internal_from_bytes(&bytes, POS).unwrap();
        assert_same_content(&resaved, &expected, true);
    }

    #[test]
    fn a_pump_version_1_chunk_keeps_its_blocks_light_and_plugin_data() {
        assert_eq!(FULL_PUMP[4], 1, "the fixture is a pump version 1 chunk");
        let expected = before_lighting_chunk();
        let chunk = ChunkData::internal_from_bytes(FULL_PUMP, POS).unwrap();
        // The pump format stores no post-processing marks, before and after the merge.
        assert_same_content(&chunk, &expected, false);

        let bytes = chunk.internal_to_pump_bytes().expect("pump bytes");
        assert_eq!(bytes[4], PUMP_CHUNK_VERSION);
        let resaved = ChunkData::internal_from_bytes(&bytes, POS).unwrap();
        assert_same_content(&resaved, &expected, false);
    }

    #[test]
    fn a_features_chunk_resumes_as_a_proto_chunk_with_its_marks() {
        use crate::chunk_system::Chunk;
        use crate::generation::generator::GeneratorInit;
        use pumpkin_config::lighting::LightingEngineConfig;
        use pumpkin_data::dimension::Dimension;

        let expected = before_lighting_chunk();
        let chunk = ChunkData::internal_from_bytes(FEATURES_NBT, POS).unwrap();
        assert_eq!(chunk.status, ChunkStatus::Features);
        assert_same_content(&chunk, &expected, true);

        let world_gen = crate::generation::generator::WorldGenerator::Noise(std::sync::Arc::new(
            crate::generation::generator::VanillaGenerator::new(
                pumpkin_util::world_seed::Seed(42),
                Dimension::OVERWORLD,
            ),
        ));
        let proto = crate::ProtoChunk::from_chunk_data(&chunk, &world_gen);
        assert_eq!(
            proto.post_processing,
            *chunk.post_processing.lock().unwrap()
        );

        let mut resumed = Chunk::Proto(Box::new(proto));
        resumed.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
        let Chunk::Level(full) = resumed else {
            unreachable!()
        };
        assert_eq!(marks(&full), marks(&expected));
        assert_eq!(plugin_counter(&full), Some(7));

        let bytes = full.internal_to_bytes().unwrap();
        let resaved = ChunkData::internal_from_bytes(&bytes, POS).unwrap();
        assert_eq!(marks(&resaved), marks(&expected));
        assert_eq!(plugin_counter(&resaved), Some(7));
    }
}

fn saved_tick(x: i32, delay: i32, priority: i32, block: &str) -> NbtTag {
    let mut tick = NbtCompound::new();
    tick.put_int("x", x);
    tick.put_int("y", 64);
    tick.put_int("z", 0);
    tick.put_int("t", delay);
    tick.put_int("p", priority);
    tick.put_string("i", block.to_string());
    NbtTag::Compound(tick)
}

fn chunk_with_block_ticks(block_ticks: Vec<NbtTag>) -> ChunkData {
    let mut nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
    nbt.root_tag.put("block_ticks", NbtTag::List(block_ticks));
    ChunkData::from_bytes(&nbt.write().unwrap(), Vector2::new(0, 0)).expect("chunk parses")
}

/// Vanilla `SavedTick.unpack` triggers a saved tick at `gameTime + delay`, and the delay of an
/// overdue tick is negative (`ScheduledTick.toSavedTick`). So a tick saved with `t = -3` runs on
/// the next step, before a tick of a higher priority that triggers later (`DRAIN_ORDER`).
#[test]
fn a_saved_tick_with_a_negative_delay_runs_on_the_next_step() {
    const LAMP: &str = "minecraft:redstone_lamp";
    let chunk = chunk_with_block_ticks(vec![
        saved_tick(1, -3, TickPriority::Low as i32, LAMP),
        saved_tick(2, 1, TickPriority::ExtremelyHigh as i32, LAMP),
        saved_tick(3, -1, TickPriority::Normal as i32, LAMP),
    ]);

    let mut due = Vec::new();
    chunk.block_ticks.due_head(1);
    chunk.block_ticks.drain_due(1, None, &mut due);
    let order: Vec<_> = due.iter().map(|tick| tick.position.0.x).collect();
    assert_eq!(order, [1, 3, 2]);
}

/// A chunk keeps the negative delay of an overdue tick in both formats.
#[test]
fn an_overdue_tick_survives_both_chunk_formats() {
    const LAMP: &str = "minecraft:redstone_lamp";
    let delays = |chunk: &ChunkData| -> Vec<i32> {
        chunk.block_ticks.to_vec().iter().map(|t| t.delay).collect()
    };
    let chunk = chunk_with_block_ticks(vec![saved_tick(1, -3, 0, LAMP), saved_tick(2, 4, 0, LAMP)]);
    assert_eq!(delays(&chunk), [-3, 4]);

    let anvil = ChunkData::from_bytes(&chunk.to_bytes().unwrap(), Vector2::new(0, 0)).unwrap();
    assert_eq!(delays(&anvil), [-3, 4]);

    let pump = ChunkData::internal_from_pump_bytes(
        &chunk.internal_to_pump_bytes().expect("pump bytes"),
        Vector2::new(0, 0),
    )
    .unwrap();
    assert_eq!(delays(&pump), [-3, 4]);
    let mut due = Vec::new();
    pump.block_ticks.due_head(1);
    pump.block_ticks.drain_due(1, None, &mut due);
    assert_eq!(due.len(), 1);
    assert_eq!(due[0].position.0.x, 1);
}

/// Pump chunks written with the ids of 26.3 (data version 5023). The ids below are the 26.3 ids
/// of `blocks.json`, `fluids.json` and `biome.rs` at fork master 1cfedd03a.
mod pump_chunks_of_26_3 {
    use super::*;
    use crate::block::state_nbt::block_state_to_nbt;
    use crate::chunk::ChunkData;
    use bytes::BufMut;
    use pumpkin_util::math::vector2::Vector2;

    const DATA_VERSION_26_3: i32 = 5023;
    /// The block state count of 26.3: a higher id was a custom state.
    const STATE_COUNT_26_3: u16 = 35_723;
    const STONE_BRICKS: u16 = 9488;
    const JUKEBOX_WITH_RECORD: u16 = 8633;
    const JUKEBOX_WITHOUT_RECORD: u16 = 8634;
    const FIRST_REDSTONE_WIRE: u16 = 5567;
    const STONE_BRICKS_BLOCK: u16 = 376;
    const FLOWING_WATER: u16 = 1;
    const FLOWING_LAVA: u16 = 3;
    const LAVA: u16 = 4;
    const BADLANDS_BIOME: u8 = 0;
    const WARM_OCEAN_BIOME: u8 = 60;
    const WOODED_BADLANDS_BIOME: u8 = 66;

    const fn cell(x: usize, y: usize, z: usize) -> usize {
        (y * 16 + z) * 16 + x
    }

    fn indexed_blocks(palette: &[u16], cells: &[(usize, u8)]) -> Vec<u8> {
        let mut indices = vec![0u8; 4096];
        for &(cell, index) in cells {
            indices[cell] = index;
        }
        let mut out = vec![1];
        out.put_u16(palette.len() as u16);
        for (index, &id) in palette.iter().enumerate() {
            let count = indices.iter().filter(|&&i| usize::from(i) == index).count();
            out.put_u16(id);
            out.put_u16(count as u16);
        }
        out.extend_from_slice(&indices);
        out
    }

    fn pump_chunk(
        sections: &[(Vec<u8>, Vec<u8>)],
        block_ticks: &[(i32, u16)],
        fluid_ticks: &[(i32, u16)],
    ) -> Vec<u8> {
        let mut out = b"PCHK".to_vec();
        out.put_u8(2);
        out.put_i32(DATA_VERSION_26_3);
        out.put_i32(0);
        out.put_i32(0);
        out.put_i32(-64);
        out.put_u8(9); // Full status.
        out.put_u8(0); // No heightmaps.
        out.put_u64(0);
        out.put_u16(sections.len() as u16);
        for (blocks, biomes) in sections {
            out.extend_from_slice(blocks);
            out.extend_from_slice(biomes);
            out.put_u8(0); // No light.
        }
        for ticks in [block_ticks, fluid_ticks] {
            out.put_u32(ticks.len() as u32);
            for &(x, raw_id) in ticks {
                out.put_i32(x);
                out.put_i32(-64);
                out.put_i32(0);
                out.put_u8(2);
                out.put_i8(0);
                out.put_u16(raw_id);
            }
        }
        out.put_u32(0); // No block entities.
        out
    }

    fn properties(state: BlockStateId) -> Vec<(String, String)> {
        let nbt = block_state_to_nbt(state);
        let mut properties: Vec<_> = nbt
            .get_compound("properties")
            .map(|properties| {
                properties
                    .child_tags
                    .iter()
                    .map(|(key, value)| {
                        (key.to_string(), value.extract_string().unwrap().to_string())
                    })
                    .collect()
            })
            .unwrap_or_default();
        properties.sort();
        properties
    }

    /// Three sections, one per palette mode, with stone bricks, jukeboxes, an unknown custom state,
    /// an id past the registry, a bad palette index and redstone wire; ticks of stone bricks, of the
    /// flowing fluids and of unknown ids.
    fn pump_chunk_with_26_3_ids() -> Vec<u8> {
        let first_custom_state = STATE_COUNT_26_3 + 5;
        let indexed = indexed_blocks(
            &[
                0,
                STONE_BRICKS,
                JUKEBOX_WITH_RECORD,
                JUKEBOX_WITHOUT_RECORD,
                first_custom_state,
                u16::MAX,
            ],
            &[
                (cell(0, 0, 0), 1),
                (cell(1, 0, 0), 2),
                (cell(2, 0, 0), 3),
                (cell(3, 0, 0), 4),
                (cell(4, 0, 0), 5),
                (cell(5, 0, 0), 200),
            ],
        );
        // Two entries, each an id and a count, then the 64 ids of the section.
        let mut mixed_biomes = vec![1, 2, WARM_OCEAN_BIOME, 0, 1, 200, 0, 63];
        let mut biome_cube = [200u8; 64];
        biome_cube[0] = WARM_OCEAN_BIOME;
        mixed_biomes.extend_from_slice(&biome_cube);

        let homogeneous = [0, (STONE_BRICKS >> 8) as u8, STONE_BRICKS as u8].to_vec();

        let mut dense = vec![2];
        for index in 0..4096u16 {
            let id = match index {
                0 => STONE_BRICKS,
                1 => first_custom_state,
                _ => FIRST_REDSTONE_WIRE + index % 1296,
            };
            dense.put_u16(id);
        }

        pump_chunk(
            &[
                (indexed, mixed_biomes),
                (homogeneous, vec![0, WOODED_BADLANDS_BIOME]),
                (dense, vec![0, BADLANDS_BIOME]),
            ],
            &[(1, STONE_BRICKS_BLOCK), (2, 40_000)],
            &[(1, FLOWING_WATER), (2, FLOWING_LAVA), (3, LAVA), (4, 9)],
        )
    }

    /// The reader maps each 26.3 id to the 26.4 id of the same name. In 26.4 the state id 9488 is
    /// an acacia trapdoor and the block id 376 a pale oak trapdoor; in 26.3 both were stone bricks.
    #[test]
    fn a_26_3_pump_chunk_reads_its_blocks_biomes_and_ticks_by_name() {
        assert_eq!(
            BlockStateId::new(BlockStateId::COUNT + 5),
            None,
            "the test needs a registry without custom states"
        );
        let bytes = pump_chunk_with_26_3_ids();
        let chunk = ChunkData::internal_from_pump_bytes(&bytes, Vector2::new(0, 0)).unwrap();

        let block = |x, y, z| chunk.section.get_block_absolute_y(x, y, z).unwrap();
        assert_eq!(block(0, -64, 0), Block::STONE_BRICKS.default_state.id);
        // Vanilla 26.4 `StateDefinition.appendPropertyCodec`: a property the saved state lacks
        // takes its default value, so a 26.3 jukebox gets `playlist_mode=false`.
        for (x, has_record) in [(1, "true"), (2, "false")] {
            assert_eq!(Block::from_state_id(block(x, -64, 0)), &Block::JUKEBOX);
            assert_eq!(
                properties(block(x, -64, 0)),
                [
                    ("has_record".to_string(), has_record.to_string()),
                    ("playlist_mode".to_string(), "false".to_string()),
                ]
            );
        }
        // An unknown custom state, an id past the registry and a bad palette index load as air.
        for x in 3..=6 {
            assert_eq!(block(x, -64, 0), BlockStateId::AIR, "x = {x}");
        }
        for (x, y, z) in [(0, -48, 0), (15, -33, 15)] {
            assert_eq!(block(x, y, z), Block::STONE_BRICKS.default_state.id);
        }
        assert_eq!(block(0, -32, 0), Block::STONE_BRICKS.default_state.id);
        assert_eq!(block(1, -32, 0), BlockStateId::AIR);
        for index in 2..4096u16 {
            let (x, y, z) = (index % 16, index / 256, index / 16 % 16);
            let state = block(usize::from(x), -32 + i32::from(y), usize::from(z));
            assert_eq!(state.as_u16(), FIRST_REDSTONE_WIRE + index % 1296);
        }

        let biome = |x, y, z| chunk.section.get_rough_biome_absolute_y(x, y, z).unwrap();
        assert_eq!(biome(0, -64, 0), Biome::WARM_OCEAN.id);
        // 26.3 had no runtime biome, so an id past its table loads as plains.
        assert_eq!(biome(4, -64, 0), Biome::PLAINS.id);
        assert_eq!(biome(0, -48, 0), Biome::WOODED_BADLANDS.id);
        assert_eq!(biome(0, -32, 0), Biome::BADLANDS.id);

        let block_ticks: Vec<_> = chunk
            .block_ticks
            .to_vec()
            .iter()
            .map(|tick| (tick.position.0.x, tick.value.name))
            .collect();
        assert_eq!(block_ticks, [(1, "stone_bricks")]);
        // Vanilla 26.4 `DataFixers` schema 5123, `FluidRenameFix`: the flowing fluids are gone.
        let mut fluid_ticks: Vec<_> = chunk
            .fluid_ticks
            .to_vec()
            .iter()
            .map(|tick| (tick.position.0.x, tick.value.name))
            .collect();
        fluid_ticks.sort_unstable();
        assert_eq!(fluid_ticks, [(1, "water"), (2, "lava"), (3, "lava")]);

        let saved = chunk.internal_to_pump_bytes().expect("pump bytes");
        assert_eq!(
            i32::from_be_bytes(saved[5..9].try_into().unwrap()),
            WORLD_DATA_VERSION
        );
        let reloaded = ChunkData::internal_from_pump_bytes(&saved, Vector2::new(0, 0)).unwrap();
        for y in -64..-16 {
            for z in 0..16 {
                for x in 0..16 {
                    assert_eq!(
                        reloaded.section.get_block_absolute_y(x, y, z),
                        chunk.section.get_block_absolute_y(x, y, z)
                    );
                }
            }
        }
        assert_eq!(
            reloaded.section.get_rough_biome_absolute_y(0, -64, 0),
            Some(Biome::WARM_OCEAN.id)
        );
    }

    /// Chunk (0, 0) of one world that a 26.3 build of fork master generated in Anvil format, after
    /// a `setblock` of two jukeboxes, stone bricks, stairs and a sign at y = 120, and then
    /// converted with `--convert-world pump`: the same chunk in both formats.
    #[test]
    fn a_26_3_pump_chunk_of_a_real_world_matches_its_anvil_chunk() {
        const ANVIL: &[u8] =
            include_bytes!("../../../../../assets/tests/chunks_26_3/chunk_0_0.nbt.zst");
        const PUMP: &[u8] =
            include_bytes!("../../../../../assets/tests/chunks_26_3/chunk_0_0.pump.zst");
        let unpack = |bytes| zrip::decompress_with_limit(bytes, 1 << 20).unwrap();
        let pump_bytes = unpack(PUMP);
        assert_eq!(&pump_bytes[..5], b"PCHK\x02");
        assert_eq!(
            i32::from_be_bytes(pump_bytes[5..9].try_into().unwrap()),
            DATA_VERSION_26_3
        );
        let pos = Vector2::new(0, 0);
        let anvil = ChunkData::internal_from_bytes(&unpack(ANVIL), pos).unwrap();
        let pump = ChunkData::internal_from_bytes(&pump_bytes, pos).unwrap();

        assert_eq!(pump.status, anvil.status);
        // `ClearLevelChunkHeightmapsFix` (5138) runs on both.
        for chunk in [&pump, &anvil] {
            let heightmaps = chunk.heightmap.lock().unwrap();
            assert!(heightmaps.world_surface.is_none());
            assert!(heightmaps.motion_blocking.is_none());
            assert!(heightmaps.motion_blocking_no_leaves.is_none());
        }
        let min_y = anvil.section.min_y;
        for y in min_y..min_y + anvil.section.count as i32 * 16 {
            for z in 0..16 {
                for x in 0..16 {
                    assert_eq!(
                        pump.section.get_block_absolute_y(x, y, z),
                        anvil.section.get_block_absolute_y(x, y, z),
                        "block at {x} {y} {z}"
                    );
                    assert_eq!(
                        pump.section.get_rough_biome_absolute_y(x, y, z),
                        anvil.section.get_rough_biome_absolute_y(x, y, z),
                        "biome at {x} {y} {z}"
                    );
                }
            }
        }
        let block = |x, z| pump.section.get_block_absolute_y(x, 120, z).unwrap();
        assert_eq!(block(3, 1), Block::STONE_BRICKS.default_state.id);
        assert_eq!(
            properties(block(1, 1)),
            [
                ("has_record".to_string(), "true".to_string()),
                ("playlist_mode".to_string(), "false".to_string()),
            ]
        );
        assert_eq!(Block::from_state_id(block(8, 1)), &Block::OAK_SIGN);

        let ticks = |chunk: &ChunkData| {
            let mut ticks: Vec<_> = chunk
                .block_ticks
                .to_vec()
                .iter()
                .map(|t| (t.position, t.value.name, t.priority as i8))
                .chain(
                    chunk
                        .fluid_ticks
                        .to_vec()
                        .iter()
                        .map(|t| (t.position, t.value.name, t.priority as i8)),
                )
                .collect();
            ticks.sort_unstable_by_key(|t| (t.0.0.x, t.0.0.y, t.0.0.z, t.1));
            ticks
        };
        assert_eq!(ticks(&pump), ticks(&anvil));
        assert_eq!(
            *pump.pending_block_entities.lock().unwrap(),
            *anvil.pending_block_entities.lock().unwrap()
        );
        let light = |chunk: &ChunkData| {
            let light = chunk.light_engine.lock().unwrap();
            let mut levels = Vec::new();
            for container in light.sky_light.iter().chain(light.block_light.iter()) {
                for x in 0..16 {
                    for y in 0..16 {
                        for z in 0..16 {
                            levels.push(container.get(x, y, z));
                        }
                    }
                }
            }
            levels
        };
        assert_eq!(light(&pump), light(&anvil));
    }

    /// The startup upgrade runs before the mods register their blocks, so a state id past the
    /// generated ones can still get its block. Written back now, it would stay air.
    #[test]
    fn an_upgrade_before_the_content_freeze_refuses_an_unregistered_state() {
        let pos = Vector2::new(0, 0);
        assert!(matches!(
            ChunkData::upgrade_pump_chunk_bytes(&pump_chunk_with_26_3_ids(), pos),
            Err(ChunkParsingError::UnregisteredBlock(_))
        ));
        assert!(matches!(
            ChunkData::from_bytes_to_rewrite(&pump_chunk_with_26_3_ids(), pos),
            Err(ChunkParsingError::UnregisteredBlock(_))
        ));

        let bytes = pump_chunk(
            &[(vec![0, 0x25, 0x10], vec![0, WARM_OCEAN_BIOME])],
            &[(1, STONE_BRICKS_BLOCK)],
            &[(1, FLOWING_WATER)],
        );
        assert_eq!(STONE_BRICKS, 0x2510);
        let upgraded = ChunkData::upgrade_pump_chunk_bytes(&bytes, pos).unwrap();
        assert_eq!(upgraded[4], PUMP_CHUNK_VERSION);
        let chunk = ChunkData::internal_from_pump_bytes(&upgraded, pos).unwrap();
        assert_eq!(
            chunk.section.get_block_absolute_y(0, -64, 0),
            Some(Block::STONE_BRICKS.default_state.id)
        );
        assert_eq!(
            chunk.section.get_rough_biome_absolute_y(0, -64, 0),
            Some(Biome::WARM_OCEAN.id)
        );
        assert_eq!(chunk.block_ticks.to_vec()[0].value, &Block::STONE_BRICKS);
        assert_eq!(chunk.fluid_ticks.to_vec()[0].value.name, "water");
    }

    /// A data version without id tables is refused, so the chunk stays untouched on disk.
    #[test]
    fn a_pump_chunk_of_an_unknown_data_version_is_refused() {
        let mut bytes = pump_chunk(&[(vec![0, 0, 0], vec![0, BADLANDS_BIOME])], &[], &[]);
        assert!(ChunkData::internal_from_pump_bytes(&bytes, Vector2::new(0, 0)).is_ok());
        for data_version in [
            4902,
            DATA_VERSION_26_3 + 1,
            WORLD_DATA_VERSION - 1,
            WORLD_DATA_VERSION + 1,
        ] {
            bytes[5..9].copy_from_slice(&data_version.to_be_bytes());
            assert!(matches!(
                ChunkData::internal_from_pump_bytes(&bytes, Vector2::new(0, 0)),
                Err(ChunkParsingError::UnsupportedDataVersion(version)) if version == data_version
            ));
        }
    }
}

/// The chunk layout of vanilla 26.4: `SerializableChunkData.write` and `parse`.
mod layout_26_4 {
    use super::*;
    use crate::biome::hash_seed;
    use crate::chunk::ChunkData;
    use pumpkin_data::chunk::ChunkStatus;
    use pumpkin_util::math::vector2::Vector2;
    use std::sync::atomic::Ordering;

    /// Chunk -3,0 of a world with seed 270 that a vanilla 26.4.1 server generated and saved, with
    /// section `Y=4` only: flower forest and stony shore.
    const VANILLA_CHUNK: &[u8] =
        include_bytes!("../../../../../assets/tests/vanilla_26_4_chunk.nbt");
    const VANILLA_POS: Vector2<i32> = Vector2::new(-3, 0);
    const POS: Vector2<i32> = Vector2::new(0, 0);

    fn read_root(bytes: &[u8]) -> NbtCompound {
        let mut cursor = std::io::Cursor::new(bytes);
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(
            pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
        );
        pumpkin_nbt::Nbt::read(&mut reader).unwrap().root_tag
    }

    fn section(root: &NbtCompound, y: i8) -> &NbtCompound {
        root.get_list("sections")
            .unwrap()
            .iter()
            .filter_map(NbtTag::extract_compound)
            .find(|section| section.get_byte("Y") == Some(y))
            .unwrap()
    }

    /// The names in the palette of a biome container and the length of its `data`.
    fn container<'a>(section: &'a NbtCompound, key: &str) -> Option<(Vec<&'a str>, usize)> {
        let container = section.get_compound(key)?;
        Some((
            container
                .get_list("palette")?
                .iter()
                .filter_map(NbtTag::extract_string)
                .collect(),
            container.get_long_array("data").map_or(0, <[i64]>::len),
        ))
    }

    fn noise_biomes(chunk: &ChunkData, section: usize) -> Vec<u8> {
        let sections = chunk.section.biome_sections.read().unwrap();
        (0..64)
            .map(|cell| sections[section].get(cell % 4, cell / 16, cell / 4 % 4))
            .collect()
    }

    fn block_biomes(chunk: &ChunkData, section: usize) -> Option<Vec<u8>> {
        let sections = chunk.section.block_biomes.read().unwrap();
        let section = &sections.as_ref()?[section];
        Some(
            (0..4096)
                .map(|block| section.get(block % 16, block / 256, block / 16 % 16))
                .collect(),
        )
    }

    /// `chunk_with_biome_palette` with its section in the 26.4 names of a root with `status`.
    fn chunk_with(status: &str, block: bool) -> NbtCompound {
        let mut root = chunk_with_biome_palette().root_tag;
        root.put_string("status", status.to_string());
        let Some(NbtTag::List(sections)) = root.child_tags.get_mut("sections") else {
            unreachable!()
        };
        let NbtTag::Compound(section) = &mut sections[0] else {
            unreachable!()
        };
        let Some(NbtTag::Compound(mut biomes)) = section.child_tags.remove("biomes") else {
            unreachable!()
        };
        if block {
            // 4096 blocks with 2 bits each: every block has the palette entry of its cell.
            let mut data = [0i64; 128];
            for index in 0..4096usize {
                let (x, y, z) = (index % 16 / 4, index / 256 / 4, index / 16 % 16 / 4);
                let entry = ((y * 16 + z * 4 + x) % 3) as i64;
                data[index / 32] |= entry << (2 * (index % 32));
            }
            biomes.put("data", NbtTag::LongArray(data.to_vec()));
            section.put_compound("biomes", biomes);
        } else {
            section.put_compound("noise_biomes", biomes);
        }
        root
    }

    fn parse(root: NbtCompound) -> ChunkData {
        let bytes = pumpkin_nbt::Nbt::new(String::new(), root).write().unwrap();
        ChunkData::internal_from_bytes(&bytes, POS).unwrap()
    }

    /// The noise biomes that `chunk_with_biome_palette` stores.
    fn pattern() -> Vec<u8> {
        let palette = [Biome::PLAINS.id, Biome::DESERT.id, Biome::THE_VOID.id];
        (0..64).map(|cell| palette[cell % 3]).collect()
    }

    /// A full vanilla chunk has the biome of every block in `biomes`. The chunk keeps them, and the
    /// middle block of each cell gives the noise biome (`BiomeManager.getBiome`).
    #[test]
    fn a_full_chunk_reads_its_block_biomes() {
        let chunk = parse(chunk_with("minecraft:full", true));
        assert_eq!(chunk.status, ChunkStatus::Full);
        assert_eq!(noise_biomes(&chunk, 0), pattern());
        let blocks = block_biomes(&chunk, 0).expect("the block biomes are kept");
        for (index, biome) in blocks.into_iter().enumerate() {
            let cell = index / 256 / 4 * 16 + index / 16 % 16 / 4 * 4 + index % 16 / 4;
            assert_eq!(biome, pattern()[cell]);
        }
        assert!(!chunk.dirty.load(Ordering::Relaxed));
    }

    /// `parse` generates a chunk without `status` again, `write` stores `biomes` at block
    /// resolution, and a full chunk has no `noise_biomes`.
    #[test]
    fn a_full_chunk_is_written_in_the_vanilla_layout() {
        let chunk = parse(chunk_with("minecraft:noise_biomes", false));
        let chunk = ChunkData {
            status: ChunkStatus::Full,
            ..chunk
        };
        chunk.ensure_block_biomes(|_| None, 0);
        let root = read_root(&chunk.internal_to_bytes().unwrap());
        assert_eq!(root.get_string("status"), Some("minecraft:full"));
        assert!(!root.has("Status"));
        assert!(!root.has("retrogen"));
        let written = section(&root, -4);
        assert!(!written.has("noise_biomes"));
        let (mut palette, longs) = container(written, "biomes").unwrap();
        palette.sort_unstable();
        assert_eq!(
            palette,
            ["minecraft:desert", "minecraft:plains", "minecraft:the_void"]
        );
        // 3 biomes use 2 bits (`Strategy.createForBiomes`).
        assert_eq!(longs, 4096 * 2 / 64);

        let reloaded =
            ChunkData::internal_from_bytes(&chunk.internal_to_bytes().unwrap(), POS).unwrap();
        assert_eq!(noise_biomes(&reloaded, 0), pattern());
        assert_eq!(block_biomes(&reloaded, 0), block_biomes(&chunk, 0));
    }

    /// Without its block biomes a chunk is written as vanilla `MoveNoiseBiomesFix` leaves it, and
    /// reads back with its real status.
    #[test]
    fn a_chunk_without_block_biomes_asks_vanilla_to_compute_them() {
        for status in [
            ChunkStatus::Biomes,
            ChunkStatus::Features,
            ChunkStatus::Full,
        ] {
            let chunk = ChunkData {
                status,
                ..parse(chunk_with("minecraft:noise_biomes", false))
            };
            let bytes = chunk.internal_to_bytes().unwrap();
            let root = read_root(&bytes);
            assert_eq!(root.get_string("status"), Some("minecraft:noise_biomes"));
            let retrogen = root.get_compound("retrogen").unwrap();
            assert_eq!(
                retrogen.get_string("target_status"),
                Some(chunk_status_name(status))
            );
            let rerun: Vec<_> = retrogen
                .get_list("statuses_to_rerun")
                .unwrap()
                .iter()
                .filter_map(NbtTag::extract_string)
                .collect();
            assert_eq!(rerun, ["minecraft:biomes"]);
            let written = section(&root, -4);
            assert!(!written.has("biomes"));
            // 64 cells with 2 bits each.
            assert_eq!(container(written, "noise_biomes").unwrap().1, 2);

            let reloaded = ChunkData::internal_from_bytes(&bytes, POS).unwrap();
            assert_eq!(reloaded.status, status);
            assert_eq!(noise_biomes(&reloaded, 0), pattern());
            assert_eq!(block_biomes(&reloaded, 0), None);
            assert!(!reloaded.preserved_tags.lock().unwrap().has("retrogen"));
        }
    }

    /// Vanilla computes the noise biomes after the structures, this server before them.
    #[test]
    fn a_chunk_before_the_noise_biomes_starts_again() {
        for (status, read) in [
            ("minecraft:empty", ChunkStatus::Empty),
            ("minecraft:structure_starts", ChunkStatus::Empty),
            ("minecraft:structure_references", ChunkStatus::Empty),
            ("minecraft:noise_biomes", ChunkStatus::NoiseBiomes),
        ] {
            let chunk = parse(chunk_with(status, false));
            assert_eq!(chunk.status, read, "{status}");
            let root = read_root(&chunk.internal_to_bytes().unwrap());
            assert_eq!(root.get_string("status"), Some(chunk_status_name(read)));
            assert!(!root.has("retrogen"));
        }
    }

    /// A vanilla proto chunk has both containers, and the noise biomes are the exact ones.
    #[test]
    fn a_proto_chunk_reads_its_noise_biomes() {
        let mut root = chunk_with("minecraft:features", false);
        let Some(NbtTag::List(sections)) = root.child_tags.get_mut("sections") else {
            unreachable!()
        };
        let NbtTag::Compound(section) = &mut sections[0] else {
            unreachable!()
        };
        let mut biomes = NbtCompound::new();
        biomes.put_list("palette", vec![NbtTag::String("minecraft:ocean".into())]);
        section.put_compound("biomes", biomes);
        let chunk = parse(root);
        assert_eq!(chunk.status, ChunkStatus::Features);
        assert_eq!(noise_biomes(&chunk, 0), pattern());
        assert_eq!(block_biomes(&chunk, 0), Some(vec![Biome::OCEAN.id; 4096]));
    }

    /// A saved chunk that generation resumes, for example to light it, keeps the biomes that
    /// `/fillbiome` set for single blocks. The noise biomes do not have them.
    #[test]
    fn a_resumed_chunk_keeps_its_block_biomes() {
        use crate::chunk_system::Chunk;
        use crate::generation::generator::{GeneratorInit, VanillaGenerator, WorldGenerator};
        use pumpkin_config::lighting::LightingEngineConfig;
        use pumpkin_data::dimension::Dimension;

        let saved = parse(chunk_with("minecraft:light", true));
        saved
            .section
            .fill_block_biomes(1..=1, -64..=-64, 1..=1, Biome::OCEAN.id, |_| true);
        let blocks = block_biomes(&saved, 0).expect("a chunk after the features has them");
        assert_eq!(noise_biomes(&saved, 0), pattern());

        let seed = pumpkin_util::world_seed::Seed(270);
        let generator = VanillaGenerator::new(seed, Dimension::OVERWORLD);
        let generator = WorldGenerator::Noise(std::sync::Arc::new(generator));
        let proto = crate::ProtoChunk::from_chunk_data(&saved, &generator);
        let mut resumed = Chunk::Proto(Box::new(proto));
        resumed.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::Default);
        let Chunk::Level(resumed) = resumed else {
            unreachable!()
        };
        assert_eq!(block_biomes(&resumed, 0), Some(blocks));
    }

    /// Chunks of older builds: `Status`, and 4x4x4 biomes under `biomes`. Vanilla cannot read them,
    /// so a loaded one is saved again.
    #[test]
    fn a_chunk_of_an_older_build_keeps_its_biomes() {
        let mut root = chunk_with_biome_palette().root_tag;
        root.child_tags.remove("status");
        root.put_string("Status", "minecraft:full".to_string());
        let chunk = parse(root);
        assert_eq!(chunk.status, ChunkStatus::Full);
        assert_eq!(noise_biomes(&chunk, 0), pattern());
        assert_eq!(block_biomes(&chunk, 0), None);
        assert!(chunk.dirty.load(Ordering::Relaxed));

        chunk.ensure_block_biomes(|_| None, 0);
        let saved = chunk.internal_to_bytes().unwrap();
        assert!(!read_root(&saved).has("Status"));
        let reloaded = ChunkData::internal_from_bytes(&saved, POS).unwrap();
        assert_eq!(noise_biomes(&reloaded, 0), pattern());
    }

    #[test]
    fn a_vanilla_chunk_keeps_its_layout_and_biomes() {
        let vanilla = read_root(VANILLA_CHUNK);
        let chunk = ChunkData::internal_from_bytes(VANILLA_CHUNK, VANILLA_POS).unwrap();
        assert_eq!(chunk.status, ChunkStatus::Full);
        let saved = read_root(&chunk.internal_to_bytes().unwrap());

        let keys = |tag: &NbtCompound| {
            let mut keys: Vec<String> = tag.child_tags.keys().map(ToString::to_string).collect();
            keys.sort_unstable();
            keys
        };
        // This server writes `PostProcessing` only when a mark is left, and vanilla reads a missing
        // one as empty.
        let mut vanilla_keys = keys(&vanilla);
        vanilla_keys.retain(|key| key != "PostProcessing");
        assert_eq!(keys(&saved), vanilla_keys);
        assert_eq!(saved.get_string("status"), vanilla.get_string("status"));
        let (saved_section, vanilla_section) = (section(&saved, 4), section(&vanilla, 4));
        assert_eq!(keys(saved_section), keys(vanilla_section));

        let names = |section: &NbtCompound| {
            let (mut palette, longs) = container(section, "biomes")
                .map(|(palette, longs)| (palette.join(" "), longs))
                .unwrap();
            let mut sorted: Vec<_> = palette.split(' ').collect();
            sorted.sort_unstable();
            palette = sorted.join(" ");
            (palette, longs)
        };
        assert_eq!(names(vanilla_section).1, 64);
        assert_eq!(names(saved_section), names(vanilla_section));

        // Section Y=4 is the ninth one from Y=-4.
        let resaved =
            ChunkData::internal_from_bytes(&chunk.internal_to_bytes().unwrap(), VANILLA_POS);
        let blocks = block_biomes(&chunk, 8).unwrap();
        assert_eq!(block_biomes(&resaved.unwrap(), 8).unwrap(), blocks);
        let count = |biome: u8| -> usize {
            let is_biome = blocks.iter().map(|block| usize::from(*block == biome));
            is_biome.sum()
        };
        assert_eq!(count(Biome::FLOWER_FOREST.id), 3393);
        assert_eq!(count(Biome::STONY_SHORE.id), 703);
    }

    /// The noise biomes taken from a vanilla chunk give its block biomes back. The outer two
    /// blocks also depend on chunks and sections that the fixture does not have.
    #[test]
    fn the_noise_biomes_of_a_vanilla_chunk_give_its_block_biomes() {
        let chunk = ChunkData::internal_from_bytes(VANILLA_CHUNK, VANILLA_POS).unwrap();
        let vanilla = block_biomes(&chunk, 8).unwrap();
        *chunk.section.block_biomes.write().unwrap() = None;
        chunk.ensure_block_biomes(|_| None, hash_seed(270));
        let computed = block_biomes(&chunk, 8).unwrap();
        let inner = 2..14;
        for index in 0..4096 {
            let (x, y, z) = (index % 16, index / 256, index / 16 % 16);
            if inner.contains(&x) && inner.contains(&y) && inner.contains(&z) {
                assert_eq!(computed[index], vanilla[index], "block {x} {y} {z}");
            }
        }
    }

    /// The biome of a cell (`set_relative_biome`) and of single blocks (`/fillbiome`) reach both
    /// containers.
    #[test]
    fn biome_changes_reach_both_containers() {
        let chunk = parse(chunk_with("minecraft:full", true));
        let desert = Biome::DESERT.id;
        let ocean = Biome::OCEAN.id;
        chunk.section.set_relative_biome(3, 0, 2, ocean);
        assert_eq!(noise_biomes(&chunk, 0)[2 * 4 + 3], ocean);
        let blocks = block_biomes(&chunk, 0).unwrap();
        let in_cell = |index: usize| index < 4 * 256 && index % 16 >= 12 && index / 64 % 4 == 2;
        for (index, biome) in blocks.iter().enumerate() {
            assert_eq!(*biome == ocean, in_cell(index), "block {index}");
        }

        // One block next to the sample block of cell 0,0,0, then the sample block.
        let fill = |x, filter: fn(u8) -> bool| {
            chunk
                .section
                .fill_block_biomes(x..=x, -62..=-62, 2..=2, desert, filter)
        };
        assert_eq!(fill(1, |_| true), 1);
        assert_eq!(noise_biomes(&chunk, 0)[0], Biome::PLAINS.id);
        assert_eq!(chunk.section.get_block_biome(1, -62, 2), Some(desert));
        assert_eq!(fill(2, |biome| biome == Biome::OCEAN.id), 0);
        assert_eq!(fill(2, |biome| biome == Biome::PLAINS.id), 1);
        assert_eq!(noise_biomes(&chunk, 0)[0], desert);
        assert_eq!(fill(2, |_| true), 0, "the biome is already set");
        // Outside the chunk height the nearest block counts, as in `ChunkAccess.getBiome`.
        assert_eq!(
            chunk.section.get_block_biome(1, -300, 2),
            chunk.section.get_block_biome(1, -64, 2)
        );
    }

    fn retrogen(target: &str) -> NbtCompound {
        let mut retrogen = NbtCompound::new();
        retrogen.put_string("target_status", target.to_string());
        retrogen.put_list(
            "statuses_to_rerun",
            vec![NbtTag::String("minecraft:biomes".into())],
        );
        retrogen
    }

    /// Older 26.4 builds kept the `retrogen` tag that fix 5116 adds to a 26.3
    /// chunk, and saved the real status, which may be a later one, under `Status`.
    #[test]
    fn a_stale_retrogen_does_not_set_a_partial_chunk_back() {
        let mut root = chunk_with_biome_palette().root_tag;
        root.child_tags.remove("status");
        root.put_string("Status", "minecraft:features".to_string());
        root.put_compound("retrogen", retrogen("minecraft:terrain"));
        let chunk = parse(root);
        assert_eq!(chunk.status, ChunkStatus::Features);
        let saved = chunk.internal_to_bytes().unwrap();
        let reloaded = ChunkData::internal_from_bytes(&saved, POS).unwrap();
        assert_eq!(reloaded.status, ChunkStatus::Features);
    }

    /// The same stale tag in a finished chunk of a pump world that is converted to Anvil.
    #[test]
    fn a_stale_retrogen_does_not_set_a_converted_pump_chunk_back() {
        let chunk = ChunkData {
            status: ChunkStatus::Full,
            ..parse(chunk_with("minecraft:noise_biomes", false))
        };
        chunk
            .preserved_tags
            .lock()
            .unwrap()
            .put_compound("retrogen", retrogen("minecraft:terrain"));
        let pump = chunk.internal_to_pump_bytes().unwrap();
        assert_eq!(
            ChunkData::internal_from_bytes(&pump, POS).unwrap().status,
            ChunkStatus::Full
        );
        let anvil = ChunkData::pump_to_anvil_bytes(&pump, POS).unwrap();
        let converted = ChunkData::internal_from_bytes(&anvil, POS).unwrap();
        assert_eq!(converted.status, ChunkStatus::Full);
    }

    /// `/fillbiome` changes single blocks. A pump save keeps them, as an Anvil save does.
    #[test]
    fn a_filled_box_survives_a_pump_save() {
        let chunk = ChunkData {
            status: ChunkStatus::Full,
            ..parse(chunk_with("minecraft:noise_biomes", false))
        };
        chunk.ensure_block_biomes(|_| None, 0);
        let y = chunk.section.min_y;
        let changed =
            chunk
                .section
                .fill_block_biomes(3..=6, y + 3..=y + 6, 3..=6, Biome::OCEAN.id, |_| true);
        assert!(changed > 0);
        let expected = block_biomes(&chunk, 0).unwrap();
        for pump in [false, true] {
            let bytes = if pump {
                chunk.internal_to_pump_bytes().unwrap()
            } else {
                chunk.internal_to_bytes().unwrap()
            };
            let reloaded = ChunkData::internal_from_bytes(&bytes, POS).unwrap();
            reloaded.ensure_block_biomes(|_| None, 0);
            let found = block_biomes(&reloaded, 0).unwrap();
            let different = found.iter().zip(&expected).filter(|(a, b)| a != b).count();
            assert_eq!(
                different, 0,
                "blocks that differ, pump={pump}, filled {changed}"
            );
        }
    }

    /// A pump save of a chunk whose block biomes follow from the noise biomes stores none. A
    /// conversion from Anvil keeps them, because they can hold a change of single blocks.
    #[test]
    fn a_pump_save_stores_block_biomes_only_when_they_can_differ() {
        let chunk = parse(chunk_with("minecraft:noise_biomes", false));
        let plain = chunk.internal_to_pump_bytes().unwrap();
        chunk.ensure_block_biomes(|_| None, 0);
        assert_eq!(chunk.internal_to_pump_bytes().unwrap(), plain);

        let pump = {
            let vanilla = ChunkData::internal_from_bytes(VANILLA_CHUNK, VANILLA_POS).unwrap();
            vanilla.internal_to_pump_bytes().unwrap()
        };
        let vanilla = ChunkData::internal_from_bytes(VANILLA_CHUNK, VANILLA_POS).unwrap();
        for bytes in [
            pump.clone(),
            ChunkData::pump_to_anvil_bytes(&pump, VANILLA_POS).unwrap(),
        ] {
            let read = ChunkData::internal_from_bytes(&bytes, VANILLA_POS).unwrap();
            assert_eq!(read.section.count, vanilla.section.count);
            for section in 0..vanilla.section.count {
                assert_eq!(
                    block_biomes(&read, section),
                    block_biomes(&vanilla, section)
                );
            }
            let preserved = read.preserved_tags.lock().unwrap();
            assert!(!preserved.has("PumpkinBlockBiomes"));
        }
    }

    /// A chunk of a world from before 1.18 whose upgrade below zero vanilla did not finish. Vanilla
    /// goes on with it from any status and generates only the part below zero. This server
    /// generates whole columns, so it must not start on the old blocks. The upgrade stays open for
    /// vanilla.
    #[test]
    fn an_unfinished_below_zero_upgrade_keeps_its_blocks_and_stays_open() {
        for status in ["minecraft:empty", "minecraft:biomes", "minecraft:carvers"] {
            let mut root = chunk_with_biome_palette().root_tag;
            root.child_tags.remove("status");
            root.put_int("DataVersion", 4903);
            root.put_string("Status", status.to_string());
            let mut below_zero = NbtCompound::new();
            below_zero.put_string("target_status", "minecraft:full".to_string());
            below_zero.put("missing_bedrock", NbtTag::LongArray(vec![5]));
            root.put_compound("below_zero_retrogen", below_zero);
            let chunk = parse(root);
            assert_eq!(chunk.status, ChunkStatus::Full, "{status}");
            chunk.ensure_block_biomes(|_| None, 0);

            let pump = chunk.internal_to_pump_bytes().unwrap();
            let pump = ChunkData::pump_to_anvil_bytes(&pump, POS).unwrap();
            for saved in [chunk.internal_to_bytes().unwrap(), pump] {
                let root = read_root(&saved);
                assert_eq!(root.get_string("status"), Some("minecraft:noise_biomes"));
                let retrogen = root.get_compound("retrogen").unwrap();
                assert_eq!(retrogen.get_string("target_status"), Some("minecraft:full"));
                assert_eq!(retrogen.get_bool("has_below_zero_retrogen"), Some(true));
                assert_eq!(retrogen.get_long_array("missing_bedrock"), Some(&[5][..]));
                let rerun = retrogen.get_list("statuses_to_rerun").unwrap();
                assert!(rerun.contains(&NbtTag::String("minecraft:features".into())));
                let reloaded = ChunkData::internal_from_bytes(&saved, POS).unwrap();
                assert_eq!(reloaded.status, ChunkStatus::Full);
            }
        }
    }

    /// Load, save, load, save, load for each layout and each status, in Anvil and in pump.
    #[test]
    fn each_layout_survives_two_saves() {
        use ChunkStatus as S;
        let old = |version: i32, status: &str| {
            let mut root = chunk_with_biome_palette().root_tag;
            root.child_tags.remove("status");
            root.put_int("DataVersion", version);
            root.put_string("Status", status.to_string());
            root
        };
        let mut cases: Vec<(String, NbtCompound, S)> = Vec::new();
        for (name, status) in [
            ("minecraft:empty", S::Empty),
            ("minecraft:structure_starts", S::Empty),
            ("minecraft:structure_references", S::Empty),
            ("minecraft:biomes", S::NoiseBiomes),
            // Vanilla `MergeTerrainChunkStatusFix` starts the terrain of these two again.
            ("minecraft:noise", S::NoiseBiomes),
            ("minecraft:surface", S::NoiseBiomes),
            ("minecraft:carvers", S::Terrain),
            ("minecraft:features", S::Features),
            ("minecraft:initialize_light", S::InitializeLight),
            ("minecraft:light", S::Light),
            ("minecraft:spawn", S::Spawn),
            ("minecraft:full", S::Full),
        ] {
            cases.push((format!("26.3 {name}"), old(4903, name), status));
        }
        for (name, status) in [
            ("minecraft:noise_biomes", S::NoiseBiomes),
            ("minecraft:biomes", S::Biomes),
            ("minecraft:terrain", S::Terrain),
            ("minecraft:features", S::Features),
            ("minecraft:initialize_light", S::InitializeLight),
            ("minecraft:light", S::Light),
            ("minecraft:spawn", S::Spawn),
            ("minecraft:full", S::Full),
        ] {
            let version = WORLD_DATA_VERSION;
            cases.push((format!("week {name}"), old(version, name), status));
            if name == "minecraft:terrain" {
                let mut root = old(version, name);
                root.put_string("PumpkinTerrainStage", "surface".to_string());
                cases.push(("week terrain stage".into(), root, status));
            }
            if name == "minecraft:full" {
                cases.push(("vanilla full".into(), chunk_with(name, true), status));
            } else {
                cases.push((format!("vanilla {name}"), chunk_with(name, false), status));
            }
        }
        let mut failures = Vec::new();
        for (name, root, status) in cases {
            let stage = root.get_string("PumpkinTerrainStage").map(str::to_owned);
            for pump in [false, true] {
                let mut chunk = parse(root.clone());
                let mut blocks = block_biomes(&chunk, 0);
                for save in 1..=2 {
                    if chunk.status == S::Full && !pump {
                        // As `Level::save_terrain`.
                        chunk.ensure_block_biomes(|_| None, 0);
                        blocks = blocks.or_else(|| block_biomes(&chunk, 0));
                    }
                    let bytes = if pump {
                        chunk.internal_to_pump_bytes().unwrap()
                    } else {
                        chunk.internal_to_bytes().unwrap()
                    };
                    chunk = ChunkData::internal_from_bytes(&bytes, POS).unwrap();
                    let kept = chunk
                        .preserved_tags
                        .lock()
                        .unwrap()
                        .get_string("PumpkinTerrainStage")
                        .map(str::to_owned);
                    if chunk.status != status
                        || noise_biomes(&chunk, 0) != pattern()
                        || kept != stage
                        || (!pump && block_biomes(&chunk, 0) != blocks)
                    {
                        failures.push(format!(
                            "{name} pump={pump} save={save}: {:?} instead of {status:?}, noise {}, blocks {}, stage {kept:?}",
                            chunk.status,
                            noise_biomes(&chunk, 0) == pattern(),
                            block_biomes(&chunk, 0) == blocks,
                        ));
                    }
                }
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }
}
