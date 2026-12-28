//! A saved chunk with another bottom than its dimension.

use pumpkin_data::dynamic;
use pumpkin_nbt::tag::NbtTag;

use super::*;
use crate::chunk::format::anvil::SingleChunkDataSerializer;
use crate::tick::TickPriority;

const ORIGIN: Vector2<i32> = Vector2::new(0, 0);
const OVERWORLD: Dimension = Dimension::OVERWORLD;
const DEEP: i32 = -128;
const DEEP_CHEST: BlockPos = BlockPos::new(4, -100, 5);

// A normal chunk gets no larger by more than this.
const _: () = assert!(size_of::<Option<Arc<ChunkPart>>>() == 8);

/// One way to save a chunk and to load it again without a dimension.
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

fn deeper() -> Dimension {
    let mut dimension = OVERWORLD;
    (dimension.min_y, dimension.height) = (DEEP, 448);
    dimension
}

fn tick<T>(value: &'static T, y: i32) -> ScheduledTick<&'static T> {
    ScheduledTick {
        delay: 30,
        priority: TickPriority::Normal,
        position: BlockPos::new(4, y, 5),
        value,
    }
}

fn chest() -> NbtCompound {
    let mut chest = NbtCompound::new();
    chest.put_string("id", "minecraft:chest".to_string());
    for (key, value) in [("x", 4), ("y", -100), ("z", 5)] {
        chest.put_int(key, value);
    }
    let mut item = NbtCompound::new();
    item.put_string("id", "minecraft:diamond".to_string());
    item.put_int("count", 64);
    item.put_byte("Slot", 0);
    chest.put_list("Items", vec![NbtTag::Compound(item)]);
    chest
}

/// A light array whose layers differ.
fn layered_light() -> LightContainer {
    let mut light = LightContainer::new_filled(0);
    for y in 0..16 {
        light.set(3, y, 7, y as u8);
    }
    light
}

fn lamp() -> NbtTag {
    NbtTag::String("gone:lamp".into())
}

/// A finished chunk of a deeper dimension with something of each kind below y -64.
fn deep_chunk(block_biomes: bool) -> ChunkData {
    let _ = dynamic::freeze();
    let mut chunk = ChunkData::empty(0, 0);
    chunk.section = ChunkSections::new(28, DEEP);
    let stone = Block::STONE.default_state.id;
    for (x, y) in [(1, DEEP), (2, -65), (3, -64), (5, 80)] {
        chunk.set_block_absolute_y(x, y, 1, stone);
    }
    chunk.set_block_absolute_y(4, -100, 5, Block::CHEST.default_state.id);
    let placeholder = dynamic::unknown_block().unwrap().default_state.id;
    chunk.set_block_absolute_y(6, -90, 6, placeholder);
    assert!(chunk.section.put_unread_block(6, -90, 6, lamp()));
    lock(&chunk.pending_block_entities).insert(DEEP_CHEST, chest());
    chunk
        .block_ticks
        .schedule_tick(&tick(&Block::STONE, -100), 0, 0);
    chunk
        .block_ticks
        .schedule_tick(&tick(&Block::STONE, 80), 0, 1);
    chunk
        .fluid_ticks
        .schedule_tick(&tick(&Fluid::WATER, -99), 0, 2);
    for (section, y) in [(1, -110), (9, 20)] {
        lock(&chunk.post_processing).mark(section, 28, PostProcessing::pack(1, y, 2));
    }

    let (desert, plains) = (Biome::DESERT.id, Biome::PLAINS.id);
    let mut biomes = vec![BiomePalette::Homogeneous(plains); 28];
    (biomes[1], biomes[4]) = (
        BiomePalette::Homogeneous(desert),
        BiomePalette::Homogeneous(Biome::JUNGLE.id),
    );
    *chunk.section.biome_sections.write().unwrap() = biomes.into();
    if block_biomes {
        let mut biomes = vec![SectionBiomePalette::Homogeneous(plains); 28];
        // A single block, as `/fillbiome` changes it.
        biomes[1] = SectionBiomePalette::from_fn(|x, y, z| {
            if (x, y, z) == (1, 1, 1) {
                Biome::SWAMP.id
            } else {
                desert
            }
        });
        biomes[4] = SectionBiomePalette::Homogeneous(Biome::JUNGLE.id);
        *chunk.section.block_biomes.write().unwrap() = Some(biomes.into());
        chunk
            .section
            .keep_block_biomes
            .store(true, Ordering::Relaxed);
    }
    let mut light = lock(&chunk.light_engine);
    light.block_light = vec![LightContainer::Empty(0); 28].into();
    light.block_light[1] = layered_light();
    light.sky_light = (0..28)
        .map(|index| LightContainer::Empty(if index < 12 { 0 } else { 15 }))
        .collect();
    light.sky_light[2] = layered_light();
    light.sky_light[11] = LightContainer::new_filled(8);
    drop(light);
    chunk.light_populated.store(true, Ordering::Relaxed);
    chunk.heightmap = Mutex::new(chunk.calculate_heightmap());
    chunk
}

fn marks(chunk: &ChunkData) -> Vec<BlockPos> {
    let marks = lock(&chunk.post_processing);
    marks.positions(0, 0, chunk.section.min_y >> 4).collect()
}

/// The chunk in the Overworld starts at y -64 and has nothing of the part below.
fn assert_overworld(chunk: &ChunkData) {
    let section = &chunk.section;
    assert_eq!((section.min_y, section.count), (-64, 24));
    assert_eq!(section.block_sections.read().unwrap().len(), 24);
    let stone = Some(Block::STONE.default_state.id);
    let blocks = [(2, -65), (3, -64), (5, 80)].map(|(x, y)| section.get_block_absolute_y(x, y, 1));
    assert_eq!(blocks, [None, stone, stone]);
    assert_eq!(
        section.get_rough_biome_absolute_y(0, -64, 0),
        Some(Biome::JUNGLE.id)
    );
    assert_eq!(
        section.get_rough_biome_absolute_y(0, -48, 0),
        Some(Biome::PLAINS.id)
    );
    assert!(section.unread.is_empty());
    assert!(lock(&chunk.pending_block_entities).is_empty());
    let ticks: Vec<_> = chunk.block_ticks.to_vec();
    assert_eq!(
        ticks
            .iter()
            .map(|tick| tick.position.0.y)
            .collect::<Vec<_>>(),
        [80]
    );
    assert!(!chunk.fluid_ticks.has_ticks());
    assert_eq!(marks(chunk), [BlockPos::new(1, 20, 2)]);
    let light = lock(&chunk.light_engine);
    assert_eq!((light.sky_light.len(), light.block_light.len()), (24, 24));
    assert_eq!(light.sky_light[7].get(0, 0, 0), 8);
    assert!(
        light
            .block_light
            .iter()
            .all(|light| light.get(3, 9, 7) == 0)
    );
    let heights = lock(&chunk.heightmap);
    let top = |x| heights.get(crate::chunk::ChunkHeightmapType::WorldSurface, x, 1, -64);
    assert_eq!([2, 3, 5].map(top), [-65, -64, 80]);
}

/// The depth is back, and so is everything in it.
fn assert_whole(chunk: &ChunkData, block_biomes: bool) {
    assert!(
        chunk.fitted(&deeper()).is_none(),
        "the chunk has its full depth"
    );
    let section = &chunk.section;
    assert_eq!((section.min_y, section.count), (DEEP, 28));
    let stone = Some(Block::STONE.default_state.id);
    let blocks = [(1, DEEP), (2, -65), (3, -64), (5, 80)];
    let blocks = blocks.map(|(x, y)| section.get_block_absolute_y(x, y, 1));
    assert_eq!(blocks, [stone; 4]);
    assert_eq!(
        section.get_block_absolute_y(4, -100, 5),
        Some(Block::CHEST.default_state.id)
    );
    assert_eq!(section.unread_block(6, -90, 6), Some(lamp()));
    let block_entities = lock(&chunk.pending_block_entities);
    assert_eq!(
        block_entities.iter().collect::<Vec<_>>(),
        [(&DEEP_CHEST, &chest())]
    );
    let mut ticks: Vec<_> = chunk
        .block_ticks
        .to_vec()
        .iter()
        .map(|tick| (tick.position.0.y, tick.delay))
        .collect();
    ticks.sort_unstable();
    assert_eq!(ticks, [(-100, 30), (80, 30)]);
    let ticks = chunk.fluid_ticks.to_vec();
    assert_eq!(
        ticks
            .iter()
            .map(|tick| tick.position.0.y)
            .collect::<Vec<_>>(),
        [-99]
    );
    assert_eq!(
        marks(chunk),
        [BlockPos::new(1, -110, 2), BlockPos::new(1, 20, 2)]
    );
    let biomes = [-112, -96, -64].map(|y| section.get_rough_biome_absolute_y(0, y, 0).unwrap());
    assert_eq!(
        biomes,
        [Biome::DESERT.id, Biome::PLAINS.id, Biome::JUNGLE.id]
    );
    if block_biomes {
        let biomes = section.block_biomes.read().unwrap();
        let biomes = biomes.as_ref().unwrap();
        assert_eq!(biomes[1].get(1, 1, 1), Biome::SWAMP.id);
        assert_eq!(biomes[1].get(2, 1, 1), Biome::DESERT.id);
    }
    let light = lock(&chunk.light_engine);
    for y in 0..16 {
        assert_eq!(light.block_light[1].get(3, y, 7), y as u8);
        assert_eq!(light.sky_light[2].get(3, y, 7), y as u8);
    }
    let heights = lock(&chunk.heightmap);
    let top = |x| heights.get(crate::chunk::ChunkHeightmapType::WorldSurface, x, 1, DEEP);
    assert_eq!([1, 2, 3, 5].map(top), [DEEP, -65, -64, 80]);
}

/// Every load is one in the Overworld, and every save has the sections below it.
#[test]
fn every_format_keeps_the_sections_below_the_dimension() {
    let reloads: [&[Reload]; 6] = [
        &[anvil, anvil],
        &[pump, pump],
        &[pump, anvil, pump],
        &[converted_to_anvil],
        &[converted_to_pump],
        &[converted_to_pump, converted_to_anvil],
    ];
    for block_biomes in [true, false] {
        for reloads in reloads {
            let mut chunk = deep_chunk(block_biomes);
            for reload in reloads {
                let active = chunk.fitted(&OVERWORLD).unwrap();
                assert_overworld(&active);
                assert!(active.fitted(&OVERWORLD).is_none());
                chunk = reload(&active);
            }
            assert_whole(&chunk, block_biomes);
        }
    }
}

/// The write of a save reads a copy of the chunk.
#[test]
fn the_copy_of_a_save_has_the_sections_below_the_dimension() {
    for block_biomes in [true, false] {
        let active = deep_chunk(block_biomes).fitted(&OVERWORLD).unwrap();
        for reload in [anvil, pump] {
            assert_whole(&reload(&active.copy_for_save()), block_biomes);
        }
    }
}

/// The server computes the block biomes of a chunk that a pump file has without them. The Anvil
/// layout then has block biomes in every section.
#[test]
fn block_biomes_of_the_active_part_leave_the_lower_biomes() {
    let chunk = deep_chunk(false);
    let raw = NbtTag::String("minecraft:cavern".into());
    chunk
        .section
        .unread
        .put(PaletteLayer::NoiseBiomes, 2, 0, raw.clone());
    let active = chunk.fitted(&OVERWORLD).unwrap();
    let swamp = vec![SectionBiomePalette::Homogeneous(Biome::SWAMP.id); 24];
    *active.section.block_biomes.write().unwrap() = Some(swamp.into());
    let saved = anvil(&active);
    let biomes = saved.section.block_biomes.read().unwrap();
    let biomes = [1, 2, 4].map(|section| biomes.as_ref().unwrap()[section].get(9, 9, 9));
    assert_eq!(
        biomes,
        [Biome::DESERT.id, Biome::PLAINS.id, Biome::SWAMP.id]
    );
    let kept = [0, 9].map(|x| {
        let index = PaletteLayer::BlockBiomes.index(x, 0, 0);
        saved
            .section
            .unread
            .get(PaletteLayer::BlockBiomes, 2, index)
    });
    assert_eq!(kept, [Some(raw), None]);
}

/// A dimension that starts above every saved section.
#[test]
fn a_chunk_that_is_all_below_its_dimension_stays_in_the_save() {
    let mut chunk = ChunkData::empty(0, 0);
    chunk.section = ChunkSections::new(2, DEEP);
    let stone = Block::STONE.default_state.id;
    chunk.set_block_absolute_y(1, -100, 1, stone);
    let active = chunk.fitted(&OVERWORLD).unwrap();
    assert_eq!((active.section.min_y, active.section.count), (-64, 24));
    active.set_block_absolute_y(1, 0, 1, stone);
    for reload in [anvil, pump] {
        let saved = reload(&active);
        assert_eq!((saved.section.min_y, saved.section.count), (DEEP, 28));
        let blocks = [-100, 0].map(|y| saved.section.get_block_absolute_y(1, y, 1));
        assert_eq!(blocks, [Some(stone); 2]);
    }
}

/// The dimension is deeper and higher than the saved chunk. Vanilla
/// `ChunkAccess.replaceMissingSections` gives the missing sections air and the default biome.
#[test]
fn missing_sections_are_empty_and_the_saved_ones_keep_their_place() {
    let _ = dynamic::freeze();
    let mut chunk = ChunkData::empty(0, 0);
    chunk.section = ChunkSections::new(4, 0);
    let stone = Block::STONE.default_state.id;
    chunk.set_block_absolute_y(1, 20, 1, stone);
    let placeholder = dynamic::unknown_block().unwrap().default_state.id;
    chunk.set_block_absolute_y(2, 20, 2, placeholder);
    assert!(chunk.section.put_unread_block(2, 20, 2, lamp()));
    lock(&chunk.post_processing).mark(1, 4, PostProcessing::pack(1, 20, 2));
    let desert = vec![BiomePalette::Homogeneous(Biome::DESERT.id); 4];
    *chunk.section.biome_sections.write().unwrap() = desert.into();
    lock(&chunk.light_engine).sky_light = [
        layered_light(),
        LightContainer::Empty(0),
        LightContainer::Empty(0),
        layered_light(),
    ]
    .into();
    chunk.light_populated.store(true, Ordering::Relaxed);
    chunk
        .block_ticks
        .schedule_tick(&tick(&Block::STONE, 20), 0, 0);
    // An entry of the pump format that waits for a section: it counts from the lowest one.
    let mut waiting = NbtCompound::new();
    waiting.put_int("Section", 1);
    let waiting = NbtTag::Compound(waiting);
    lock(&chunk.preserved_tags).put_list("IronPumpkinUnreadPalettes", vec![waiting]);

    let active = chunk.fitted(&OVERWORLD).unwrap();
    let section = &active.section;
    assert_eq!((section.min_y, section.count), (-64, 24));
    assert!(section.below.is_none());
    let air = Some(Block::AIR.default_state.id);
    let blocks = [-64, 20, 300].map(|y| section.get_block_absolute_y(1, y, 1));
    assert_eq!(blocks, [air, Some(stone), air]);
    assert_eq!(section.unread_block(2, 20, 2), Some(lamp()));
    let biomes = [-1, 0, 63, 64].map(|y| section.get_rough_biome_absolute_y(1, y, 1).unwrap());
    let (plains, desert) = (Biome::PLAINS.id, Biome::DESERT.id);
    assert_eq!(biomes, [plains, desert, desert, plains]);
    assert_eq!(marks(&active), [BlockPos::new(1, 20, 2)]);
    assert_eq!(active.block_ticks.to_vec().len(), 1);
    let light = lock(&active.light_engine);
    // The lowest layer of the saved light goes on downwards, and the open sky upwards.
    assert_eq!(
        [0, 3].map(|section| light.sky_light[section].get(3, 9, 7)),
        [0, 0]
    );
    assert_eq!(light.sky_light[7].get(3, 9, 7), 9);
    assert_eq!(
        [8, 23].map(|section| light.sky_light[section].get(3, 9, 7)),
        [15, 15]
    );
    drop(light);
    let preserved = lock(&active.preserved_tags);
    let waiting = &preserved.get_list("IronPumpkinUnreadPalettes").unwrap()[0];
    assert_eq!(
        waiting.extract_compound().unwrap().get_int("Section"),
        Some(5)
    );
    drop(preserved);
    let saved = anvil(&active);
    assert_eq!((saved.section.min_y, saved.section.count), (-64, 24));
    assert_eq!(saved.section.get_block_absolute_y(1, 20, 1), Some(stone));
}

/// The sky light below the saved sections is the lowest layer of them, column by column.
#[test]
fn the_lowest_light_layer_repeats() {
    let mut light = LightContainer::new_filled(2);
    light.set(3, 0, 7, 11);
    light.set(3, 1, 7, 5);
    let below = repeat_lowest_layer(&light);
    for y in 0..16 {
        assert_eq!([below.get(3, y, 7), below.get(4, y, 7)], [11, 2]);
    }
}

fn bounds(min_y: i32, height: i32) -> Dimension {
    let mut dimension = OVERWORLD;
    (dimension.min_y, dimension.height) = (min_y, height);
    dimension
}

/// The dimension loses depth twice, with an edit and a save in each state.
#[test]
fn a_second_loss_of_depth_keeps_both_parts() {
    let stone = Block::STONE.default_state.id;
    for reload in [anvil as Reload, pump] {
        for block_biomes in [true, false] {
            let active = deep_chunk(block_biomes).fitted(&OVERWORLD).unwrap();
            active.set_block_absolute_y(7, -40, 7, stone);
            // Also without a reload between: a chunk in memory that already has a lower part.
            for saved in [reload(&active), active] {
                let higher = saved.fitted(&bounds(0, 320)).unwrap();
                assert_eq!((higher.section.min_y, higher.section.count), (0, 20));
                higher.set_block_absolute_y(7, 30, 7, stone);
                let back = reload(&higher).fitted(&OVERWORLD).unwrap();
                assert_overworld(&back);
                let whole = reload(&back);
                assert_whole(&whole, block_biomes);
                let blocks = [-40, 30].map(|y| whole.section.get_block_absolute_y(7, y, 7));
                assert_eq!(blocks, [Some(stone); 2]);
            }
        }
    }
}

/// The saved bottom is lower and the saved top is higher than the dimension.
#[test]
fn a_chunk_lower_and_higher_than_its_dimension_keeps_both_ends() {
    let stone = Block::STONE.default_state.id;
    let mut chunk = ChunkData::empty(0, 0);
    chunk.section = ChunkSections::new(33, DEEP);
    for y in [-128, -65, -64, 319, 320, 390] {
        chunk.set_block_absolute_y(1, y, 1, stone);
    }
    let light = (0..33).map(|_| layered_light()).collect();
    lock(&chunk.light_engine).sky_light = light;
    chunk.light_populated.store(true, Ordering::Relaxed);
    for reload in [anvil as Reload, pump] {
        let active = chunk.fitted(&OVERWORLD).unwrap();
        assert_eq!((active.section.min_y, active.section.count), (-64, 29));
        let saved = reload(&active);
        assert_eq!((saved.section.min_y, saved.section.count), (DEEP, 33));
        let blocks =
            [-128, -65, -64, 319, 320, 390].map(|y| saved.section.get_block_absolute_y(1, y, 1));
        assert_eq!(blocks, [Some(stone); 6]);
        let light = lock(&saved.light_engine);
        for section in 0..33 {
            assert_eq!(
                light.sky_light[section].get(3, 9, 7),
                9,
                "section {section}"
            );
        }
    }
}

/// A file whose section list has holes, one in each part.
#[test]
fn holes_in_the_section_list_do_not_move_a_section() {
    let bytes = deep_chunk(true).to_bytes().unwrap();
    let mut cursor = std::io::Cursor::new(&bytes[..]);
    let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::from_file(&mut cursor);
    let mut root = pumpkin_nbt::Nbt::read(&mut reader).unwrap().root_tag;
    let Some(NbtTag::List(sections)) = root.child_tags.get_mut("sections") else {
        panic!("no sections");
    };
    let before = sections.len();
    sections.retain(|section| {
        let y = section.extract_compound().unwrap().get_byte("Y").unwrap();
        ![-8, 0].contains(&y)
    });
    assert_eq!(sections.len(), before - 2);
    let bytes = pumpkin_nbt::Nbt::from(root).try_write().unwrap();
    let chunk = ChunkData::from_bytes(&bytes, ORIGIN).unwrap();
    let active = chunk.fitted(&OVERWORLD).unwrap();
    assert_overworld(&active);
    let saved = anvil(&active);
    let stone = Some(Block::STONE.default_state.id);
    let air = Some(Block::AIR.default_state.id);
    let blocks = [(1, DEEP), (2, -65), (3, -64), (5, 80)];
    let blocks = blocks.map(|(x, y)| saved.section.get_block_absolute_y(x, y, 1));
    assert_eq!(blocks, [air, stone, stone, stone]);
}

/// Saves run beside edits of the active part. Each save has the whole lower part.
#[test]
fn saves_beside_edits_keep_the_lower_part() {
    let active = deep_chunk(true).fitted(&OVERWORLD).unwrap();
    let stop = AtomicBool::new(false);
    std::thread::scope(|scope| {
        scope.spawn(|| {
            let states = [Block::STONE, Block::AIR].map(|block| block.default_state.id);
            for turn in 0usize.. {
                if stop.load(Ordering::Relaxed) {
                    break;
                }
                active.set_block_absolute_y(9, 100, 9, states[turn % 2]);
                lock(&active.light_engine).sky_light[3] = LightContainer::Empty(0);
            }
        });
        for _ in 0..40 {
            assert_whole(&anvil(&active), true);
            assert_whole(&pump(&active), true);
        }
        stop.store(true, Ordering::Relaxed);
    });
}
