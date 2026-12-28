//! A saved entity below the bottom of its dimension, after the dimension lost depth.

use super::*;
use pumpkin_config::chunk::{AnvilChunkConfig, ChunkConfig};
use pumpkin_data::Block;
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::chunk::{
    ChunkSections,
    io::{FileIO, LoadedData},
};
use std::{
    path::PathBuf,
    time::{Duration, Instant},
};

const DEEP: i32 = -128;
/// The chunk with the lost part, away from the world spawn.
const FAR: Vector2<i32> = Vector2::new(40, 40);
const CART: Vector3<f64> = Vector3::new(644.5, -100.0, 645.5);
const UNDER_CART: BlockPos = BlockPos::new(644, -101, 645);
const ON_TOP: BlockPos = BlockPos::new(644, 90, 645);

fn dimension(min_y: i32) -> Dimension {
    let mut dimension = Dimension::OVERWORLD;
    dimension.height += dimension.min_y - min_y;
    dimension.min_y = min_y;
    dimension
}

/// A world of its own with its bottom at `min_y`.
async fn open(
    folder: &tempfile::TempDir,
    format: &ChunkConfig,
    min_y: i32,
) -> Result<(Arc<Server>, Arc<World>), Box<dyn std::error::Error>> {
    let server =
        test_support::server_with(folder, |config| config.world.chunk = format.clone()).await?;
    let world = server.create_world("arena".to_owned(), dimension(min_y));
    assert_eq!(world.min_y, min_y);
    Ok((server, world))
}

/// Saves a finished chunk that reaches down to [`DEEP`].
async fn save_deep_terrain(world: &Arc<World>) -> TestResult {
    let mut chunk = ChunkData::empty(FAR.x, FAR.y);
    chunk.section = ChunkSections::new(28, DEEP);
    let stone = Block::STONE.default_state.id;
    chunk.set_block_absolute_y(4, UNDER_CART.0.y, 5, stone);
    chunk.light_populated.store(true, SeqCst);
    chunk.mark_dirty(true);
    let level = &world.level;
    let chunks = vec![(FAR, Arc::new(chunk))];
    let saved = level.chunk_saver.save_chunks(&level.level_folder, chunks);
    saved.await?;
    level.chunk_saver.flush_all().await;
    Ok(())
}

async fn activate(world: &Arc<World>) {
    let chunk = world.level.get_entity_chunk(FAR).await;
    world.activate_entity_chunk(&chunk);
    assert!(chunk.live.load(SeqCst));
}

/// Loads the terrain and the entities of [`FAR`] from the disk.
async fn load(world: &Arc<World>) {
    world.set_chunk_forced(FAR, true);
    let deadline = Instant::now() + Duration::from_secs(180);
    while !world.level.is_chunk_loaded(&FAR) {
        assert!(Instant::now() < deadline, "the forced chunk did not load");
        tokio::time::sleep(Duration::from_millis(10)).await;
    }
    activate(world).await;
}

fn cart_record(uuid: Uuid) -> NbtCompound {
    let mut item = NbtCompound::new();
    item.put_string("id", "minecraft:diamond".to_owned());
    item.put_int("count", 64);
    item.put_byte("Slot", 0);
    let mut cart = record("minecraft:chest_minecart", uuid);
    cart.put_list("Pos", [CART.x, CART.y, CART.z].map(NbtTag::Double).to_vec());
    cart.put_list("Items", vec![NbtTag::Compound(item)]);
    cart
}

fn count(records: &[NbtCompound], uuid: Uuid) -> usize {
    let mut uuids = Vec::new();
    for record in records {
        entity_record_uuids(record, &mut uuids);
    }
    uuids.iter().filter(|other| **other == uuid).count()
}

async fn in_chunk(world: &Arc<World>, uuid: Uuid) -> usize {
    let chunk = world.level.get_entity_chunk(FAR).await;
    let data = chunk.data.lock().unwrap();
    count(&data, uuid)
}

/// The copies in the arena after a crash now.
async fn in_arena(
    folder: &tempfile::TempDir,
    format: &ChunkConfig,
    uuid: Uuid,
) -> Result<usize, Box<dyn std::error::Error>> {
    let image = tempfile::tempdir()?;
    copy_files(folder.path(), image.path())?;
    let (server, world) = open(&image, format, -64).await?;
    let copies = in_chunk(&world, uuid).await;
    server.shutdown().await;
    Ok(copies)
}

/// The depth goes, and comes back after two saves, an unload and two loads.
async fn a_cart_waits_for_the_depth(format: ChunkConfig, listens: bool) -> TestResult {
    let folder = tempfile::tempdir()?;
    let uuid = Uuid::new_v4();
    let (server, world) = open(&folder, &format, DEEP).await?;
    save_deep_terrain(&world).await?;
    load(&world).await;
    let cart = load_entity_from_nbt(&cart_record(uuid), CART, &world).ok_or("no cart")?;
    assert!(world.spawn_entity(cart));
    server.save_all().await?;
    server.shutdown().await;
    let mut seen = vec![in_arena(&folder, &format, uuid).await?];

    let (server, world) = open(&folder, &format, -64).await?;
    if listens {
        // With a handler, the activation takes the records in two steps.
        cancel_spawns(&server, &EntityType::COW);
    }
    load(&world).await;
    let mut live = vec![live_copies(&world, uuid)];
    for _ in 0..2 {
        world.set_block_state(
            &ON_TOP,
            Block::STONE.default_state.id,
            pumpkin_world::world::BlockFlags::empty(),
        );
        server.save_all().await?;
        seen.push(in_arena(&folder, &format, uuid).await?);
    }
    let chunks = std::iter::once(FAR).collect();
    server.saves.unload(&world, chunks).await;
    server.save_all().await?;
    seen.push(in_arena(&folder, &format, uuid).await?);
    activate(&world).await;
    live.push(live_copies(&world, uuid));
    server.save_all().await?;
    seen.push(in_arena(&folder, &format, uuid).await?);
    server.shutdown().await;

    let (server, world) = open(&folder, &format, -64).await?;
    load(&world).await;
    live.push(live_copies(&world, uuid));
    server.shutdown().await;
    seen.push(in_arena(&folder, &format, uuid).await?);
    assert_eq!(live, [0; 3], "live without the depth");
    assert_eq!(seen, [1; 6], "saved without the depth");

    let (server, world) = open(&folder, &format, DEEP).await?;
    load(&world).await;
    let stone = Block::STONE.id;
    let blocks = [UNDER_CART, ON_TOP].map(|pos| world.get_block(&pos).id);
    assert_eq!(blocks, [stone; 2], "the terrain with the depth back");
    assert_eq!(live_copies(&world, uuid), 1);
    let cart = live_entity(&world, uuid).ok_or("the cart did not come back")?;
    assert_eq!(cart.get_entity().pos.load(), CART);
    let mut nbt = NbtCompound::new();
    EntityBase::write_nbt(cart.as_ref(), &mut nbt);
    let items = nbt.get_list("Items").ok_or("no items")?;
    let item = items[0].extract_compound().ok_or("no item")?;
    assert_eq!((items.len(), item.get_int("count")), (1, Some(64)));
    server.save_all().await?;
    server.shutdown().await;
    assert_eq!(in_arena(&folder, &format, uuid).await?, 1);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cart_below_the_dimension_waits_in_anvil() -> TestResult {
    a_cart_waits_for_the_depth(ChunkConfig::Anvil(AnvilChunkConfig::default()), false).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cart_below_the_dimension_waits_in_linear() -> TestResult {
    a_cart_waits_for_the_depth(ChunkConfig::Linear, true).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cart_below_the_dimension_waits_in_pump() -> TestResult {
    a_cart_waits_for_the_depth(ChunkConfig::Pump, false).await
}

/// An entity that falls out of the world while it is live follows vanilla: only a record of the
/// lost part waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_entity_below_a_chunk_without_a_lost_part_goes_live() -> TestResult {
    let folder = tempfile::tempdir()?;
    let format = ChunkConfig::default();
    let uuid = Uuid::new_v4();
    let (server, world) = open(&folder, &format, -64).await?;
    load(&world).await;
    let chunk = world.level.get_entity_chunk(FAR).await;
    server
        .saves
        .unload(&world, std::iter::once(FAR).collect())
        .await;
    chunk.data.lock().unwrap().push(cart_record(uuid));
    activate(&world).await;
    let live = live_copies(&world, uuid);
    server.shutdown().await;
    assert_eq!(live, 1);
    Ok(())
}

/// The player joins at the world spawn once, and its ride is a record of its chunk from then on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rider_below_the_dimension_joins_without_its_ride() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    save_deep_terrain(&world).await?;
    server.shutdown().await;

    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (old, mut peer) = test_support::java_sound_recipient(&server, &world, "Miner")?;
    tokio::spawn(async move { tokio::io::copy(&mut peer, &mut tokio::io::sink()).await });
    let (id, uuid) = (old.gameprofile.id, Uuid::new_v4());
    old.has_played_before.store(true, SeqCst);
    old.remove(true).await;
    old.save_on_disconnect(&server).await;
    // Until this save the join takes the state from memory, and the edit of the file has no effect.
    server.save_all().await?;
    let storage = &server.player_data_storage;
    let mut data = storage.load_data(&id)?.ok_or("no player file")?;
    data.put_list("Pos", [CART.x, CART.y, CART.z].map(NbtTag::Double).to_vec());
    let mut root_vehicle = NbtCompound::new();
    root_vehicle.put_uuid("Attach", uuid);
    root_vehicle.put_compound("Entity", cart_record(uuid));
    data.put_compound("RootVehicle", root_vehicle);
    PlayerDataStorage::new(storage.data_path(), true).save_player_data(&id, data)?;

    let copies = async || -> Result<[usize; 2], Box<dyn std::error::Error>> {
        let (_image, server, world) = after_a_crash(&folder).await?;
        let file = server.player_data_storage.load_data(&id)?;
        let ride = file.as_ref().and_then(saved_ride);
        let in_file = ride.map_or(0, |ride| count(std::slice::from_ref(ride), uuid));
        let copies = [in_file, in_chunk(&world, uuid).await];
        server.shutdown().await;
        Ok(copies)
    };
    // The generation of these chunks can take longer than the join below waits.
    let level = server.level_info.load();
    let spawn = Vector2::new(level.spawn_x >> 4, level.spawn_z >> 4);
    for pos in [FAR, spawn] {
        world.level.get_or_fetch_chunk(pos, |_| ()).await;
    }
    let (joined, _, _) = server
        .add_player(old.client.clone(), old.gameprofile.clone(), None)
        .ok_or("the player did not join")?;
    let join = world.spawn_java_player(&server.basic_config, &joined, &server);
    // The client does not answer.
    let _ = tokio::time::timeout(Duration::from_secs(10), join).await;
    joined.load_and_spawn_parent_vehicle();

    let position = joined.get_entity().pos.load();
    assert!(position.y >= -64.0, "joined at {position:?}");
    assert!(joined.get_entity().get_vehicle().is_none());
    let mut seen = vec![copies().await?];
    let mut live = vec![live_copies(&world, uuid)];
    for _ in 0..2 {
        server.save_all().await?;
        seen.push(copies().await?);
    }
    load(&world).await;
    live.push(live_copies(&world, uuid));
    server.save_all().await?;
    seen.push(copies().await?);

    joined.remove(true).await;
    joined.save_on_disconnect(&server).await;
    let file = server.player_data_storage.load_data(&id)?;
    let file = file.ok_or("no player file")?;
    server.shutdown().await;
    seen.push(copies().await?);
    assert_eq!(live, [0; 2]);
    // `[player file, chunk]`: the file holds the ride until the first save.
    assert_eq!(seen, [[1, 0], [0, 1], [0, 1], [0, 1], [0, 1]]);
    assert!(!file.has("RootVehicle"));
    let saved = file.get_list("Pos").ok_or("no position")?;
    assert_eq!(saved[1].extract_double(), Some(position.y));
    Ok(())
}

fn at(kind: &str, uuid: Uuid, y: f64) -> NbtCompound {
    let mut nbt = record(kind, uuid);
    nbt.put_list("Pos", [CART.x, y, CART.z].map(NbtTag::Double).to_vec());
    nbt
}

async fn unload(server: &Arc<Server>, world: &Arc<World>, pos: Vector2<i32>) {
    let chunks = std::iter::once(pos).collect();
    server.saves.unload(world, chunks).await;
}

/// The root decides for the whole ride, and each entity has one copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ride_across_the_bottom_stays_whole() -> TestResult {
    let folder = tempfile::tempdir()?;
    let format = ChunkConfig::default();
    let (server, world) = open(&folder, &format, -64).await?;
    save_deep_terrain(&world).await?;
    load(&world).await;
    let mut seen = Vec::new();
    for (root_y, rider_y) in [(-100.0, 70.0), (70.0, -100.0)] {
        unload(&server, &world, FAR).await;
        let uuids = [Uuid::new_v4(), Uuid::new_v4()];
        let mut boat = at("minecraft:oak_boat", uuids[0], root_y);
        let rider = at("minecraft:pig", uuids[1], rider_y);
        boat.put_list("Passengers", vec![NbtTag::Compound(rider)]);
        let chunk = world.level.get_entity_chunk(FAR).await;
        chunk.data.lock().unwrap().push(boat);
        activate(&world).await;
        let live = uuids.map(|uuid| live_copies(&world, uuid));
        server.save_all().await?;
        let mut saved = [0; 2];
        for (saved, uuid) in saved.iter_mut().zip(uuids) {
            *saved = in_arena(&folder, &format, uuid).await?;
        }
        seen.push((live, saved));
    }
    server.shutdown().await;
    assert_eq!(seen, [([0; 2], [1; 2]), ([1; 2], [1; 2])]);
    Ok(())
}

/// A live entity that an unload saves during its fall is a record of the lost part from then on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_falling_entity_has_one_copy() -> TestResult {
    let folder = tempfile::tempdir()?;
    let format = ChunkConfig::default();
    let (server, world) = open(&folder, &format, -64).await?;
    save_deep_terrain(&world).await?;
    load(&world).await;
    let uuid = Uuid::new_v4();
    let place = Vector3::new(CART.x, -80.0, CART.z);
    let pig = load_entity_from_nbt(&at("minecraft:pig", uuid, -80.0), place, &world);
    assert!(world.spawn_entity(pig.ok_or("no pig")?));
    let mut seen = vec![live_copies(&world, uuid)];
    unload(&server, &world, FAR).await;
    activate(&world).await;
    seen.push(live_copies(&world, uuid));
    server.save_all().await?;
    seen.push(in_arena(&folder, &format, uuid).await?);
    server.shutdown().await;
    // Live before the unload, live after the reload, saved.
    assert_eq!(seen, [1, 0, 1]);
    Ok(())
}

/// The chunk that holds the record has no lost part, the chunk of its position has one. The record
/// stays where it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_record_in_the_wrong_chunk_stays_inactive() -> TestResult {
    let folder = tempfile::tempdir()?;
    let format = ChunkConfig::default();
    let next = Vector2::new(FAR.x + 1, FAR.y);
    let (server, world) = open(&folder, &format, -64).await?;
    save_deep_terrain(&world).await?;
    load(&world).await;
    world.level.get_or_fetch_chunk(next, |_| ()).await;
    unload(&server, &world, next).await;
    let uuid = Uuid::new_v4();
    let chunk = world.level.get_entity_chunk(next).await;
    let cart = at("minecraft:chest_minecart", uuid, CART.y);
    // The chunk of this one is not loaded, and the activation does not load it.
    let (far_uuid, far_x) = (Uuid::new_v4(), CART.x + 16_000.0);
    let mut far_cart = at("minecraft:chest_minecart", far_uuid, CART.y);
    let place = [far_x, CART.y, CART.z].map(NbtTag::Double);
    far_cart.put_list("Pos", place.to_vec());
    chunk.data.lock().unwrap().extend([cart, far_cart]);
    world.activate_entity_chunk(&chunk);
    let live = [uuid, far_uuid].map(|uuid| live_copies(&world, uuid));
    let far = Vector2::new(far_x as i32 >> 4, FAR.y);
    assert!(!world.level.is_chunk_loaded(&far));
    server.save_all().await?;
    server.shutdown().await;
    assert_eq!(live, [0; 2], "live in the void");
    let (server, world) = open(&folder, &format, -64).await?;
    let chunk = world.level.get_entity_chunk(next).await;
    let in_next = [uuid, far_uuid].map(|uuid| count(&chunk.data.lock().unwrap(), uuid));
    assert_eq!((in_next, in_chunk(&world, uuid).await), ([1; 2], 0));
    server.shutdown().await;
    Ok(())
}

/// The carts with items: a second copy can have another UUID.
fn filled_carts<'a>(records: impl Iterator<Item = &'a NbtCompound>) -> usize {
    records.filter(|record| record.has("Items")).count()
}

/// The copies after a crash now: `[terrain chunk, entity chunk]`.
async fn in_both(
    folder: &tempfile::TempDir,
    format: &ChunkConfig,
) -> Result<[usize; 2], Box<dyn std::error::Error>> {
    let image = tempfile::tempdir()?;
    copy_files(folder.path(), image.path())?;
    let (server, world) = open(&image, format, -64).await?;
    let level = &world.level;
    let (send, mut receive) = tokio::sync::mpsc::channel(1);
    let saver = &level.chunk_saver;
    saver.fetch_chunks(&level.level_folder, &[FAR], send).await;
    let Some(LoadedData::Loaded(terrain)) = receive.recv().await else {
        return Err("no terrain".into());
    };
    // Each guard ends in its block: the shutdown takes these locks too.
    let queued = {
        let tags = terrain.preserved_tags.lock().unwrap();
        let records = tags.get_list("entities").unwrap_or_default().iter();
        filled_carts(records.filter_map(NbtTag::extract_compound))
    };
    let chunk = level.get_entity_chunk(FAR).await;
    let saved = {
        let records = chunk.data.lock().unwrap();
        filled_carts(records.iter())
    };
    server.shutdown().await;
    Ok([queued, saved])
}

/// Saves a half generated deeper chunk. It holds its structure entities until the spawn stage.
async fn save_half_generated(world: &Arc<World>, entity: NbtCompound) -> TestResult {
    let mut chunk = ChunkData::empty(FAR.x, FAR.y);
    chunk.section = ChunkSections::new(28, DEEP);
    chunk.status = pumpkin_data::chunk::ChunkStatus::Features;
    let stone = Block::STONE.default_state.id;
    chunk.set_block_absolute_y(4, UNDER_CART.0.y, 5, stone);
    let queue = vec![NbtTag::Compound(entity)];
    let tags = &chunk.preserved_tags;
    tags.lock().unwrap().put_list("entities", queue);
    chunk.mark_dirty(true);
    let level = &world.level;
    let chunks = vec![(FAR, Arc::new(chunk))];
    let saved = level.chunk_saver.save_chunks(&level.level_folder, chunks);
    saved.await?;
    level.chunk_saver.flush_all().await;
    Ok(())
}

/// Starts from the files as a crash now leaves them, and loads and saves the chunk again. Gives the
/// live copies and the saved ones.
async fn restarted(
    folder: &tempfile::TempDir,
    format: &ChunkConfig,
    uuid: Uuid,
) -> Result<(usize, [usize; 2]), Box<dyn std::error::Error>> {
    let image = tempfile::tempdir()?;
    copy_files(folder.path(), image.path())?;
    let (server, world) = open(&image, format, -64).await?;
    load(&world).await;
    let live = live_copies(&world, uuid);
    // The same entity with another UUID is a copy too.
    let place = live_entity(&world, uuid).map(|entity| entity.get_entity().pos.load());
    if let Some(place) = place {
        let entities = world.entities.load();
        let there = |entity: &&Arc<dyn EntityBase>| entity.get_entity().pos.load() == place;
        assert_eq!(entities.iter().filter(there).count(), 1);
    }
    server.save_all().await?;
    server.shutdown().await;
    Ok((live, in_both(&image, format).await?))
}

async fn a_structure_cart_waits_for_the_depth(format: ChunkConfig) -> TestResult {
    let folder = tempfile::tempdir()?;
    let uuid = Uuid::new_v4();
    let (server, world) = open(&folder, &format, -64).await?;
    save_half_generated(&world, cart_record(uuid)).await?;
    assert_eq!(in_both(&folder, &format).await?, [1, 0]);

    load(&world).await;
    let mut live = vec![live_copies(&world, uuid)];
    server.save_all().await?;
    // The save writes the entities first. A crash before the terrain follows runs the spawn stage
    // again.
    assert_eq!(in_both(&folder, &format).await?[1], 1);
    assert_eq!(restarted(&folder, &format, uuid).await?, (0, [0, 1]));
    unload(&server, &world, FAR).await;
    server.save_all().await?;
    let mut saved = vec![in_both(&folder, &format).await?[1]];
    activate(&world).await;
    live.push(live_copies(&world, uuid));
    server.save_all().await?;
    saved.push(in_both(&folder, &format).await?[1]);
    server.shutdown().await;
    assert_eq!((live, saved), (vec![0; 2], vec![1; 2]));
    assert_eq!(in_both(&folder, &format).await?, [0, 1]);

    let (server, world) = open(&folder, &format, DEEP).await?;
    load(&world).await;
    assert_eq!(live_copies(&world, uuid), 1);
    let cart = live_entity(&world, uuid).ok_or("the cart did not come back")?;
    assert_eq!(cart.get_entity().pos.load(), CART);
    let mut nbt = NbtCompound::new();
    EntityBase::write_nbt(cart.as_ref(), &mut nbt);
    let items = nbt.get_list("Items").ok_or("no items")?;
    let item = items[0].extract_compound().ok_or("no item")?;
    assert_eq!((items.len(), item.get_int("count")), (1, Some(64)));
    server.save_all().await?;
    server.shutdown().await;
    assert_eq!(in_both(&folder, &format).await?, [0, 1]);
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_structure_cart_below_the_dimension_waits_in_anvil() -> TestResult {
    a_structure_cart_waits_for_the_depth(ChunkConfig::Anvil(AnvilChunkConfig::default())).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_structure_cart_below_the_dimension_waits_in_pump() -> TestResult {
    a_structure_cart_waits_for_the_depth(ChunkConfig::Pump).await
}

/// A crash after the save of the spawned entity and before the save of its terrain.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_structure_entity_has_one_copy_after_a_crash() -> TestResult {
    let folder = tempfile::tempdir()?;
    let format = ChunkConfig::default();
    let uuid = Uuid::new_v4();
    let (server, world) = open(&folder, &format, -64).await?;
    let mut cart = cart_record(uuid);
    cart.put_list("Pos", [CART.x, 300.0, CART.z].map(NbtTag::Double).to_vec());
    save_half_generated(&world, cart).await?;
    let crashed = tempfile::tempdir()?;
    copy_files(folder.path(), crashed.path())?;
    load(&world).await;
    assert_eq!(live_copies(&world, uuid), 1);
    server.shutdown().await;
    assert_eq!(in_both(&folder, &format).await?, [0, 1]);

    // The entity chunks of the end beside the terrain of the start.
    let entities = |root: &tempfile::TempDir| -> Result<PathBuf, Box<dyn std::error::Error>> {
        let mut folders = vec![root.path().to_path_buf()];
        while let Some(folder) = folders.pop() {
            for entry in std::fs::read_dir(&folder)? {
                let path = entry?.path();
                if path.is_dir() {
                    let in_arena = path.components().any(|part| part.as_os_str() == "arena");
                    if in_arena && path.ends_with("entities") {
                        return Ok(path);
                    }
                    folders.push(path);
                }
            }
        }
        Err("no entity folder".into())
    };
    let from = entities(&folder)?;
    let to = crashed.path().join(from.strip_prefix(folder.path())?);
    std::fs::create_dir_all(&to)?;
    copy_files(&from, &to)?;
    assert_eq!(in_both(&crashed, &format).await?, [1, 1]);
    assert_eq!(restarted(&crashed, &format, uuid).await?, (1, [0, 1]));
    Ok(())
}
