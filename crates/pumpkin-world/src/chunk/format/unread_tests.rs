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

/// The conversion of a stopped world, from pump to Anvil.
fn converted_to_anvil(chunk: &ChunkData) -> ChunkData {
    let bytes = chunk.internal_to_pump_bytes().unwrap();
    let bytes = ChunkData::pump_to_anvil_bytes(&bytes, ORIGIN).unwrap();
    ChunkData::from_bytes(&bytes, ORIGIN).unwrap()
}

/// The conversion of a stopped world, from Anvil to pump.
fn converted_to_pump(chunk: &ChunkData) -> ChunkData {
    let chunk = ChunkData::from_bytes_to_rewrite(&chunk.to_bytes().unwrap(), ORIGIN).unwrap();
    pump(&chunk)
}

/// Every order of the formats that a world can meet.
const RELOADS: [&[Reload]; 8] = [
    &[anvil],
    &[pump],
    &[anvil, anvil],
    &[pump, anvil, pump],
    &[pump, pump],
    &[converted_to_anvil],
    &[converted_to_pump],
    &[converted_to_pump, converted_to_anvil],
];

fn load(mut root: NbtCompound) -> ChunkData {
    root.put_int("yPos", -4);
    // Without the freeze there is no placeholder.
    let _ = dynamic::freeze();
    let bytes = pumpkin_nbt::Nbt::new(String::new(), root)
        .try_write()
        .unwrap();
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

fn saved_section(root: &NbtCompound, y: i32) -> &NbtCompound {
    let sections = root.get_list("sections").unwrap();
    sections
        .iter()
        .filter_map(NbtTag::extract_compound)
        .find(|section| section.get_byte("Y").map(i32::from) == Some(y))
        .unwrap()
}

/// The palette entry of each position of a saved palette.
fn unpack(saved: &NbtCompound, min_bits: u8) -> Vec<NbtTag> {
    let palette = saved.get_list("palette").unwrap();
    let indexes: Vec<u16> = (0..palette.len() as u16).collect();
    let data = saved.get_long_array("data").unwrap_or_default();
    let cube = PalettedContainer::<u16, 16>::from_palette_and_packed_data(&indexes, data, min_bits);
    cube.iter()
        .map(|index| palette[usize::from(index)].clone())
        .collect()
}

/// The palette entry that the save has for each block of a section.
fn saved_blocks(root: &NbtCompound, y: i32) -> Vec<NbtTag> {
    let blocks = saved_section(root, y).get_compound("block_states");
    unpack(blocks.unwrap(), BLOCK_DISK_MIN_BITS)
}

/// The biome that the save has for each block of a section.
fn saved_block_biomes(root: &NbtCompound, y: i32) -> Vec<NbtTag> {
    let biomes = saved_section(root, y).get_compound("biomes");
    unpack(biomes.unwrap(), BIOME_DISK_MIN_BITS)
}

/// The bytes of a file with another name, as another server wrote it.
fn renamed(bytes: &[u8], from: &str, to: &str) -> Bytes {
    assert_eq!(from.len(), to.len());
    let mut bytes = bytes.to_vec();
    let found: Vec<usize> = (0..=bytes.len() - from.len())
        .filter(|&at| bytes[at..].starts_with(from.as_bytes()))
        .collect();
    assert!(!found.is_empty(), "{from} is not in the file");
    for at in found {
        bytes[at..at + to.len()].copy_from_slice(to.as_bytes());
    }
    bytes.into()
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
        .try_write()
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
    biomes_section_at(-4, names)
}

fn biomes_section_at(y: i32, names: &[&str]) -> NbtCompound {
    let mut section = blocks_section(y, &[block("minecraft:stone", &[])]);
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
    let biomes = saved_section(root, -4).get_compound("biomes").unwrap();
    biomes.get_list("palette").unwrap().to_vec()
}

/// One biome in every block of the chunk, and several in each section.
#[test]
fn an_unknown_vanilla_biome_survives() {
    let (desert, plains) = ("minecraft:desert", "minecraft:plains");
    let (gone, other) = ("minecraft:not_a_biome", "minecraft:not_a_biome_too");
    for names in [&[gone][..], &[gone, other], &[desert, gone, plains, other]] {
        let sections = (-4..20).map(|y| biomes_section_at(y, names));
        let chunk = load(test_chunk(sections.collect()).root_tag);
        let expected = saved_block_biomes(&saved(&chunk), -4);
        for (x, name) in expected[..16].iter().enumerate() {
            let name = name.extract_string();
            assert_eq!(name, Some(names[x / 4 % names.len()]));
        }
        for (order, reloads) in RELOADS.iter().enumerate() {
            let mut chunk = reloads[0](&chunk);
            for reload in &reloads[1..] {
                chunk = reload(&chunk);
            }
            for (x, name) in names.iter().enumerate() {
                let typed = chunk.section.get_block_biome(x * 4, -64, 0);
                let known = if *name == desert {
                    Biome::DESERT.id
                } else {
                    DEFAULT_BIOME
                };
                assert_eq!(typed, Some(known));
            }
            let root = saved(&chunk);
            for y in -4..20 {
                let same = saved_block_biomes(&root, y) == expected;
                assert!(same, "{names:?}, order {order}, section {y}");
            }
        }
    }
}

const PACK_BIOME: u8 = 200;
const PACK_NAME: &str = "minecraft:pack_biome";

/// A data pack goes away for one load and save, and returns. When a section has the biome in its
/// noise cells too, the pump file stores no block biomes for it.
#[test]
fn the_biomes_of_a_pack_return_in_each_format() {
    use crate::biome::custom;

    for reload in [anvil as Reload, pump, converted_to_anvil, converted_to_pump] {
        for (names, in_noise) in [
            (&[PACK_NAME][..], true),
            (&[PACK_NAME], false),
            (&["minecraft:desert", PACK_NAME], true),
        ] {
            custom::register(PACK_BIOME, PACK_NAME);
            let mut section = biomes_section(names);
            if in_noise {
                let mut noise = NbtCompound::new();
                noise.put_list("palette", vec![NbtTag::String(PACK_NAME.into())]);
                section.put_compound("noise_biomes", noise);
            }
            let chunk = load(test_chunk(vec![section]).root_tag);
            let expected = saved_block_biomes(&saved(&chunk), -4);
            // The file of the server that has the pack.
            let to_pump = [pump as Reload, converted_to_anvil]
                .iter()
                .any(|pump| std::ptr::fn_addr_eq(*pump, reload));
            let bytes = if to_pump {
                chunk.internal_to_pump_bytes().unwrap()
            } else {
                chunk.to_bytes().unwrap()
            };
            custom::replace(std::iter::empty());
            let without = ChunkData::from_bytes(&bytes, ORIGIN).unwrap();
            assert_eq!(
                without.section.get_block_biome(5, -64, 0),
                Some(DEFAULT_BIOME)
            );
            let without = reload(&without);
            let kept = saved_block_biomes(&saved(&without), -4) == expected;
            assert!(kept, "{names:?}, in noise: {in_noise}");
            let bytes = without.to_bytes().unwrap();
            let pump_bytes = without.internal_to_pump_bytes().unwrap();
            custom::register(PACK_BIOME, PACK_NAME);
            let [_, from_pump] = [bytes, pump_bytes].map(|bytes| {
                let back = ChunkData::from_bytes(&bytes, ORIGIN).unwrap();
                assert_eq!(back.section.get_block_biome(5, -64, 0), Some(PACK_BIOME));
                back
            });
            // Anvil stores no noise cells for a chunk with block biomes.
            if in_noise && std::ptr::fn_addr_eq(reload, pump as Reload) {
                let noise = from_pump.section.get_rough_biome_absolute_y(5, -64, 0);
                assert_eq!(noise, Some(PACK_BIOME));
            }
        }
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
        let kept = numeric_state_tag(i64::from(raw), WORLD_DATA_VERSION);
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

/// Pumpkin wrote numeric state ids in Anvil palettes too. The number of an id without a block can
/// be the id of another block later.
#[test]
fn an_unknown_numeric_id_of_an_anvil_palette_survives() {
    let lists = [
        (NbtTag::List(vec![NbtTag::Int(60_000)]), 60_000),
        (NbtTag::IntArray(vec![60_000]), 60_000),
        (NbtTag::List(vec![NbtTag::Byte(-1)]), -1),
        (NbtTag::LongArray(vec![1 << 40]), 1 << 40),
    ];
    for (palette, id) in lists {
        let mut section = blocks_section(-4, &[block("minecraft:stone", &[])]);
        let mut block_states = NbtCompound::new();
        block_states.put("palette", palette);
        section.put_compound("block_states", block_states);
        let chunk = load(test_chunk(vec![section]).root_tag);
        let kept = numeric_state_tag(id, WORLD_DATA_VERSION);
        for reloads in RELOADS {
            let mut chunk = reloads[0](&chunk);
            for reload in &reloads[1..] {
                chunk = reload(&chunk);
            }
            let blocks = saved_blocks(&saved(&chunk), -4);
            assert!(blocks.iter().all(|entry| *entry == kept), "{:?}", blocks[0]);
        }
    }
}

/// The names of 25 bytes that stand for a mod block in the files of the next tests.
const COPPER: &str = "minecraft:chiseled_copper";
const LATER: &str = "later:a_block_of_some_mod";

fn repeated(palette: &[NbtTag]) -> Vec<NbtTag> {
    palette.iter().cycle().take(4096).cloned().collect()
}

/// The pump file has the raw entry of the first mod in a tag, and the name of the second one in the
/// table of its blocks.
#[test]
fn mods_that_go_one_after_the_other_keep_their_blocks() {
    let lamp = || block("gone:lamp", &[("lit", "true")]);
    let palette = [lamp(), block(COPPER, &[]), block("minecraft:stone", &[])];
    let chunk = load(test_chunk(vec![blocks_section(-4, &palette)]).root_tag);
    let bytes = renamed(&chunk.internal_to_pump_bytes().unwrap(), COPPER, LATER);
    let chunk = ChunkData::from_bytes(&bytes, ORIGIN).unwrap();

    let expected = repeated(&[lamp(), block(LATER, &[]), block("minecraft:stone", &[])]);
    for reload in [anvil as Reload, pump] {
        assert_eq!(saved_blocks(&saved(&reload(&chunk)), -4), expected);
    }
}

/// The raw entries of `old` in a pump file whose blocks are those of `edited`: a build that does not
/// know the raw entries changed the chunk.
fn edited_by_an_older_build(old: &[NbtTag], edited: &[NbtTag]) -> ChunkData {
    let old = load(test_chunk(vec![blocks_section(-4, old)]).root_tag);
    let tag = old.pump_unread_palettes(
        &old.section.block_sections.read().unwrap(),
        &old.section.biome_sections.read().unwrap(),
        None,
    );
    assert!(!tag.is_empty());
    let edited = load(test_chunk(vec![blocks_section(-4, edited)]).root_tag);
    let mut preserved = edited.preserved_tags.lock().unwrap();
    preserved.put_list(PUMP_UNREAD_PALETTES_TAG, tag);
    drop(preserved);
    edited
}

#[test]
fn a_later_edit_wins_over_a_raw_entry() {
    let lamp = || block("gone:lamp", &[("lit", "true")]);
    let repeater = |properties| block("minecraft:repeater", properties);
    let raw_repeater = || repeater(&[("delay", "3"), ("gone", "yes")]);
    let plain = |name| block(name, &[]);
    // The raw entry, the block in the file, and what the chunk has then.
    let cases = [
        (lamp(), plain(dynamic::UNKNOWN_BLOCK), lamp()),
        // A save before the freeze, and a build without the placeholder, write air.
        (lamp(), plain("minecraft:air"), lamp()),
        (lamp(), plain("minecraft:chest"), plain("minecraft:chest")),
        (lamp(), plain(COPPER), plain(LATER)),
        (raw_repeater(), repeater(&[("delay", "1")]), raw_repeater()),
        (
            raw_repeater(),
            plain("minecraft:air"),
            plain("minecraft:air"),
        ),
        (
            raw_repeater(),
            plain("minecraft:stone"),
            plain("minecraft:stone"),
        ),
    ];
    let old: Vec<_> = cases.iter().map(|(old, ..)| old.clone()).collect();
    let edited: Vec<_> = cases.iter().map(|(_, edited, _)| edited.clone()).collect();
    let expected: Vec<_> = cases
        .iter()
        .map(|(.., expected)| expected.clone())
        .collect();

    let chunk = edited_by_an_older_build(&old, &edited);
    let bytes = renamed(&chunk.internal_to_pump_bytes().unwrap(), COPPER, LATER);
    let chunk = ChunkData::from_bytes(&bytes, ORIGIN).unwrap();
    let blocks = saved_blocks(&saved(&chunk), -4);
    for (index, (block, expected)) in blocks.iter().zip(&repeated(&expected)).enumerate() {
        if expected.extract_compound().unwrap().get_string("id") == Some("minecraft:chest") {
            let name = palette_entry_name(block);
            assert_eq!(name, Some("minecraft:chest"), "block {index}");
        } else {
            assert_eq!(block, expected, "block {index}");
        }
    }
}

/// An entry of a newer build, or of a section that the chunk does not have, waits in its tag.
#[test]
fn a_raw_entry_without_a_place_stays_in_the_file() {
    let lamp = || block("gone:lamp", &[]);
    let chunk = load(test_chunk(vec![blocks_section(-4, &[lamp()])]).root_tag);
    let mut newer = NbtCompound::new();
    newer.put_string("Layer", "a_newer_layer".to_string());
    let away = UnreadPalettes::default();
    away.put(PaletteLayer::Blocks, 77, 5, lamp());
    let placeholder = dynamic::unknown_block().unwrap().default_state.id;
    let blocks = BlockPalette::Homogeneous(placeholder);
    let away = away.section(PaletteLayer::Blocks, 77, &blocks, |_| placeholder);
    let waiting = vec![
        NbtTag::Compound(newer),
        away.unwrap().to_nbt(PaletteLayer::Blocks, 77),
    ];
    let mut preserved = chunk.preserved_tags.lock().unwrap();
    preserved.put_list(PUMP_UNREAD_PALETTES_TAG, waiting.clone());
    drop(preserved);

    let chunk = pump(&pump(&chunk));
    let preserved = chunk.preserved_tags.lock().unwrap();
    assert_eq!(
        preserved.get_list(PUMP_UNREAD_PALETTES_TAG),
        Some(&waiting[..])
    );
    drop(preserved);
    let blocks = saved_blocks(&saved(&chunk), -4);
    assert!(blocks.iter().all(|entry| *entry == lamp()));
}

/// `--convert-world` runs before the content registry freezes. The file has the name of the
/// placeholder and the raw entries that it stands for.
#[test]
fn a_conversion_before_the_freeze_keeps_the_raw_entries() {
    let root_of = |palette: &[NbtTag]| {
        let mut root = test_chunk(vec![blocks_section(-4, palette)]).root_tag;
        root.put_int("yPos", -4);
        pumpkin_nbt::Nbt::new(String::new(), root)
            .try_write()
            .unwrap()
    };
    let lamp = || block("gone:lamp", &[("lit", "true")]);
    let stone = || block("minecraft:stone", &[]);
    let old = ChunkData::from_bytes(&root_of(&[lamp(), stone()]), ORIGIN).unwrap();
    let tag = old.pump_unread_palettes(
        &old.section.block_sections.read().unwrap(),
        &old.section.biome_sections.read().unwrap(),
        None,
    );
    let chunk = ChunkData::from_bytes(&root_of(&[block(COPPER, &[]), stone()]), ORIGIN).unwrap();
    let mut preserved = chunk.preserved_tags.lock().unwrap();
    preserved.put_list(PUMP_UNREAD_PALETTES_TAG, tag);
    drop(preserved);
    let bytes = chunk.internal_to_pump_bytes().unwrap();
    let bytes = renamed(&bytes, COPPER, dynamic::UNKNOWN_BLOCK);

    let converted = ChunkData::pump_to_anvil_bytes(&bytes, ORIGIN).unwrap();
    assert!(dynamic::unknown_block().is_none(), "needs its own process");
    let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::from_file(std::io::Cursor::new(
        &converted[..],
    ));
    let root = pumpkin_nbt::Nbt::read(&mut reader).unwrap().root_tag;
    assert_eq!(saved_blocks(&root, -4), repeated(&[lamp(), stone()]));

    // A placeholder without a raw entry keeps its name, in both directions. A mod block still waits
    // for its mod.
    let bytes = root_of(&[block(dynamic::UNKNOWN_BLOCK, &[])]);
    let chunk = ChunkData::from_bytes_to_rewrite(&bytes, ORIGIN).unwrap();
    let bytes = chunk.internal_to_pump_bytes().unwrap();
    let converted = ChunkData::pump_to_anvil_bytes(&bytes, ORIGIN).unwrap();
    let chunk = ChunkData::from_bytes(&converted, ORIGIN).unwrap();
    let blocks = saved_blocks(&saved(&chunk), -4);
    assert_eq!(blocks[0], block(dynamic::UNKNOWN_BLOCK, &[]));
    assert!(matches!(
        ChunkData::from_bytes_to_rewrite(&root_of(&[lamp()]), ORIGIN),
        Err(ChunkParsingError::UnregisteredBlock(_))
    ));
}

/// The tests of the independent review.
mod review {
    use super::*;
    use crate::biome::custom;

    fn block_biome(chunk: &ChunkData, x: usize) -> Option<u8> {
        chunk.section.get_block_biome(x, -64, 0)
    }

    /// A data pack adds a `minecraft:` biome, goes away for one load and save, and returns.
    fn pack_goes_and_returns(names: &[&str], reload: Reload) -> (Option<u8>, Option<u8>) {
        custom::register(PACK_BIOME, PACK_NAME);
        let chunk = load(test_chunk(vec![biomes_section(names)]).root_tag);
        let x = names.iter().position(|name| *name == PACK_NAME).unwrap() * 4 + 1;
        assert_eq!(block_biome(&chunk, x), Some(PACK_BIOME));
        let bytes = if std::ptr::fn_addr_eq(reload, pump as Reload) {
            chunk.internal_to_pump_bytes().unwrap()
        } else {
            chunk.to_bytes().unwrap()
        };
        custom::replace(std::iter::empty());
        let without = ChunkData::from_bytes(&bytes, ORIGIN).unwrap();
        assert_eq!(
            without.section.get_rough_biome_absolute_y(x, -64, 0),
            Some(DEFAULT_BIOME)
        );
        let bytes = if std::ptr::fn_addr_eq(reload, pump as Reload) {
            without.internal_to_pump_bytes().unwrap()
        } else {
            without.to_bytes().unwrap()
        };
        custom::register(PACK_BIOME, PACK_NAME);
        let back = ChunkData::from_bytes(&bytes, ORIGIN).unwrap();
        (
            block_biome(&back, x),
            back.section.get_rough_biome_absolute_y(x, -64, 0),
        )
    }

    #[test]
    fn anvil_pack_returns() {
        for names in [&["minecraft:desert", PACK_NAME][..], &[PACK_NAME][..]] {
            assert_eq!(pack_goes_and_returns(names, anvil).0, Some(PACK_BIOME));
        }
    }

    #[test]
    fn pump_pack_returns_mixed_section() {
        let (block, noise) = pack_goes_and_returns(&["minecraft:desert", PACK_NAME], pump);
        assert_eq!((block, noise), (Some(PACK_BIOME), Some(PACK_BIOME)));
    }

    /// The whole chunk has one unknown biome, in an Anvil file.
    #[test]
    fn single_unknown_biome_through_pump() {
        let name = "minecraft:not_a_biome";
        let chunk = load(test_chunk(vec![biomes_section(&[name])]).root_tag);
        let kept = NbtTag::String(name.into());
        assert!(
            saved_biomes(&saved(&anvil(&chunk))).contains(&kept),
            "control"
        );
        let chunk = pump(&chunk);
        let root = saved(&chunk);
        let section = root.get_list("sections").unwrap()[0]
            .extract_compound()
            .unwrap();
        let palettes: Vec<_> = ["biomes", "noise_biomes"]
            .iter()
            .filter_map(|key| section.get_compound(key))
            .map(|biomes| biomes.get_list("palette").unwrap().to_vec())
            .collect();
        assert!(
            palettes.iter().flatten().any(|entry| *entry == kept),
            "palettes {palettes:?}, root tag left: {}",
            root.has(PUMP_UNREAD_PALETTES_TAG)
        );
    }

    #[test]
    fn single_unknown_biome_returns_in_pump() {
        let chunk = load(test_chunk(vec![biomes_section(&[PACK_NAME])]).root_tag);
        let bytes = chunk.internal_to_pump_bytes().unwrap();
        custom::register(PACK_BIOME, PACK_NAME);
        let back = ChunkData::from_bytes(&bytes, ORIGIN).unwrap();
        let noise = back.section.get_rough_biome_absolute_y(1, -64, 0);
        assert!(
            block_biome(&back, 1) == Some(PACK_BIOME) || noise == Some(PACK_BIOME),
            "block {:?} noise {noise:?}",
            block_biome(&back, 1)
        );
    }

    /// A build before the change keeps the tag as an unknown root tag and writes the new blocks.
    #[test]
    fn older_build_changes_a_known_block() {
        let old = [block(
            "minecraft:repeater",
            &[("delay", "3"), ("gone", "yes")],
        )];
        let chunk = load(test_chunk(vec![blocks_section(-4, &old)]).root_tag);
        let tag = chunk.pump_unread_palettes(
            &chunk.section.block_sections.read().unwrap(),
            &chunk.section.biome_sections.read().unwrap(),
            None,
        );
        assert!(!tag.is_empty());
        let chest = [block("minecraft:chest", &[])];
        let edited = load(test_chunk(vec![blocks_section(-4, &chest)]).root_tag);
        edited
            .preserved_tags
            .lock()
            .unwrap()
            .put_list(PUMP_UNREAD_PALETTES_TAG, tag);
        // The writer replaces the list only when it has raw entries, so it stays here.
        let back = pump(&edited);
        let state = back.section.get_block_absolute_y(1, -64, 0).unwrap();
        assert_eq!(Block::from_state_id(state).name, "chest");
    }

    #[test]
    fn many_unknown_states_in_a_section() {
        let palette: Vec<_> = (0..4096)
            .map(|i| block("gone:many", &[("n", &i.to_string())]))
            .collect();
        let chunk = load(test_chunk(vec![blocks_section(-4, &palette)]).root_tag);
        for reload in [anvil as Reload, pump] {
            let chunk = reload(&reload(&chunk));
            assert_eq!(saved_blocks(&saved(&chunk), -4), palette);
        }
    }

    /// Two mods share the stand-in. One returns with other properties, the other stays away.
    #[test]
    fn one_of_two_mods_returns_with_other_properties() {
        use pumpkin_data::dynamic::BlockDefinition;
        dynamic::register_block(BlockDefinition {
            name: "back:post".to_string(),
            display: Block::STONE.default_state.id,
            properties: Vec::new(),
            tags: Vec::new(),
        })
        .unwrap();
        let palette = [
            block("back:post", &[]),
            block("back:post", &[("old", "1")]),
            block("gone:post", &[]),
        ];
        let expected: Vec<_> = (0..4096).map(|i| palette[i % 3].clone()).collect();
        let chunk = load(test_chunk(vec![blocks_section(-4, &palette)]).root_tag);
        for reload in [anvil as Reload, pump] {
            let chunk = reload(&reload(&chunk));
            let name = |x| {
                let state = chunk.section.get_block_absolute_y(x, -64, 0).unwrap();
                Block::from_state_id(state).name
            };
            assert_eq!(
                [0, 1, 2].map(name),
                ["back:post", "back:post", dynamic::UNKNOWN_BLOCK]
            );
            assert_eq!(saved_blocks(&saved(&chunk), -4), expected);
        }
    }

    /// Saves run while a block of the section changes between known, unknown and raw.
    #[test]
    fn saves_during_writes_keep_the_other_positions() {
        let lamp = || block("gone:lamp", &[("lit", "true")]);
        let chunk = load(test_chunk(vec![blocks_section(-4, &[lamp()])]).root_tag);
        let placeholder = dynamic::unknown_block().unwrap().default_state.id;
        let done = AtomicBool::new(false);
        std::thread::scope(|scope| {
            scope.spawn(|| {
                while !done.load(Ordering::Relaxed) {
                    chunk.set_block_absolute_y(1, -64, 0, Block::STONE.default_state.id);
                    chunk.set_block_absolute_y(1, -64, 0, placeholder);
                    chunk.section.put_unread_block(1, -64, 0, lamp());
                }
            });
            for i in 0..60 {
                let reload = [anvil as Reload, pump][i % 2];
                let blocks = saved_blocks(&saved(&reload(&chunk)), -4);
                let allowed = [
                    lamp(),
                    block("minecraft:stone", &[]),
                    block(dynamic::UNKNOWN_BLOCK, &[]),
                ];
                assert!(allowed.contains(&blocks[1]), "{:?}", blocks[1]);
                assert_eq!(blocks[0], lamp());
                assert!(blocks[2..].iter().all(|entry| *entry == lamp()));
            }
            done.store(true, Ordering::Relaxed);
        });
    }

    /// `--convert-world anvil` runs before the freeze. The placeholder stands for entries that the
    /// file keeps, so its own name is no reason to refuse the region.
    #[test]
    fn the_placeholder_converts_before_the_freeze() {
        assert!(dynamic::unknown_block().is_none(), "needs its own process");
        let mut root = test_chunk(vec![blocks_section(
            -4,
            &[block("minecraft:chiseled_copper", &[])],
        )])
        .root_tag;
        root.put_int("yPos", -4);
        let bytes = pumpkin_nbt::Nbt::new(String::new(), root)
            .try_write()
            .unwrap();
        let bytes = ChunkData::from_bytes(&bytes, ORIGIN)
            .unwrap()
            .internal_to_pump_bytes()
            .unwrap();
        assert!(
            ChunkData::pump_to_anvil_bytes(&bytes, ORIGIN).is_ok(),
            "control"
        );
        let (from, to) = (
            b"minecraft:chiseled_copper",
            dynamic::UNKNOWN_BLOCK.as_bytes(),
        );
        assert_eq!(from.len(), to.len());
        let at = bytes
            .windows(from.len())
            .position(|part| part == from)
            .unwrap();
        let mut bytes = bytes.to_vec();
        bytes[at..at + to.len()].copy_from_slice(to);
        let converted = ChunkData::pump_to_anvil_bytes(&bytes, ORIGIN);
        assert!(converted.is_ok(), "{:?}", converted.err());
    }

    /// A pump load cannot use the stored biomes of this chunk, and the next save writes the raw
    /// block over them.
    #[test]
    fn a_second_pump_save_keeps_the_unused_entries() {
        let name = "minecraft:not_a_biome";
        let holds = |bytes: &[u8]| {
            bytes
                .windows(name.len())
                .any(|part| part == name.as_bytes())
        };
        let mut section = biomes_section(&[name]);
        let lamp = blocks_section(-4, &[block("gone:lamp", &[])]);
        section.put_compound(
            "block_states",
            lamp.get_compound("block_states").unwrap().clone(),
        );
        let chunk = load(test_chunk(vec![section]).root_tag);
        let first = chunk.internal_to_pump_bytes().unwrap();
        assert!(holds(&first), "control");
        let chunk = ChunkData::from_bytes(&first, ORIGIN).unwrap();
        let second = chunk.internal_to_pump_bytes().unwrap();
        assert!(holds(&second), "the name of the biome left the file");
    }

    /// One wrong bit in the length of a root list of a saved chunk.
    #[test]
    fn a_flipped_bit_in_a_list_length_is_refused() {
        let mut root =
            test_chunk(vec![blocks_section(-4, &[block("minecraft:stone", &[])])]).root_tag;
        root.put_list("block_ticks", vec![tick("minecraft:stone", 2)]);
        let bytes = load(root).to_bytes().unwrap().to_vec();
        let name = b"block_ticks";
        let at = bytes
            .windows(name.len())
            .position(|part| part == name)
            .unwrap()
            + name.len();
        assert_eq!(bytes[at..at + 5], [10, 0, 0, 0, 1]);
        let mut broken = bytes;
        broken[at + 2] = 0x20; // 2_097_153 elements.
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::from_file(
            std::io::Cursor::new(&broken[..]),
        );
        let read = pumpkin_nbt::Nbt::read(&mut reader);
        assert!(read.is_err());
    }
}
