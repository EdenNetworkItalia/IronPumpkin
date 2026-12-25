//! Counts items and experience over all files after a crash: the player files, the entity chunks,
//! the block entities and the data of the world.

use super::*;
use crate::block::entities::BlockEntity;
use crate::block::entities::chest::ChestBlockEntity;
use crate::block::entities::hopper::HopperBlockEntity;
use crate::entity::Entity;
use crate::entity::item::ItemEntity;
use crate::entity::player::advancement::AdvancementProgress;
use crate::plugin::api::events::inventory::inventory_move_item::InventoryMoveItemEvent;
use crate::plugin::{BoxFuture, EventHandler, EventPriority};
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
use pumpkin_world::level::{ChunkSaveHook, SyncChunk};
use pumpkin_world::world::BlockFlags;
use std::sync::atomic::{AtomicBool, Ordering};

const AT: BlockPos = BlockPos::new(8, 64, 8);
const DEADLINE: Duration = Duration::from_secs(60);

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

/// Vanilla `MinecraftServer.autoSave` writes the players and the entities in one tick. Here each has
/// its own timer, and a player picks up a stack between the two.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stack_picked_up_between_the_two_periodic_saves_has_one_copy() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Finder")?;
    let item = item_at(&world, diamonds(5));
    autosave(&world).await;
    item.on_player_collision(&player);
    let picked_up = in_inventory(player.inventory().as_ref());
    save_players(&server).await?;

    let (_image, after, vault) = after_a_crash(&folder).await?;
    let copies = (
        in_file(&after, player.gameprofile.id)?,
        in_entities(&vault).await,
    );
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!(picked_up, 5);
    assert_eq!(copies.0 + copies.1, 5, "(player file, chunk): {copies:?}");
    Ok(())
}

/// The same for a player that throws a stack after the player save and before the autosave.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stack_dropped_between_the_two_periodic_saves_has_one_copy() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Thrower")?;
    player.get_entity().set_pos(POS);
    player.inventory().set_stack(0, diamonds(5));
    save_players(&server).await?;
    player.throw_item(player.inventory().remove_stack(0));
    autosave(&world).await;

    let (_image, after, vault) = after_a_crash(&folder).await?;
    let copies = (
        in_file(&after, player.gameprofile.id)?,
        in_entities(&vault).await,
    );
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!(copies.0 + copies.1, 5, "(player file, chunk): {copies:?}");
    Ok(())
}

/// Vanilla `ChunkMap.saveChunksEagerly` writes a changed chunk some seconds after the change
/// (`EAGER_CHUNK_SAVE_COOLDOWN_IN_MILLIS`), and `PlayerList.remove` writes the player at once. The
/// chunk stays loaded, as with a second player in the base.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chest_is_written_soon_after_a_player_emptied_it_and_left() -> TestResult {
    let (folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    load_here(&world).await;
    let chest = chest_at(&world, AT);
    chest.set_stack(0, diamonds(5));
    let ticker = Ticker::start(&server);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
    server.save_all().await?;
    let start = Instant::now();
    while in_terrain(&world).await != 5 {
        assert!(start.elapsed() < DEADLINE, "the chest is not saved");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    player.inventory().set_stack(0, chest.remove_stack(0));
    chest.mark_dirty();
    leave(&server, &player).await;
    tokio::time::sleep(Duration::from_secs(15)).await;
    ticker.stop();

    let (_image, after, _) = after_a_crash(&folder).await?;
    let vault = empty_world(&after)?;
    let copies = (
        in_file(&after, player.gameprofile.id)?,
        in_terrain(&vault).await,
    );
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!(copies.0 + copies.1, 5, "(player file, chest): {copies:?}");
    Ok(())
}

/// Vanilla `PlayerList.save` writes the player data, the statistics and the advancements together.
/// A player file with the experience of an advancement that is not done gets it again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_periodic_player_save_writes_the_advancement_of_a_reward() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Explorer")?;
    let id = player.gameprofile.id;
    load_advancements(&player)?;
    let advancement = Advancement::NETHER_EXPLORE_NETHER;
    let requirements = AdvancementRequirement::from_const(advancement.requirements);
    for criterion in requirements.requirements.iter().flatten() {
        player.trigger_advancement_criterion(advancement, criterion);
    }
    save_players(&server).await?;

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
    save_players(&server).await?;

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

/// Vanilla `ChunkMap.tick` unloads no chunk while `ServerLevel.noSave` is set, so the region files
/// do not change while a backup copies them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unload_during_save_off_does_not_write_the_region_file() -> TestResult {
    let (_folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    load_here(&world).await;
    let chest = chest_at(&world, AT);
    chest.set_stack(0, diamonds(5));
    server.save_all().await?;
    let start = Instant::now();
    while in_terrain(&world).await != 5 {
        assert!(start.elapsed() < DEADLINE, "the chest is not saved");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for world in server.worlds.load().iter() {
        world.level.save_enabled.store(false, Ordering::Relaxed);
    }
    let _taken = chest.remove_stack(0);
    chest.mark_dirty();
    force(&world, false);
    tokio::time::sleep(Duration::from_secs(5)).await;
    let unloaded = !world.level.is_chunk_loaded(&HERE);
    let in_region = in_terrain(&world).await;
    server.shutdown().await;
    assert_eq!(in_region, 5, "the chunk is unloaded: {unloaded}");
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

/// Hoppers with 64 diamonds on the east border of the chunk `HERE`, and their chests in the chunk
/// `NEXT`.
struct Border {
    here: SyncChunk,
    ticking: Vec<Arc<dyn BlockEntity>>,
    chests: Vec<Arc<ChestBlockEntity>>,
}

impl Border {
    fn new(world: &Arc<World>, layers: i32) -> Self {
        let here = ChunkData::empty_sync(HERE.x, HERE.y);
        let next = ChunkData::empty_sync(NEXT.x, NEXT.y);
        world.level.loaded_chunks.insert(HERE, here.clone());
        world.level.loaded_chunks.insert(NEXT, next);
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
        Self {
            here,
            ticking: world.block_entities_to_tick(&std::iter::once(HERE).collect()),
            chests,
        }
    }

    /// The steps of `process_unload_queue`, which runs on the scheduler thread.
    fn unload(world: &World, here: &ChunkData) {
        world.level.loaded_chunks.remove(&HERE);
        world.before_chunk_save(here, true);
    }

    /// The diamonds in the saved chunk, and in the chests of the chunk that stays loaded.
    fn count(&self) -> (i32, i32) {
        let saved = self.here.pending_block_entities.lock().unwrap();
        (
            saved.values().map(in_nbt).sum(),
            self.chests
                .iter()
                .map(|chest| in_inventory(chest.as_ref()))
                .sum(),
        )
    }
}

/// Unloads the chunk of the hopper while the event of its move runs, as the scheduler thread can.
struct UnloadsMeanwhile(Arc<World>, SyncChunk);

impl EventHandler<InventoryMoveItemEvent> for UnloadsMeanwhile {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        _event: &'a mut InventoryMoveItemEvent,
    ) -> BoxFuture<'a, ()> {
        std::thread::scope(|scope| {
            scope.spawn(|| Border::unload(&self.0, &self.1));
        });
        Box::pin(async {})
    }
}

/// Vanilla unloads a chunk on the server thread, between two ticks. Here the scheduler thread does
/// it at any point of a tick: the saved hopper has the item, and the chest of the next chunk too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chunk_that_unloads_while_its_hopper_moves_an_item_makes_no_copy() -> TestResult {
    let (_folder, server, world) = started(&[]).await?;
    let border = Border::new(&world, 1);
    server.plugin_manager.register::<InventoryMoveItemEvent, _>(
        Arc::new(UnloadsMeanwhile(world.clone(), border.here.clone())),
        EventPriority::Normal,
        true,
    );
    tokio::task::block_in_place(|| border.ticking[0].tick(&world));
    let (saved, moved) = border.count();
    server.shutdown().await;
    assert_eq!(
        saved + moved,
        16 * 64,
        "(saved, moved): {:?}",
        (saved, moved)
    );
    Ok(())
}

/// The same without a plugin: how often an unload hits a hopper between its check and its move.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chunk_that_unloads_during_a_tick_keeps_the_count_of_its_items() -> TestResult {
    const ROUNDS: u32 = 1000;
    const LAYERS: i32 = 32;
    let (_folder, server, world) = started(&[]).await?;
    let (mut wrong, mut overlaps) = (Vec::new(), 0);
    for round in 0..ROUNDS {
        let border = Border::new(&world, LAYERS);
        let ticked = AtomicBool::new(false);
        std::thread::scope(|scope| {
            for batch in border.ticking.chunks(border.ticking.len().div_ceil(4)) {
                let (world, ticked) = (&world, &ticked);
                scope.spawn(move || {
                    for entity in batch {
                        entity.tick(world);
                        ticked.store(true, Ordering::Relaxed);
                    }
                });
            }
            while !ticked.load(Ordering::Relaxed) {
                std::hint::spin_loop();
            }
            for _ in 0..(round % 50) * 20 {
                std::hint::spin_loop();
            }
            Border::unload(&world, &border.here);
        });
        world.finish_unloaded_block_entities();
        let (saved, moved) = border.count();
        overlaps += u32::from(moved > 0 && moved < 16 * LAYERS);
        let change = saved + moved - 16 * LAYERS * 64;
        if change != 0 {
            wrong.push(change);
        }
        world.level.loaded_chunks.remove(&NEXT);
        world.block_entities.remove(&NEXT);
    }
    server.shutdown().await;
    assert!(overlaps > 0, "no unload hit a running tick");
    assert!(wrong.is_empty(), "{overlaps} overlaps, changes: {wrong:?}");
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
