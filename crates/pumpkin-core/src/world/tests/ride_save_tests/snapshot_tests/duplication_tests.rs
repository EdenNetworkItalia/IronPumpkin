//! Counts items and experience over all files after a crash: the player files, the entity chunks,
//! the block entities and the data of the world.

use super::*;
use crate::block::entities::BlockEntity;
use crate::block::entities::chest::ChestBlockEntity;
use crate::block::entities::hopper::HopperBlockEntity;
use crate::entity::Entity;
use crate::entity::item::ItemEntity;
use crate::entity::player::advancement::AdvancementProgress;
use crate::plugin::EventRoHandler;
use crate::plugin::api::events::inventory::inventory_move_item::InventoryMoveItemEvent;
use crate::plugin::api::events::world::{world_load::WorldUnloadEvent, world_save::WorldSaveEvent};
use crate::plugin::{BoxFuture, EventHandler, EventPriority};
use crate::world::players::player_touch::touch_entities;
use pumpkin_data::Block;
use pumpkin_data::advancement_data::AdvancementRequirement;
use pumpkin_data::block_properties::{FacingHopper, HopperLikeProperties};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::{Advancement, BlockStateId};
use pumpkin_inventory::Inventory;
use pumpkin_inventory::screen_handler::ScreenHandler;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::world_seed::Seed;
use pumpkin_world::chunk::io::{FileIO, LoadedData};
use pumpkin_world::generation::generator::{WorldGenerator, flat::FlatGenerator};
use pumpkin_world::level::ChunkSaveHook;
use pumpkin_world::world::BlockFlags;
use std::sync::atomic::{AtomicBool, Ordering};

mod final_review_tests;
mod full_snapshot_tests;
mod leave_tests;
mod memory_tests;
mod review_part1_tests;
mod review_tests;

const AT: BlockPos = BlockPos::new(8, 64, 8);
const DEADLINE: Duration = Duration::from_secs(30);

fn diamonds(count: u8) -> ItemStack {
    ItemStack::new(count, &Item::DIAMOND)
}

/// The diamonds in the stacks at any depth of `tag`.
fn in_tag(tag: &NbtTag) -> i32 {
    match tag {
        NbtTag::Compound(compound) => in_nbt(compound),
        NbtTag::List(list) => list.iter().map(in_tag).sum(),
        _ => 0,
    }
}

fn in_nbt(nbt: &NbtCompound) -> i32 {
    let own = if nbt.get_string("id") == Some("minecraft:diamond") {
        nbt.get_int("count").unwrap_or(1)
    } else {
        0
    };
    own + nbt.child_tags.values().map(in_tag).sum::<i32>()
}

fn in_inventory(inventory: &dyn Inventory) -> i32 {
    (0..inventory.size())
        .map(|slot| inventory.get_stack(slot))
        .filter(|stack| !stack.is_empty() && stack.item.id == Item::DIAMOND.id)
        .map(|stack| i32::from(stack.item_count))
        .sum()
}

fn in_file(server: &Arc<Server>, player: Uuid) -> Result<i32, Box<dyn std::error::Error>> {
    let data = server.player_data_storage.load_data(&player)?;
    Ok(data.as_ref().map_or(0, in_nbt))
}

async fn in_entities(world: &Arc<World>) -> i32 {
    let chunk = world.level.get_entity_chunk(HERE).await;
    chunk.data.lock().unwrap().iter().map(in_nbt).sum()
}

/// The diamonds in the block entities that the region file holds for the chunk `HERE`.
async fn in_terrain(world: &Arc<World>) -> i32 {
    let level = &world.level;
    let (sender, mut chunks) = tokio::sync::mpsc::channel(1);
    level
        .chunk_saver
        .fetch_chunks(&level.level_folder, &[HERE], sender)
        .await;
    match chunks.recv().await {
        Some(LoadedData::Loaded(chunk)) => chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .values()
            .map(in_nbt)
            .sum(),
        _ => 0,
    }
}

/// A second world without blocks. The chunk system loads and saves its chunks, unlike the ones that
/// [`load_test_chunks`] inserts.
fn empty_world(server: &Arc<Server>) -> Result<Arc<World>, String> {
    server.create_world_with_generator("vault".into(), Dimension::OVERWORLD, None, |_| {
        Ok(Arc::new(WorldGenerator::Flat(Box::new(
            FlatGenerator::new(
                Seed(0),
                Dimension::OVERWORLD,
                Vec::new(),
                "minecraft:the_void".into(),
            ),
        ))))
    })
}

/// The diamonds in the file of the player and in the entities of the chunk `HERE`: after a crash now,
/// and after a crash that follows the next save.
async fn file_and_ground(
    folder: &tempfile::TempDir,
    server: &Arc<Server>,
    player: &Arc<Player>,
) -> Counted<[(i32, i32); 2]> {
    let id = player.gameprofile.id;
    around_a_save(
        folder,
        server,
        async |server: Arc<Server>, world: Arc<World>| {
            Ok((in_file(&server, id)?, in_entities(&world).await))
        },
    )
    .await
}

/// The same for the chests of the chunk `HERE`.
async fn file_and_chest(
    folder: &tempfile::TempDir,
    server: &Arc<Server>,
    player: &Arc<Player>,
) -> Counted<[(i32, i32); 2]> {
    let id = player.gameprofile.id;
    around_a_save(
        folder,
        server,
        async |server: Arc<Server>, world: Arc<World>| {
            Ok((in_file(&server, id)?, in_terrain(&world).await))
        },
    )
    .await
}

/// The same in the world of [`empty_world`], after a crash now.
async fn file_and_vault(folder: &tempfile::TempDir, player: &Arc<Player>) -> Counted<(i32, i32)> {
    let id = player.gameprofile.id;
    crashed(folder, async |server: Arc<Server>, _| {
        let vault = empty_world(&server)?;
        Ok((in_file(&server, id)?, in_terrain(&vault).await))
    })
    .await
}

fn bank(count: i32) -> NbtTag {
    let mut stored = NbtCompound::new();
    stored.put_string("id", "minecraft:diamond".into());
    stored.put_int("count", count);
    NbtTag::Compound(stored)
}

fn in_bank(world: &Arc<World>) -> i32 {
    let stored = world.get_custom_data("bank", "slot");
    stored.map_or(0, |tag| in_tag(&tag))
}

/// Unloads the terrain of the chunk `HERE`, which [`load_here`] loaded.
async fn unload_here(world: &Arc<World>) {
    force(world, false);
    wait_until("the chunk unloads", || {
        world.level.should_unload.store(true, Ordering::Relaxed);
        world.level.level_channel.notify();
        !world.level.is_chunk_loaded(&HERE)
    })
    .await;
}

/// A chunk stays loaded beside a player.
fn go_away(player: &Arc<Player>) {
    let place = Vector3::new(4000.5, 64.0, 4000.5);
    player.get_entity().set_pos(place);
}

async fn wait_until(what: &str, mut done: impl FnMut() -> bool) {
    let start = Instant::now();
    while !done() {
        assert!(start.elapsed() < DEADLINE, "timeout: {what}");
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
}

fn load_advancements(player: &Arc<Player>) -> TestResult {
    let mut advancements = player.advancements.lock().unwrap();
    advancements.load()?;
    advancements.player = Arc::downgrade(player);
    Ok(())
}

fn force(world: &Arc<World>, forced: bool) {
    world.set_chunk_forced_for_test(HERE, forced);
    world.level.chunk_loading.lock().unwrap().send_change();
}

async fn load_here(world: &Arc<World>) {
    force(world, true);
    wait_until("the chunk loads", || world.level.is_chunk_loaded(&HERE)).await;
}

fn place(world: &Arc<World>, pos: BlockPos, state: BlockStateId, entity: Arc<dyn BlockEntity>) {
    world.set_block_state(&pos, state, BlockFlags::empty());
    world.add_block_entity(entity);
}

fn chest_at(world: &Arc<World>, pos: BlockPos) -> Arc<ChestBlockEntity> {
    let chest = Arc::new(ChestBlockEntity::new(pos));
    place(world, pos, Block::CHEST.default_state.id, chest.clone());
    chest
}

fn item_at(world: &Arc<World>, stack: ItemStack) -> Arc<ItemEntity> {
    let pos = Vector3::new(8.5, 65.0, 8.5);
    let entity = Entity::new(world.clone(), pos, &EntityType::ITEM);
    let item = ItemEntity::new_with_velocity(entity, stack, Vector3::new(0.0, 0.0, 0.0), 0);
    let item = Arc::new(item);
    assert!(world.spawn_entity(item.clone()));
    item
}

struct Ticker(Arc<AtomicBool>, std::thread::JoinHandle<Vec<Duration>>);

impl Ticker {
    fn start(server: &Arc<Server>) -> Self {
        let stop = Arc::new(AtomicBool::new(false));
        let ticker = ticker_of(server, &stop, |server| {
            let _runtime = server.runtime.enter();
            server.tick();
        });
        Self(stop, ticker)
    }

    fn stop(self) {
        self.0.store(true, Ordering::Release);
        assert!(!self.1.join().unwrap().is_empty());
    }
}

/// A crash gives back one moment. A player picks up a stack after an autosave: the next save has it in
/// the player file and no longer in the chunk.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_picked_up_stack_has_one_copy_before_and_after_a_save() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Finder")?;
    item_at(&world, diamonds(5));
    autosave(&world).await;
    player.get_entity().set_pos(Vector3::new(8.5, 65.0, 8.5));
    touch_entities(&world, &player);
    let picked_up = in_inventory(player.inventory().as_ref());
    let copies = file_and_ground(&folder, &server, &player).await?;
    server.shutdown().await;
    assert_eq!(picked_up, 5);
    assert_eq!(copies, [(0, 5), (5, 0)], "(player file, chunk)");
    Ok(())
}

/// The same for a player that throws a stack.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_thrown_stack_has_one_copy_before_and_after_a_save() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Thrower")?;
    player.get_entity().set_pos(POS);
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    player.throw_item(player.inventory().remove_stack(0));
    let copies = file_and_ground(&folder, &server, &player).await?;
    server.shutdown().await;
    assert_eq!(copies, [(5, 0), (0, 5)], "(player file, chunk)");
    Ok(())
}

/// Vanilla `PlayerList.remove` writes the player at once, and the chest that it emptied with the next
/// autosave. Here the leave writes nothing, and one save has both.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chest_is_written_with_the_player_that_emptied_it_and_left() -> TestResult {
    let (folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    load_here(&world).await;
    let chest = chest_at(&world, AT);
    chest.set_stack(0, diamonds(5));
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
    server.save_all().await?;
    player.get_entity().set_pos(POS);
    player.inventory().set_stack(0, chest.remove_stack(0));
    chest.mark_dirty();
    leave(&server, &player).await;
    let left = file_and_vault(&folder, &player).await?;
    asked_save(&server).await;
    let saved = file_and_vault(&folder, &player).await?;
    server.shutdown().await;
    assert_eq!([left, saved], [(0, 5), (5, 0)], "(player file, chest)");
    Ok(())
}

/// Vanilla `PlayerList.save` writes the player data, the statistics and the advancements together.
/// A player file with the experience of an advancement that is not done gets it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_writes_the_advancement_of_a_reward() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Explorer")?;
    let id = player.gameprofile.id;
    load_advancements(&player)?;
    let advancement = Advancement::NETHER_EXPLORE_NETHER;
    let requirements = AdvancementRequirement::from_const(advancement.requirements);
    for criterion in requirements.requirements.iter().flatten() {
        player.trigger_advancement_criterion(advancement, criterion);
    }
    server.save_all().await?;

    let (_image, after, _) = after_a_crash(&folder).await?;
    let data = after.player_data_storage.load_data(&id)?;
    let experience = data.and_then(|data| data.get_int("XpTotal"));
    let mut advancements = after.advancement_manager.clone().new_player_advancement(id);
    advancements.load()?;
    let done = advancements
        .progress
        .map
        .get(advancement)
        .is_some_and(AdvancementProgress::is_done);
    after.shutdown().await;
    server.shutdown().await;
    assert!(advancement.reward.experience > 0);
    assert_eq!(experience, Some(advancement.reward.experience));
    assert!(done, "the reward is saved, and the player gets it again");
    Ok(())
}

/// `NeoForge` `LevelAttachmentsSavedData` and each vanilla `SavedData` are part of every autosave
/// (`ServerLevel.saveLevelData`). A plugin keeps a stack in the data of the world and gives it back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_autosave_writes_the_plugin_data_of_the_world() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Client")?;
    let mut stored = NbtCompound::new();
    stored.put_string("id", "minecraft:diamond".into());
    stored.put_int("count", 5);
    world.set_custom_data("bank", "slot", NbtTag::Compound(stored));
    server.save_all().await?;
    world.set_custom_data("bank", "slot", NbtTag::Compound(NbtCompound::new()));
    player.inventory().set_stack(0, diamonds(5));
    autosave(&world).await;

    let (_image, after, vault) = after_a_crash(&folder).await?;
    let copies = (
        in_file(&after, player.gameprofile.id)?,
        vault
            .get_custom_data("bank", "slot")
            .map_or(0, |tag| in_tag(&tag)),
    );
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!(copies.0 + copies.1, 5, "(player file, bank): {copies:?}");
    Ok(())
}

/// Vanilla `MinecraftServer.stopServer` writes each `SavedData`. A client takes a stack out of the
/// bank after the last `/save-all`, leaves, and the server stops as usual.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_normal_stop_writes_the_plugin_data_of_the_world() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Client")?;
    let mut stored = NbtCompound::new();
    stored.put_string("id", "minecraft:diamond".into());
    stored.put_int("count", 5);
    world.set_custom_data("bank", "slot", NbtTag::Compound(stored));
    server.save_all().await?;
    world.remove_custom_data("bank", "slot");
    player.inventory().set_stack(0, diamonds(5));
    leave(&server, &player).await;
    server.shutdown().await;

    let (_image, after, vault) = after_a_crash(&folder).await?;
    let copies = (
        in_file(&after, player.gameprofile.id)?,
        vault
            .get_custom_data("bank", "slot")
            .map_or(0, |tag| in_tag(&tag)),
    );
    after.shutdown().await;
    assert_eq!(copies.0 + copies.1, 5, "(player file, bank): {copies:?}");
    Ok(())
}

/// The same data after `Server::unload_world` and a new load of the world.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unloaded_world_keeps_its_plugin_data() -> TestResult {
    let (_folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    world.set_custom_data("bank", "slot", NbtTag::Int(5));
    server.unload_world("vault").await?;
    let kept = empty_world(&server)?
        .get_custom_data("bank", "slot")
        .is_some();
    server.shutdown().await;
    assert!(kept, "the plugin data of the world is lost");
    Ok(())
}

/// Vanilla `/save-all flush` ends after `ChunkMap.saveAllChunks` wrote and synced each chunk. A
/// backup starts when it says that the game is saved.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn save_all_ends_after_the_chests_are_written() -> TestResult {
    let (folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    load_here(&world).await;
    let chest = chest_at(&world, AT);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
    let mut copies = Vec::new();
    for in_chest in [6, 5, 4, 3] {
        chest.set_stack(0, diamonds(in_chest));
        chest.mark_dirty();
        player.inventory().set_stack(0, diamonds(10 - in_chest));
        server.save_all().await?;
        let (_image, after, _) = after_a_crash(&folder).await?;
        let vault = empty_world(&after)?;
        copies.push((
            in_file(&after, player.gameprofile.id)?,
            in_terrain(&vault).await,
        ));
        after.shutdown().await;
    }
    server.shutdown().await;
    let whole = copies.iter().all(|(file, chest)| file + chest == 10);
    assert!(whole, "(player file, chest) of each backup: {copies:?}");
    Ok(())
}

/// Two players take from one chest, and one of them leaves. One save has the chest and both files, so
/// nobody has a stack twice or loses it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leave_is_saved_with_each_player_that_used_the_same_chest() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (first, _peer) = test_support::java_sound_recipient(&server, &world, "First")?;
    let (second, _peer) = test_support::java_sound_recipient(&server, &world, "Second")?;
    let chest = chest_at(&world, AT);
    chest.set_stack(0, diamonds(10));
    server.save_all().await?;
    first.inventory().set_stack(0, diamonds(3));
    second.inventory().set_stack(0, diamonds(2));
    chest.set_stack(0, diamonds(5));
    leave(&server, &first).await;
    let ids = [&first, &second].map(|player| player.gameprofile.id);
    let count = async |server: Arc<Server>, world: Arc<World>| {
        let files = [in_file(&server, ids[0])?, in_file(&server, ids[1])?];
        Ok([files[0], files[1], in_terrain(&world).await])
    };
    let copies = around_a_save(&folder, &server, count).await?;
    server.shutdown().await;
    assert_eq!(copies, [[0, 0, 10], [3, 2, 5]], "(first, second, chest)");
    Ok(())
}

/// A player empties a chest, goes into a boat far away, and another player there leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leave_beside_a_ridden_boat_is_saved_with_the_chest_of_the_rider() -> TestResult {
    const FAR: Vector2<i32> = Vector2::new(5, 0);
    const AWAY: Vector3<f64> = Vector3::new(88.5, 64.0, 8.5);
    let (folder, server, world) = started(&[HERE, FAR]).await?;
    let (leaver, _peer) = test_support::java_sound_recipient(&server, &world, "Leaver")?;
    let (rider, _peer) = test_support::java_sound_recipient(&server, &world, "Rider")?;
    let chest = chest_at(&world, AT);
    chest.set_stack(0, diamonds(5));
    let boat = entity(&world, &EntityType::OAK_BOAT);
    boat.get_entity().set_pos(AWAY);
    assert!(world.spawn_entity(boat.clone()));
    leaver.get_entity().set_pos(AWAY);
    rider.get_entity().set_pos(POS);
    server.save_all().await?;
    rider.inventory().set_stack(0, chest.remove_stack(0));
    chest.mark_dirty();
    rider.get_entity().set_pos(AWAY);
    let boarded = boat.get_entity().add_passenger(boat.clone(), rider.clone());
    leave(&server, &leaver).await;
    let copies = file_and_chest(&folder, &server, &rider).await?;
    server.shutdown().await;
    assert!(boarded);
    assert_eq!(copies, [(0, 5), (5, 0)], "(file of the rider, chest)");
    Ok(())
}

/// Vanilla writes a chunk at its unload, and the file of the player that used a chest there with the
/// next autosave. Here the chunk waits in memory for the save that has both, which the ticks start.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unloaded_chest_waits_for_the_save_with_its_player() -> TestResult {
    let (folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    load_here(&world).await;
    let chest = chest_at(&world, AT);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
    go_away(&player);
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    chest.set_stack(0, player.inventory().remove_stack(0));
    chest.mark_dirty();
    unload_here(&world).await;
    let waiting = file_and_vault(&folder, &player).await?;
    asked_save(&server).await;
    let saved = file_and_vault(&folder, &player).await?;
    server.shutdown().await;
    assert_eq!([waiting, saved], [(5, 0), (0, 5)], "(player file, chest)");
    Ok(())
}

/// Vanilla `ChunkMap.saveChunksEagerly` writes each changed chunk soon, and the player file only with
/// the autosave: a stack that the player put into a chest is in both after a crash. Here the ticks
/// write no chunk alone.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_ticks_write_no_chest_without_its_player() -> TestResult {
    let (folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    load_here(&world).await;
    let chest = chest_at(&world, AT);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
    player.inventory().set_stack(0, diamonds(5));
    server.run_autosave().await;
    chest.set_stack(0, player.inventory().remove_stack(0));
    chest.mark_dirty();
    let ticker = Ticker::start(&server);
    tokio::time::sleep(Duration::from_secs(2)).await;
    ticker.stop();
    let ticked = file_and_vault(&folder, &player).await?;
    autosave(&world).await;
    let saved = file_and_vault(&folder, &player).await?;
    server.shutdown().await;
    assert_eq!([ticked, saved], [(5, 0), (0, 5)], "(player file, chest)");
    Ok(())
}

/// A player takes a stack out of the bank of a plugin and leaves, and another one puts a stack in.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leave_is_saved_with_the_plugin_data_that_changed() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (first, _peer) = test_support::java_sound_recipient(&server, &world, "First")?;
    let (second, _peer) = test_support::java_sound_recipient(&server, &world, "Second")?;
    world.set_custom_data("bank", "slot", bank(5));
    second.inventory().set_stack(0, diamonds(2));
    server.save_all().await?;
    first.inventory().set_stack(0, diamonds(5));
    let _given = second.inventory().remove_stack(0);
    world.set_custom_data("bank", "slot", bank(2));
    leave(&server, &first).await;
    let ids = [&first, &second].map(|player| player.gameprofile.id);
    let count = async |server: Arc<Server>, world: Arc<World>| {
        let files = [in_file(&server, ids[0])?, in_file(&server, ids[1])?];
        Ok([files[0], files[1], in_bank(&world)])
    };
    let copies = around_a_save(&folder, &server, count).await?;
    server.shutdown().await;
    assert_eq!(copies, [[0, 2, 5], [5, 0, 2]], "(first, second, bank)");
    Ok(())
}

/// The chunk of a chest has a change between the snapshot and its write. The write has the state of
/// the snapshot, and the chunk stays marked for the next save.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_between_the_snapshot_and_its_write_goes_to_the_next_save() -> TestResult {
    let (_folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    load_here(&world).await;
    let chest = chest_at(&world, AT);
    chest.set_stack(0, diamonds(5));
    let saved_value = async || {
        let level = &world.level;
        let (sender, mut chunks) = tokio::sync::mpsc::channel(1);
        level
            .chunk_saver
            .fetch_chunks(&level.level_folder, &[HERE], sender)
            .await;
        match chunks.recv().await {
            Some(LoadedData::Loaded(chunk)) => chunk.custom_data.lock().unwrap().get_int("value"),
            _ => None,
        }
    };
    let change = |value| {
        let chunk = world.level.loaded_chunks.get(&HERE).unwrap();
        chunk.custom_data.lock().unwrap().put_int("value", value);
        chunk.mark_dirty(true);
    };
    change(1);
    let writes = server.saves.hold_writes().await;
    let save = tokio::spawn({
        let server = server.clone();
        async move { server.save_all().await }
    });
    wait_until("the snapshot", || server.saves.queued_writes() > 0).await;
    change(2);
    chest.set_stack(0, diamonds(4));
    drop(writes);
    save.await??;
    let first = (in_terrain(&world).await, saved_value().await);
    let marked = world
        .level
        .loaded_chunks
        .get(&HERE)
        .is_some_and(|chunk| chunk.is_dirty());
    server.save_all().await?;
    let second = (in_terrain(&world).await, saved_value().await);
    server.shutdown().await;
    assert_eq!(first, (5, Some(1)));
    assert!(marked, "the change has no mark");
    assert_eq!(second, (4, Some(2)));
    Ok(())
}

/// `/save-all` reports a chunk that does not write, and a later save writes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn save_all_reports_a_chest_that_is_not_written() -> TestResult {
    let (_folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    load_here(&world).await;
    let regions = world.level.level_folder.region_folder.clone();
    world.level.flush_all_regions().await;
    std::fs::remove_dir_all(&regions)?;
    // A file in the place of the folder: no region file can be made.
    std::fs::write(&regions, b"")?;
    chest_at(&world, AT).set_stack(0, diamonds(5));
    let failed = server.save_all().await;
    std::fs::remove_file(&regions)?;
    std::fs::create_dir(&regions)?;
    let later = server.save_all().await;
    let written = std::fs::read_dir(&regions)?.count();
    let in_chest = in_terrain(&world).await;
    server.shutdown().await;
    let error = failed.err().ok_or("the save reported no error")?;
    assert!(error.contains("chunks"), "{error}");
    later?;
    assert!(written > 0);
    assert_eq!(in_chest, 5);
    Ok(())
}

/// Stores a value in the world when the server saves or unloads it.
struct StoresLate(Arc<World>);

impl StoresLate {
    fn store(&self, key: &str) {
        self.0.set_custom_data("late", key, NbtTag::Int(1));
    }
}

impl EventRoHandler<WorldSaveEvent> for StoresLate {
    fn handle<'a>(&'a self, _: &'a Arc<Server>, _: &'a WorldSaveEvent) -> BoxFuture<'a, ()> {
        Box::pin(async { self.store("save") })
    }
}

impl EventRoHandler<WorldUnloadEvent> for StoresLate {
    fn handle<'a>(&'a self, _: &'a Arc<Server>, _: &'a WorldUnloadEvent) -> BoxFuture<'a, ()> {
        Box::pin(async { self.store("unload") })
    }
}

/// `NeoForge` `LevelEvent.Save` and `LevelEvent.Unload`: what a handler stores is on the disk.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_last_snapshot_has_what_a_handler_stores() -> TestResult {
    let (_folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    let handler = Arc::new(StoresLate(world.clone()));
    let plugins = &server.plugin_manager;
    plugins.register_nonblocking::<WorldSaveEvent, _>(handler.clone(), EventPriority::Normal, None);
    plugins.register_nonblocking::<WorldUnloadEvent, _>(handler, EventPriority::Normal, None);
    let stored = |key: &str| -> Result<_, String> {
        let file = world
            .level
            .level_folder
            .dim_folder
            .join("pumpkin_dimension_data.nbt");
        let data = pumpkin_world::data::safe_file::read_gzip_or_old(&file)
            .map_err(|err| err.to_string())?;
        let late = data.and_then(|data| data.get_compound("late").cloned());
        Ok(late.is_some_and(|late| late.get_int(key) == Some(1)))
    };
    server.run_autosave().await;
    let with_the_autosave = stored("save")?;
    server.unload_world("vault").await?;
    let with_the_unload = stored("unload")?;
    server.shutdown().await;
    assert!(with_the_autosave && with_the_unload);
    Ok(())
}

/// A world whose last save fails goes on at its place in the list, and a later unload works.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_world_whose_last_save_fails_comes_back() -> TestResult {
    let (_folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    load_here(&world).await;
    let place = || {
        let worlds = server.worlds.load();
        worlds.iter().position(|other| Arc::ptr_eq(other, &world))
    };
    let before = place();
    let raids = pumpkin_world::world_info::data_files::minecraft_data_dir(
        &world.level.level_folder.dim_folder,
    )
    .join("raids.dat");
    let _ = std::fs::remove_file(&raids);
    // A folder in the place of the file.
    std::fs::create_dir_all(raids.join("blocked"))?;
    let failed = server.unload_world("vault").await;
    let after = (place(), world.closing.load(Ordering::Acquire));
    std::fs::remove_dir_all(&raids)?;
    let unloaded = server.unload_world("vault").await;
    let gone = place();
    server.shutdown().await;
    assert!(failed.is_err());
    assert_eq!(after, (before, false));
    unloaded?;
    assert_eq!(gone, None);
    Ok(())
}

/// Two levels on the same files would write over each other: a world that closes blocks the load of
/// its folder and a second unload.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_closing_world_does_not_load_a_second_time() -> TestResult {
    let (_folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    let writes = server.saves.hold_writes().await;
    let unload = tokio::spawn({
        let server = server.clone();
        async move { server.unload_world("vault").await }
    });
    wait_until("the last save of the world", || {
        server.saves.queued_writes() > 0
    })
    .await;
    let listed = server
        .worlds
        .load()
        .iter()
        .any(|other| Arc::ptr_eq(other, &world));
    let second = empty_world(&server).err();
    drop(writes);
    unload.await??;
    let later = empty_world(&server).is_ok();
    server.shutdown().await;
    assert!(!listed, "the world still ticks");
    assert!(second.is_some_and(|err| err.contains("still closes")));
    assert!(later);
    Ok(())
}

/// Vanilla `ChunkMap.tick` unloads no chunk while `ServerLevel.noSave` is set, so the region files
/// do not change while a backup copies them. Here the chunk unloads and waits in memory.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unload_during_save_off_does_not_write_the_region_file() -> TestResult {
    let (folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
    go_away(&player);
    load_here(&world).await;
    let chest = chest_at(&world, AT);
    chest.set_stack(0, diamonds(5));
    server.save_all().await?;
    server.set_saving_off(true);
    player.inventory().set_stack(0, chest.remove_stack(0));
    chest.mark_dirty();
    unload_here(&world).await;
    server.autosave_at_next_tick();
    let ticker = Ticker::start(&server);
    tokio::time::sleep(Duration::from_secs(1)).await;
    ticker.stop();
    let held = file_and_vault(&folder, &player).await?;
    let in_memory = in_terrain(&world).await;
    server.set_saving_off(false);
    server.run_autosave().await;
    let saved = file_and_vault(&folder, &player).await?;
    server.shutdown().await;
    assert_eq!(in_memory, 0, "a load finds the old chest");
    assert_eq!([held, saved], [(0, 5), (5, 0)], "(player file, chest)");
    Ok(())
}

/// `Server::unload_world` writes the entities, then the block entities, and the world ticks on
/// between the two: a hopper takes a stack that the entity chunk holds already. Nothing crashes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hopper_during_the_unload_of_its_world_makes_no_copy() -> TestResult {
    let (folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    load_here(&world).await;
    let hopper = Arc::new(HopperBlockEntity::new(AT));
    place(&world, AT, Block::HOPPER.default_state.id, hopper.clone());
    // The hopper waits until the entities are read.
    hopper.cooldown_time.store(i32::MAX, Ordering::Relaxed);
    let ticker = Ticker::start(&server);
    wait_until("the entities load", || {
        world.level.are_entities_loaded(HERE)
    })
    .await;
    item_at(&world, diamonds(5));

    let writes = server.saves.hold_writes().await;
    let unload = tokio::spawn({
        let server = server.clone();
        async move { server.unload_world("vault").await }
    });
    wait_until("the last save of the world", || {
        server.saves.queued_writes() > 0
    })
    .await;
    hopper.cooldown_time.store(0, Ordering::Relaxed);
    let start = Instant::now();
    while in_inventory(hopper.as_ref()) == 0 && start.elapsed() < Duration::from_secs(5) {
        tokio::time::sleep(Duration::from_millis(5)).await;
    }
    let taken = in_inventory(hopper.as_ref());
    drop(writes);
    unload.await??;
    ticker.stop();

    let (_image, after, _) = after_a_crash(&folder).await?;
    let vault = empty_world(&after)?;
    let copies = (in_entities(&vault).await, in_terrain(&vault).await);
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!(
        copies.0 + copies.1,
        5,
        "(entity chunk, hopper): {copies:?}, the closing world ticked: {}",
        taken > 0
    );
    Ok(())
}

const NEXT: Vector2<i32> = Vector2::new(1, 0);
/// While this chunk is forced, `NEXT` stays loaded at the last ticket level, and `HERE` can unload.
const ANCHOR: Vector2<i32> = Vector2::new(8, 0);

/// Hoppers with 64 diamonds on the east border of the chunk `HERE`, and their chests in the chunk
/// `NEXT`.
fn border(world: &Arc<World>, layers: i32) -> Vec<Arc<ChestBlockEntity>> {
    let mut facing_east = HopperLikeProperties::default(&Block::HOPPER);
    facing_east.facing = FacingHopper::East;
    let state = facing_east.to_state_id(&Block::HOPPER);
    let mut chests = Vec::new();
    for (y, z) in (0..layers).flat_map(|y| (0..16).map(move |z| (y, z))) {
        let pos = BlockPos::new(15, y, z);
        let hopper = Arc::new(HopperBlockEntity::new(pos));
        hopper.set_stack(0, diamonds(64));
        place(world, pos, state, hopper);
        chests.push(chest_at(world, pos.add(1, 0, 0)));
    }
    chests
}

fn in_chests(chests: &[Arc<ChestBlockEntity>]) -> i32 {
    let chests = chests.iter();
    chests.map(|chest| in_inventory(chest.as_ref())).sum()
}

/// Asks the scheduler to unload the chunk `HERE` while the event of a hopper move runs, and gives it
/// the time for it.
struct UnloadsMeanwhile(Arc<World>);

impl UnloadsMeanwhile {
    /// Whether the chunk unloads in the time.
    fn unload(&self) -> bool {
        let level = &self.0.level;
        self.0.set_chunk_forced_for_test(NEXT, false);
        force(&self.0, false);
        let start = Instant::now();
        while level.is_chunk_loaded(&HERE) && start.elapsed() < Duration::from_secs(3) {
            level.should_unload.store(true, Ordering::Relaxed);
            level.level_channel.notify();
            std::thread::sleep(Duration::from_millis(5));
        }
        !level.is_chunk_loaded(&HERE)
    }
}

impl EventHandler<InventoryMoveItemEvent> for UnloadsMeanwhile {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        _event: &'a mut InventoryMoveItemEvent,
    ) -> BoxFuture<'a, ()> {
        static FIRST: AtomicBool = AtomicBool::new(true);
        if FIRST.swap(false, Ordering::Relaxed) {
            self.unload();
        }
        Box::pin(async {})
    }
}

/// Vanilla unloads a chunk on the server thread, between two ticks. Here the scheduler thread does
/// it. In the middle of a tick, the saved hopper would have the item, and the chest of the next
/// chunk too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chunk_that_unloads_while_its_hopper_moves_an_item_makes_no_copy() -> TestResult {
    let (_folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    load_here(&world).await;
    world.set_chunk_forced_for_test(NEXT, true);
    world.set_chunk_forced_for_test(ANCHOR, true);
    world.level.chunk_loading.lock().unwrap().send_change();
    wait_until("the next chunk loads", || {
        world.level.is_chunk_loaded(&NEXT)
    })
    .await;
    let chests = border(&world, 1);
    server.plugin_manager.register::<InventoryMoveItemEvent, _>(
        Arc::new(UnloadsMeanwhile(world.clone())),
        EventPriority::Normal,
        true,
    );
    let ticker = Ticker::start(&server);
    wait_until("the hoppers move and their chunk unloads", || {
        in_chests(&chests) > 0 && !world.level.is_chunk_loaded(&HERE)
    })
    .await;
    ticker.stop();
    let next_stays = world.level.is_chunk_loaded(&NEXT);
    let start = Instant::now();
    let mut counts = (0, 0);
    while counts.0 + counts.1 != 16 * 64 && start.elapsed() < Duration::from_secs(10) {
        tokio::time::sleep(Duration::from_millis(20)).await;
        counts = (in_terrain(&world).await, in_chests(&chests));
    }
    server.shutdown().await;
    assert!(next_stays, "the chests are in a chunk that stays");
    assert_eq!(counts.0 + counts.1, 16 * 64, "(saved, moved): {counts:?}");
    Ok(())
}

/// The same without a plugin and at any point of the tick. The steps are those of
/// `process_unload_queue`, with its look at the holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chunk_that_unloads_during_a_tick_keeps_the_count_of_its_items() -> TestResult {
    const ROUNDS: u32 = 150;
    const LAYERS: i32 = 32;
    let (_folder, server, world) = started(&[]).await?;
    let (mut wrong, mut deferred) = (Vec::new(), 0);
    for round in 0..ROUNDS {
        let here = ChunkData::empty_sync(HERE.x, HERE.y);
        let next = ChunkData::empty_sync(NEXT.x, NEXT.y);
        world.level.loaded_chunks.insert(HERE, here.clone());
        world.level.loaded_chunks.insert(NEXT, next);
        let chests = border(&world, LAYERS);
        let ticking = world.block_entities_to_tick(&std::iter::once(HERE).collect());
        let ticked = AtomicBool::new(false);
        std::thread::scope(|scope| {
            // As `Server::tick`, with the block entities on four threads.
            scope.spawn(|| {
                server.run_alone_blocking(|| {
                    std::thread::scope(|scope| {
                        for batch in ticking.chunks(ticking.len().div_ceil(4)) {
                            let (world, ticked) = (&world, &ticked);
                            scope.spawn(move || {
                                for entity in batch {
                                    entity.tick(world);
                                    ticked.store(true, Ordering::Relaxed);
                                }
                            });
                        }
                    });
                });
            });
            while !ticked.load(Ordering::Relaxed) {
                std::hint::spin_loop();
            }
            for _ in 0..(round % 50) * 20 {
                std::hint::spin_loop();
            }
            deferred += u32::from(world.level.unloads_held());
            while world.level.unloads_held() {
                std::thread::yield_now();
            }
            world.level.loaded_chunks.remove(&HERE);
            world.before_chunk_save(&here, true);
        });
        world.finish_unloaded_block_entities();
        let saved: i32 = {
            let pending = here.pending_block_entities.lock().unwrap();
            pending.values().map(in_nbt).sum()
        };
        let change = saved + in_chests(&chests) - 16 * LAYERS * 64;
        if change != 0 {
            wrong.push(change);
        }
        world.level.loaded_chunks.remove(&NEXT);
        world.block_entities.remove(&NEXT);
    }
    server.shutdown().await;
    assert!(wrong.is_empty(), "{deferred} deferred, changes: {wrong:?}");
    assert!(deferred > 0, "no unload hit a running tick");
    Ok(())
}

/// The control of the tests above: one save after the same moves holds each thing once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn one_save_all_after_the_moves_holds_each_thing_once() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Control")?;
    let id = player.gameprofile.id;
    player.get_entity().set_pos(POS);
    load_advancements(&player)?;
    let advancement = Advancement::NETHER_EXPLORE_NETHER;
    let requirements = AdvancementRequirement::from_const(advancement.requirements);
    for criterion in requirements.requirements.iter().flatten() {
        player.trigger_advancement_criterion(advancement, criterion);
    }
    let mut stored = NbtCompound::new();
    stored.put_string("id", "minecraft:diamond".into());
    stored.put_int("count", 7);
    world.set_custom_data("bank", "slot", NbtTag::Compound(stored));
    item_at(&world, diamonds(5)).on_player_collision(&player);
    player.throw_item(diamonds(3));
    server.save_all().await?;

    let (_image, after, vault) = after_a_crash(&folder).await?;
    let copies = (
        in_file(&after, id)?,
        in_entities(&vault).await,
        vault
            .get_custom_data("bank", "slot")
            .map_or(0, |tag| in_tag(&tag)),
    );
    let mut advancements = after.advancement_manager.clone().new_player_advancement(id);
    advancements.load()?;
    let done = advancements
        .progress
        .map
        .get(advancement)
        .is_some_and(AdvancementProgress::is_done);
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!(copies, (5, 3, 7), "(player file, chunk, bank)");
    assert!(done);
    Ok(())
}

/// Vanilla `AbstractContainerMenu.removed`: a player that leaves with a full cursor and a full
/// crafting grid keeps or drops each stack once.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leave_with_a_full_cursor_and_grid_keeps_each_stack_once() -> TestResult {
    let mut counts = Vec::new();
    for full in [false, true] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Crafter")?;
        player.get_entity().set_pos(POS);
        if full {
            for slot in 0..36 {
                let dirt = ItemStack::new(64, &Item::DIRT);
                player.inventory().set_stack(slot, dirt);
            }
        }
        {
            let screen = player.player_screen_handler.lock().unwrap();
            let behaviour = screen.get_behaviour();
            *behaviour.cursor_stack.lock().unwrap() = diamonds(5);
            let grid = behaviour.slots[1].get_inventory();
            grid.set_stack(behaviour.slots[1].get_index(), diamonds(3));
        };
        leave(&server, &player).await;
        autosave(&world).await;
        let (_image, after, vault) = after_a_crash(&folder).await?;
        counts.push((
            in_file(&after, player.gameprofile.id)?,
            in_entities(&vault).await,
        ));
        after.shutdown().await;
        server.shutdown().await;
    }
    assert_eq!(counts, [(8, 0), (0, 8)], "(player file, chunk)");
    Ok(())
}

/// Another world ticks beside a command of an event handler, so a hopper can take a stack after
/// `/data` has read the chest. The old block entity keeps nothing in any case, because a hopper or a
/// screen can still hold it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_made_from_old_block_data_writes_nothing() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let first = chest_at(&world, AT);
    first.set_stack(0, diamonds(5));
    first.set_stack(1, diamonds(3));
    let read = world.get_block_entity_nbt(&AT).ok_or("no data")?;
    let mut tag = read.clone();
    tag.put_string("CustomName", "changed".to_owned());
    let in_block = || {
        let block_entity = world.get_block_entity(&AT)?;
        Some(in_inventory(block_entity.get_inventory()?.as_ref()))
    };

    let taken = first.remove_stack(0);
    let late = world.load_changed_block_entity_nbt(AT, &tag, Some(&read));
    let after_late = (in_block(), in_inventory(first.as_ref()));

    let second = world.get_block_entity(&AT).ok_or("no chest")?;
    let read = world.get_block_entity_nbt(&AT).ok_or("no data")?;
    let mut tag = read.clone();
    tag.put_string("CustomName", "changed".to_owned());
    let written = world.load_changed_block_entity_nbt(AT, &tag, Some(&read));
    let second = second.get_inventory().ok_or("no inventory")?;
    let after_write = (in_block(), in_inventory(second.as_ref()));

    let third = world.get_block_entity(&AT).ok_or("no chest")?;
    world.load_block_entity_nbt(AT, &NbtCompound::new());
    let third = third.get_inventory().ok_or("no inventory")?;
    let after_replace = (in_block(), in_inventory(third.as_ref()));
    server.shutdown().await;
    assert_eq!(taken.item_count, 5);
    assert!(late.is_err());
    assert_eq!(after_late, (Some(3), 0), "(block, old block entity)");
    assert!(matches!(written, Ok(Some(true))));
    assert_eq!(after_write, (Some(3), 0), "(block, old block entity)");
    assert_eq!(after_replace, (Some(0), 0), "(block, old block entity)");
    Ok(())
}

/// The recipes of a furnace are in a map without an order.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_of_a_furnace_with_many_recipes_is_written_at_once() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    world.set_block_state(&AT, Block::FURNACE.default_state.id, BlockFlags::empty());
    let mut recipes = NbtCompound::new();
    for index in 0..40 {
        recipes.put_int(&format!("minecraft:recipe_{index}"), index + 1);
    }
    let mut data = NbtCompound::new();
    data.put_compound("RecipesUsed", recipes);
    world.load_block_entity_nbt(AT, &data).ok_or("no furnace")?;
    let read = world.get_block_entity_nbt(&AT).ok_or("no data")?;
    let mut tag = read.clone();
    tag.put_string("CustomName", "changed".to_owned());
    let written = world.load_changed_block_entity_nbt(AT, &tag, Some(&read));
    let after = world.get_block_entity_nbt(&AT).ok_or("no data")?;
    server.shutdown().await;
    assert!(matches!(written, Ok(Some(true))));
    assert_eq!(
        after.get_compound("RecipesUsed"),
        read.get_compound("RecipesUsed")
    );
    assert!(
        read.get_compound("RecipesUsed")
            .is_some_and(|used| used.child_tags.len() == 40)
    );
    Ok(())
}
