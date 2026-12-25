//! A saved chunk whose lowest section is not the lowest one of its dimension: the data pack or the
//! mod that made the dimension deeper came or went. The client counts the sections of the chunk
//! packet from the bottom of the dimension (vanilla `LevelChunk.replaceWithPacketData`).
#![expect(clippy::unwrap_used, reason = "a test fails on the first error")]

use std::{
    path::Path,
    sync::{Arc, Weak},
    time::{Duration, Instant},
};

use arc_swap::ArcSwap;
use pumpkin_config::world::LevelConfig;
use pumpkin_core::{
    block::registry::default_registry,
    net::java::chunk_data::{CChunkData, ChunkLightExt, section_biomes},
    world::{World, WorldPortal},
};
use pumpkin_data::{Block, biome::Biome, dimension::Dimension};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_protocol::{ClientPacket, java::client::play::CLightUpdate};
use pumpkin_util::{
    math::{position::BlockPos, vector2::Vector2},
    version::JavaMinecraftVersion,
    world_seed::Seed,
};
use pumpkin_world::{
    chunk::{
        ChunkData, ChunkHeightmapType, ChunkSections,
        format::LightContainer,
        io::{Dirtiable, FileIO},
        palette::{BiomePalette, SectionBiomePalette},
    },
    level::Level,
    tick::{ScheduledTick, TickPriority},
    world::WorldPortalExt,
    world_info::LevelData,
};

const CHUNK: Vector2<i32> = Vector2::new(2, 2);
/// The top of the Overworld.
const TOP: i32 = 320;
/// The lowest y of the chunks from the deeper dimension.
const DEEP: i32 = -128;

const fn at(x: i32, y: i32, z: i32) -> BlockPos {
    BlockPos::new(CHUNK.x * 16 + x, y, CHUNK.y * 16 + z)
}

const CHEST: BlockPos = at(2, 70, 3);
const DEEP_CHEST: BlockPos = at(4, -100, 5);

fn world_in(folder: &Path, dimension: &Dimension) -> Arc<World> {
    let config = LevelConfig::default();
    let level = Level::from_root_folder(&config, folder.to_path_buf(), 0, dimension.clone());
    let world = Arc::new(World::load(
        level.unwrap(),
        Arc::new(ArcSwap::from_pointee(LevelData::default(Seed(0)))),
        dimension.clone(),
        default_registry(),
        Weak::new(),
    ));
    // Chunk generation needs the portal, as `Server::new` stores it.
    let portal: Arc<dyn WorldPortalExt> = Arc::new(WorldPortal(world.clone()));
    world.level.world_portal.store(Arc::new(Some(portal)));
    world
}

fn put_chest(chunk: &ChunkData, pos: BlockPos) {
    let local = pos.chunk_relative_position();
    let chest = Block::CHEST.default_state.id;
    chunk.set_block_absolute_y(local.x as usize, local.y, local.z as usize, chest);
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", "minecraft:chest".to_string());
    nbt.put_string("CustomName", format!("chest at {}", pos.0.y));
    nbt.put_int("x", pos.0.x);
    nbt.put_int("y", pos.0.y);
    nbt.put_int("z", pos.0.z);
    chunk
        .pending_block_entities
        .lock()
        .unwrap()
        .insert(pos, nbt);
}

/// A finished chunk with its lowest block at `bottom`. Each chunk has the same blocks, biomes and
/// light from y 0 on, and from y -64 on when it reaches so deep.
fn chunk_from(bottom: i32) -> ChunkData {
    let count = ((TOP - bottom) / 16) as usize;
    let mut chunk = ChunkData::empty(CHUNK.x, CHUNK.y);
    chunk.section = ChunkSections::new(count, bottom);
    let section_y = |index: usize| bottom + index as i32 * 16;

    // The sections below y 0 have the biome that a new section gets.
    let biome = |index| {
        if section_y(index) >= 0 {
            Biome::DESERT.id
        } else {
            Biome::PLAINS.id
        }
    };
    *chunk.section.biome_sections.write().unwrap() = (0..count)
        .map(|index| BiomePalette::Homogeneous(biome(index)))
        .collect();
    *chunk.section.block_biomes.write().unwrap() = Some(
        (0..count)
            .map(|index| SectionBiomePalette::Homogeneous(biome(index)))
            .collect(),
    );

    let light = |index| match section_y(index) {
        0 => LightContainer::new_filled(6),
        64 => LightContainer::new_filled(9),
        y if y > 64 => LightContainer::Empty(15),
        _ => LightContainer::Empty(0),
    };
    let mut engine = chunk.light_engine.lock().unwrap();
    engine.sky_light = (0..count).map(light).collect();
    engine.block_light = (0..count)
        .map(|index| match section_y(index) {
            0 => LightContainer::new_filled(4),
            DEEP => LightContainer::new_filled(13),
            _ => LightContainer::Empty(0),
        })
        .collect();
    drop(engine);
    chunk
        .light_populated
        .store(true, std::sync::atomic::Ordering::Relaxed);

    for (x, y) in [(1, 0), (5, 17), (9, 100)] {
        chunk.set_block_absolute_y(x, y, 1, Block::STONE.default_state.id);
    }
    put_chest(&chunk, CHEST);
    if bottom == DEEP {
        chunk.set_block_absolute_y(12, -64, 12, Block::STONE.default_state.id);
        chunk.set_block_absolute_y(13, -65, 13, Block::STONE.default_state.id);
        put_chest(&chunk, DEEP_CHEST);
        let tick = ScheduledTick {
            delay: 200,
            priority: TickPriority::Normal,
            position: DEEP_CHEST,
            value: &Block::REDSTONE_LAMP,
        };
        chunk.block_ticks.schedule_tick(&tick, 0, 0);
    }
    *chunk.heightmap.lock().unwrap() = chunk.calculate_heightmap();
    chunk.mark_dirty(true);
    chunk
}

/// Saves `chunk` in the world of `folder`, and loads that world in `dimension`.
async fn save_and_load(folder: &Path, chunk: ChunkData, dimension: &Dimension) -> Arc<World> {
    let world = world_in(folder, dimension);
    let level = &world.level;
    let saved = level
        .chunk_saver
        .save_chunks(&level.level_folder, vec![(CHUNK, Arc::new(chunk))]);
    saved.await.unwrap();
    level.chunk_saver.flush_all().await;
    load(&world).await;
    world
}

async fn load(world: &Arc<World>) {
    world.set_chunk_forced(CHUNK, true);
    let deadline = Instant::now() + Duration::from_secs(180);
    while !world.level.is_chunk_loaded(&CHUNK) {
        assert!(Instant::now() < deadline, "the forced chunk did not load");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
}

/// The chunk packet and the light packet of [`CHUNK`].
fn packets(world: &Arc<World>) -> (Vec<u8>, Vec<u8>) {
    let version = JavaMinecraftVersion::V_26_4.into();
    let read = |chunk: &Arc<ChunkData>| {
        let biomes = section_biomes(chunk, &world.level);
        let (mut terrain, mut light) = (Vec::new(), Vec::new());
        CChunkData::new(world, chunk, &biomes, true)
            .write_packet_data(&mut terrain, &version)
            .unwrap();
        CLightUpdate::from_chunk(chunk, true)
            .unwrap()
            .write_packet_data(&mut light, &version)
            .unwrap();
        (terrain, light)
    };
    // The biomes of the neighbours are not read: the chunk has its block biomes.
    let chunk = world.level.read_chunk_sync(&CHUNK, Arc::clone).unwrap();
    read(&chunk)
}

fn top_block(world: &Arc<World>, x: i32, z: i32) -> i32 {
    let bottom = world.dimension.min_y;
    let read = |chunk: &Arc<ChunkData>| {
        let heightmap = chunk.heightmap.lock().unwrap();
        heightmap.get(ChunkHeightmapType::WorldSurface, x, z, bottom)
    };
    world.level.read_chunk_sync(&CHUNK, read).unwrap()
}

/// The dimension was deeper. The client gets the chunk as if the lower sections did not exist, and
/// they are in the save with their chest and their tick when the depth returns.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chunk_from_a_deeper_dimension_is_sent_from_the_bottom_of_its_dimension() {
    let overworld = Dimension::OVERWORLD;
    let (normal, deep) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let reference = chunk_from(-64);
    reference.set_block_absolute_y(12, -64, 12, Block::STONE.default_state.id);
    let reference = save_and_load(normal.path(), reference, &overworld).await;
    let world = save_and_load(deep.path(), chunk_from(DEEP), &overworld).await;

    let ((terrain, light), (expected_terrain, expected_light)) =
        (packets(&world), packets(&reference));
    assert!(terrain == expected_terrain, "the chunk packet differs");
    assert!(light == expected_light, "the light packet differs");
    assert_eq!(top_block(&world, 12, 12), -64);
    // The only block of this column is below the dimension.
    assert_eq!(top_block(&world, 13, 13), -65);
    assert!(world.get_block_entity(&CHEST).is_some());
    assert!(world.get_block_entity(&DEEP_CHEST).is_none());
    assert_eq!(world.get_block(&DEEP_CHEST).id, Block::AIR.id);
    assert!(!world.is_block_tick_scheduled(&DEEP_CHEST, &Block::REDSTONE_LAMP));

    // A changed chunk goes to disk again.
    let changed = |chunk: &Arc<ChunkData>| {
        chunk.set_block_absolute_y(3, 90, 3, Block::STONE.default_state.id);
        chunk.mark_dirty(true);
    };
    world.level.read_chunk_sync(&CHUNK, changed).unwrap();
    world.level.shutdown().await;
    drop(world);
    reference.level.shutdown().await;

    let mut deeper = overworld;
    (deeper.min_y, deeper.height) = (DEEP, TOP - DEEP);
    let world = world_in(deep.path(), &deeper);
    assert_eq!(world.min_y, DEEP);
    load(&world).await;
    assert_eq!(world.get_block(&at(3, 90, 3)).id, Block::STONE.id);
    assert_eq!(world.get_block(&at(13, -65, 13)).id, Block::STONE.id);
    assert_eq!(world.get_block(&DEEP_CHEST).id, Block::CHEST.id);
    let chest = world.get_block_entity(&DEEP_CHEST).unwrap();
    let mut nbt = NbtCompound::new();
    chest.write_nbt(&mut nbt);
    assert_eq!(nbt.get_string("CustomName"), Some("chest at -100"));
    assert!(world.is_block_tick_scheduled(&DEEP_CHEST, &Block::REDSTONE_LAMP));
    world.level.shutdown().await;
}

/// The dimension became deeper. Vanilla `ChunkAccess.replaceMissingSections` puts empty sections
/// below the saved ones and generates nothing there.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_chunk_from_a_shallower_dimension_gets_empty_sections_at_its_bottom() {
    let overworld = Dimension::OVERWORLD;
    let (normal, shallow) = (tempfile::tempdir().unwrap(), tempfile::tempdir().unwrap());
    let reference = save_and_load(normal.path(), chunk_from(-64), &overworld).await;
    let world = save_and_load(shallow.path(), chunk_from(0), &overworld).await;

    let (terrain, _) = packets(&world);
    let (expected, expected_light) = packets(&reference);
    // The chunk packet ends with the light. The light packet has the same light after the chunk
    // position, which takes two bytes here.
    let before_light = expected.len() - (expected_light.len() - 2);
    assert!(
        terrain.get(..before_light) == Some(&expected[..before_light]),
        "the chunk packet differs"
    );
    // Vanilla `SkyLightSectionStorage.getLightValue` reads the lowest stored layer for the sections
    // below it.
    let sky_light = |chunk: &Arc<ChunkData>| {
        let light = chunk.light_engine.lock().unwrap();
        [0, 3, 4].map(|section| light.sky_light[section].get(7, 9, 7))
    };
    let sky_light = world.level.read_chunk_sync(&CHUNK, sky_light).unwrap();
    assert_eq!(sky_light, [6, 6, 6]);
    assert_eq!(top_block(&world, 1, 1), 0);
    assert_eq!(world.get_block(&at(1, -30, 1)).id, Block::AIR.id);
    let placed = |chunk: &Arc<ChunkData>| {
        chunk.set_block_absolute_y(1, -30, 1, Block::STONE.default_state.id);
        chunk.section.get_block_absolute_y(1, -30, 1)
    };
    let placed = world.level.read_chunk_sync(&CHUNK, placed).unwrap();
    assert_eq!(placed, Some(Block::STONE.default_state.id));
    world.level.shutdown().await;
    reference.level.shutdown().await;
}
