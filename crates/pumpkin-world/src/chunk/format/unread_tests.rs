//! Saved content that this server does not have stays in the save, in both chunk formats.

use pumpkin_data::{Block, dynamic};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::vector2::Vector2;

use super::tests::test_chunk;
use super::*;

const ORIGIN: Vector2<i32> = Vector2::new(0, 0);

/// One way to save a chunk and to load it again.
type Reload = fn(&ChunkData) -> ChunkData;

fn anvil(chunk: &ChunkData) -> ChunkData {
    ChunkData::from_bytes(&chunk.to_bytes().unwrap(), ORIGIN).unwrap()
}

fn pump(chunk: &ChunkData) -> ChunkData {
    let bytes = chunk.internal_to_pump_bytes().unwrap();
    ChunkData::internal_from_pump_bytes(&bytes, ORIGIN).unwrap()
}

/// Every order of the formats that a world can meet.
const RELOADS: [&[Reload]; 5] = [
    &[anvil],
    &[pump],
    &[anvil, anvil],
    &[pump, anvil, pump],
    &[pump, pump],
];

fn load(mut root: NbtCompound) -> ChunkData {
    root.put_int("yPos", -4);
    // Without the freeze there is no placeholder.
    let _ = dynamic::freeze();
    let bytes = pumpkin_nbt::Nbt::new(String::new(), root).write().unwrap();
    ChunkData::from_bytes(&bytes, ORIGIN).unwrap()
}

/// The root tag that an Anvil save writes.
fn saved(chunk: &ChunkData) -> NbtCompound {
    let bytes = chunk.to_bytes().unwrap();
    let mut reader =
        pumpkin_nbt::deserializer::NbtReadHelperJava::from_file(std::io::Cursor::new(&bytes[..]));
    pumpkin_nbt::Nbt::read(&mut reader).unwrap().root_tag
}

fn block(name: &str, properties: &[(&str, &str)]) -> NbtTag {
    palette_entry(name, properties)
}

/// A section that repeats `palette` over its blocks.
fn blocks_section(y: i32, palette: &[NbtTag]) -> NbtCompound {
    let indexes: Vec<u16> = (0..palette.len() as u16).collect();
    let cube = PalettedContainer::<u16, 16>::from_fn(|x, y, z| {
        indexes[PaletteLayer::Blocks.index(x, y, z) % indexes.len()]
    });
    let bits = pumpkin_util::encompassing_bits(palette.len()).max(BLOCK_DISK_MIN_BITS);
    let (order, data) = cube.to_palette_and_packed_data(bits);
    let mut block_states = NbtCompound::new();
    let palette = order.iter().map(|&i| palette[usize::from(i)].clone());
    block_states.put_list("palette", palette.collect());
    block_states.put("data", NbtTag::LongArray(data.into_vec()));
    let mut section = NbtCompound::new();
    section.put_int("Y", y);
    section.put_compound("block_states", block_states);
    section
}

/// The palette entry that the save has for each block of a section.
fn saved_blocks(root: &NbtCompound, y: i32) -> Vec<NbtTag> {
    let sections = root.get_list("sections").unwrap();
    let section = sections
        .iter()
        .filter_map(NbtTag::extract_compound)
        .find(|section| section.get_byte("Y").map(i32::from) == Some(y))
        .unwrap();
    let block_states = section.get_compound("block_states").unwrap();
    let palette = block_states.get_list("palette").unwrap();
    let indexes: Vec<u16> = (0..palette.len() as u16).collect();
    let cube = PalettedContainer::<u16, 16>::from_palette_and_packed_data(
        &indexes,
        block_states.get_long_array("data").unwrap_or_default(),
        BLOCK_DISK_MIN_BITS,
    );
    cube.iter()
        .map(|index| palette[usize::from(index)].clone())
        .collect()
}

fn mixed_palette() -> Vec<NbtTag> {
    vec![
        block("minecraft:stone", &[]),
        block("gone:lamp", &[("facing", "north"), ("lit", "true")]),
        block("gone:lamp", &[("facing", "south"), ("lit", "true")]),
        block("minecraft:repeater", &[("delay", "3"), ("gone", "yes")]),
        block("minecraft:not_a_block", &[]),
        block("gone:wire", &[]),
        // 26.3 writes a default state as its bare name.
        NbtTag::String("gone:bare".into()),
    ]
}

#[test]
fn an_unknown_palette_entry_survives() {
    let palette = mixed_palette();
    let expected: Vec<NbtTag> = (0..4096).map(|i| palette[i % 7].clone()).collect();
    let chunk = load(test_chunk(vec![blocks_section(-4, &palette)]).root_tag);
    let placeholder = dynamic::unknown_block().unwrap().default_state.id;

    for reloads in RELOADS {
        let mut chunk = reloads[0](&chunk);
        for reload in &reloads[1..] {
            chunk = reload(&chunk);
        }
        let state = |x| chunk.section.get_block_absolute_y(x, -64, 0).unwrap();
        assert_eq!(state(0), Block::STONE.default_state.id);
        assert_eq!([1, 2, 4, 5, 6].map(state), [placeholder; 5]);
        assert_eq!(Block::from_state_id(state(3)), &Block::REPEATER);

        let saved = saved_blocks(&saved(&chunk), -4);
        for (index, (saved, expected)) in saved.iter().zip(&expected).enumerate() {
            assert_eq!(saved, expected, "block {index}");
        }
    }
}

/// The client sees bedrock, and the block has no random tick, light or block entity.
#[test]
fn an_unknown_block_is_an_inactive_bedrock() {
    let chunk = load(test_chunk(vec![blocks_section(-4, &[block("gone:lamp", &[])])]).root_tag);
    let state = chunk.section.get_block_absolute_y(3, -60, 5).unwrap();
    assert!(Block::from_state_id(state).is_placeholder());
    assert_eq!(state.display_state(), Block::BEDROCK.default_state.id);
    let (state, bedrock) = (state.to_state(), Block::BEDROCK.default_state);
    assert_eq!(state.luminance, 0);
    assert_eq!(state.opacity, bedrock.opacity);
    assert_eq!(state.is_solid(), bedrock.is_solid());
    let random_ticks = chunk.section.random_tick_sections.read().unwrap();
    for section in random_ticks.iter().flatten() {
        assert_eq!(section.random_ticking_block_count, 0);
        assert_eq!(section.random_ticking_fluid_count, 0);
    }
}

#[test]
fn a_replaced_block_drops_its_raw_entry() {
    let lamp = || block("gone:lamp", &[("lit", "true")]);
    for reload in [anvil as Reload, pump] {
        let chunk = load(test_chunk(vec![blocks_section(-4, &[lamp()])]).root_tag);
        chunk.set_block_absolute_y(1, -64, 0, Block::STONE.default_state.id);
        chunk.set_block_absolute_y(2, -64, 0, BlockStateId::AIR);
        // Back to the placeholder: the lamp that stood here is gone.
        let placeholder = dynamic::unknown_block().unwrap().default_state.id;
        chunk.set_block_absolute_y(2, -64, 0, placeholder);
        chunk.set_blocks_batch([(3, -64, 0, Block::DIRT.default_state.id)]);

        let blocks = saved_blocks(&saved(&reload(&chunk)), -4);
        assert_eq!(blocks[0], lamp());
        assert_eq!(blocks[1], block("minecraft:stone", &[]));
        assert_eq!(blocks[2], block(dynamic::UNKNOWN_BLOCK, &[]));
        assert_eq!(blocks[3], block("minecraft:dirt", &[]));
        assert!(blocks[4..].iter().all(|entry| *entry == lamp()));
    }
}

fn tick(target: &str, x: i32) -> NbtTag {
    tick_tag(BlockPos::new(x, -60, 0), 7, 1, target.to_string())
}

#[test]
fn an_unknown_tick_survives() {
    let mut root = test_chunk(vec![blocks_section(-4, &[block("gone:lamp", &[])])]).root_tag;
    root.put_list(
        "block_ticks",
        vec![tick("gone:lamp", 1), tick("minecraft:stone", 2)],
    );
    root.put_list(
        "fluid_ticks",
        vec![tick("gone:oil", 3), tick("minecraft:water", 4)],
    );
    let chunk = load(root);
    for reloads in RELOADS {
        let mut chunk = reloads[0](&chunk);
        for reload in &reloads[1..] {
            chunk = reload(&chunk);
        }
        assert_eq!(chunk.block_ticks.to_vec().len(), 1);
        assert_eq!(chunk.fluid_ticks.to_vec().len(), 1);
        let root = saved(&chunk);
        let list = |name| root.get_list(name).unwrap().to_vec();
        assert_eq!(
            list("block_ticks"),
            [tick("gone:lamp", 1), tick("minecraft:stone", 2)]
        );
        assert_eq!(
            list("fluid_ticks"),
            [tick("gone:oil", 3), tick("minecraft:water", 4)]
        );
    }
}

#[test]
fn pump_keeps_attachments_and_structures() {
    let mut attachments = NbtCompound::new();
    attachments.put_int("gone:mana", 7);
    let mut start = NbtCompound::new();
    start.put_string("id", "gone:tower".to_string());
    let mut starts = NbtCompound::new();
    starts.put_compound("gone:tower", start);
    let mut structures = NbtCompound::new();
    structures.put_compound("starts", starts);

    let mut root = test_chunk(vec![blocks_section(-4, &[block("minecraft:stone", &[])])]).root_tag;
    root.put_compound(crate::attachments::ATTACHMENTS_NBT_KEY, attachments.clone());
    root.put_compound("structures", structures.clone());
    let chunk = load(root);
    for reloads in RELOADS {
        let mut chunk = reloads[0](&chunk);
        for reload in &reloads[1..] {
            chunk = reload(&chunk);
        }
        let root = saved(&chunk);
        let kept = root.get_compound(crate::attachments::ATTACHMENTS_NBT_KEY);
        assert_eq!(kept, Some(&attachments));
        assert_eq!(root.get_compound("structures"), Some(&structures));
    }
}

fn block_entity(id: &str, position: Option<(i32, i32, i32)>) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", id.to_string());
    if let Some((x, y, z)) = position {
        nbt.put_int("x", x);
        nbt.put_int("y", y);
        nbt.put_int("z", z);
    }
    nbt
}

#[test]
fn odd_records_survive() {
    let lost = NbtTag::Compound(block_entity("gone:no_position", None));
    let first = NbtTag::Compound(block_entity("gone:first", Some((1, -60, 1))));
    let second = NbtTag::Compound(block_entity("minecraft:chest", Some((1, -60, 1))));
    let mut root = test_chunk(vec![blocks_section(-4, &[block("minecraft:stone", &[])])]).root_tag;
    let records = [&lost, &first, &second].map(NbtTag::clone);
    root.put_list("block_entities", records.to_vec());
    let chunk = load(root);
    for reloads in RELOADS {
        let mut chunk = reloads[0](&chunk);
        for reload in &reloads[1..] {
            chunk = reload(&chunk);
        }
        // Vanilla uses the last record of a position.
        let used = chunk.pending_block_entities.lock().unwrap().clone();
        assert_eq!(used.len(), 1);
        assert_eq!(
            used[&BlockPos::new(1, -60, 1)].get_string("id"),
            Some("minecraft:chest")
        );
        let root = saved(&chunk);
        let records = root.get_list("block_entities").unwrap();
        assert_eq!(records, [lost.clone(), first.clone(), second.clone()]);
        // The other record of the position goes with the block entity.
        chunk.pending_block_entities.lock().unwrap().clear();
        let root = saved(&chunk);
        assert_eq!(
            root.get_list("block_entities").unwrap(),
            std::slice::from_ref(&lost)
        );
    }

    let mut root = NbtCompound::new();
    root.put_int("DataVersion", WORLD_DATA_VERSION);
    root.put("Position", NbtTag::IntArray(vec![0, 0]));
    root.put_int("gone:root", 5);
    let pig = NbtTag::Compound(block_entity("minecraft:pig", None));
    root.put_list("Entities", vec![pig]);
    let bytes = pumpkin_nbt::Nbt::new(String::new(), root.clone())
        .write()
        .unwrap();
    let mut entities = ChunkEntityData::from_bytes(&bytes, ORIGIN).unwrap();
    // The writer of this server cannot make such a list, but the reader takes it from a file.
    entities.unread_entities.keep(NbtTag::Int(3));
    let bytes = entities.to_bytes().unwrap();
    let mut reader =
        pumpkin_nbt::deserializer::NbtReadHelperJava::from_file(std::io::Cursor::new(&bytes[..]));
    let saved = pumpkin_nbt::Nbt::read(&mut reader).unwrap().root_tag;
    assert_eq!(saved.get_int("gone:root"), Some(5));
    assert_eq!(saved.get_list("Entities").unwrap().len(), 2);
}

fn biomes_section(names: &[&str]) -> NbtCompound {
    let mut section = blocks_section(-4, &[block("minecraft:stone", &[])]);
    let palette = names.iter().map(|name| NbtTag::String((*name).into()));
    let mut biomes = NbtCompound::new();
    biomes.put_list("palette", palette.collect());
    // One biome for each 4 blocks along x.
    let cube = PalettedContainer::<u16, 16>::from_fn(|x, _, _| (x as u16 / 4) % names.len() as u16);
    let bits = pumpkin_util::encompassing_bits(names.len());
    let (_, data) = cube.to_palette_and_packed_data(bits);
    biomes.put("data", NbtTag::LongArray(data.into_vec()));
    section.put_compound("biomes", biomes);
    section
}

fn saved_biomes(root: &NbtCompound) -> Vec<NbtTag> {
    let sections = root.get_list("sections").unwrap();
    let section = sections
        .iter()
        .filter_map(NbtTag::extract_compound)
        .find(|section| section.get_byte("Y") == Some(-4))
        .unwrap();
    section
        .get_compound("biomes")
        .and_then(|biomes| biomes.get_list("palette"))
        .unwrap()
        .to_vec()
}

#[test]
fn an_unknown_vanilla_biome_survives() {
    let names = ["minecraft:desert", "minecraft:not_a_biome"];
    let chunk = load(test_chunk(vec![biomes_section(&names)]).root_tag);
    let kept = NbtTag::String("minecraft:not_a_biome".into());
    for reloads in RELOADS {
        let mut chunk = reloads[0](&chunk);
        for reload in &reloads[1..] {
            chunk = reload(&chunk);
        }
        assert_eq!(
            chunk.section.get_rough_biome_absolute_y(5, -64, 0),
            Some(DEFAULT_BIOME)
        );
        let palette = saved_biomes(&saved(&chunk));
        assert!(palette.contains(&kept), "{palette:?}");
        assert!(
            !palette.contains(&NbtTag::String("minecraft:plains".into())),
            "{palette:?}"
        );
    }
}

/// A full chunk computes its block biomes from the noise biomes, also from those of its
/// neighbours, and an Anvil save writes the block biomes only.
#[test]
fn an_unknown_noise_biome_reaches_the_block_biomes() {
    let _ = dynamic::freeze();
    let kept = NbtTag::String("minecraft:not_a_biome".into());
    let plains = |x: i32| {
        let chunk = ChunkData::empty(x, 0);
        let mut biomes = chunk.section.biome_sections.write().unwrap();
        biomes.fill(BiomePalette::Homogeneous(DEFAULT_BIOME));
        drop(biomes);
        chunk
    };
    let with_unread = |x: i32| {
        let chunk = plains(x);
        for index in 0..64 {
            let layer = PaletteLayer::NoiseBiomes;
            chunk.section.unread.put(layer, 0, index, kept.clone());
        }
        chunk
    };

    let chunk = with_unread(0);
    chunk.ensure_block_biomes(|_| None, 0);
    assert!(saved_biomes(&saved(&chunk)).contains(&kept));

    // A change of a block biome drops the entry there only.
    let count = |chunk: &ChunkData| {
        let layer = PaletteLayer::BlockBiomes;
        let kept = (0..4096).filter(|&index| chunk.section.unread.get(layer, 0, index).is_some());
        kept.count()
    };
    let before = count(&chunk);
    let changed = chunk
        .section
        .fill_block_biomes(7..=8, -56..=-56, 8..=8, DEFAULT_BIOME, |_| true);
    assert_eq!(changed, 2, "plains replaces the unknown biome");
    assert_eq!(count(&chunk), before - 2);

    let chunk = plains(0);
    let neighbour = std::sync::Arc::new(with_unread(1));
    let find = |pos: Vector2<i32>| (pos == Vector2::new(1, 0)).then(|| neighbour.clone());
    chunk.ensure_block_biomes(find, 0);
    let at_the_edge = count(&chunk);
    assert!((1..4096 / 4).contains(&at_the_edge), "{at_the_edge}");
}

/// The pump versions 1 to 3 have numeric ids. An id without a block keeps its number, and the id
/// of the placeholder, which is younger than these files, is no block either.
#[test]
fn an_unknown_numeric_id_survives() {
    let _ = dynamic::freeze();
    let placeholder = dynamic::unknown_block().unwrap().default_state.id;
    for raw in [60_000, placeholder.as_u16()] {
        let mut file = b"PCHK\x01".to_vec();
        file.extend(WORLD_DATA_VERSION.to_be_bytes());
        file.extend([0; 8]);
        file.extend((-64i32).to_be_bytes());
        // Full, no flags, inhabited time 0, one section with one block.
        file.extend([9, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 1, 0]);
        file.extend(raw.to_be_bytes());
        // One biome, and no light, tick or block entity.
        file.extend([0, 41, 0]);
        file.extend([0; 12]);

        let chunk = ChunkData::internal_from_pump_bytes(&file, ORIGIN).unwrap();
        let kept = numeric_state_tag(raw, WORLD_DATA_VERSION);
        for reloads in RELOADS {
            let mut chunk = reloads[0](&chunk);
            for reload in &reloads[1..] {
                chunk = reload(&chunk);
            }
            let state = chunk.section.get_block_absolute_y(3, -60, 5);
            assert_eq!(state, Some(placeholder));
            let blocks = saved_blocks(&saved(&chunk), -4);
            assert!(blocks.iter().all(|entry| *entry == kept), "{raw}");
        }
    }
}
