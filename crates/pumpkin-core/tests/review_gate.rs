//! Review of the gate between two ticks: what a plugin call inside or beside a tick can break.
//! Each test counts items or has a time limit.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use pumpkin_core::{
    command::{
        CommandSender,
        argument_builder::{ArgumentBuilder, command},
        context::command_context::CommandContext,
        node::{CommandExecutor, CommandExecutorResult, detached::CommandDetachedNode},
    },
    entity::{Entity, EntityBase, item::ItemEntity},
    net::java::neoforge::NegotiatedState,
    plugin::{
        BoxFuture, EventHandler, EventPriority, Payload, guest_call,
        inventory::InventoryMoveItemEvent, level::tick::PlayerTickEventPost,
        world::level_tick::LevelTickEventPre,
    },
    server::{Server, TickWaitError},
    world::World,
};
use pumpkin_data::{
    Block, dimension::Dimension, entity::EntityType, item::Item, item_stack::ItemStack,
};
use pumpkin_inventory::Inventory;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_world::world::BlockFlags;

const SIZE_X: i32 = 8;
const SIZE_Y: i32 = 16;
const SIZE_Z: i32 = 8;

struct Blocking<E, F>(F, PhantomData<fn() -> E>);

impl<E, F> EventHandler<E> for Blocking<E, F>
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync,
{
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut E,
    ) -> BoxFuture<'a, ()> {
        (self.0)(event);
        Box::pin(async {})
    }
}

/// `nextest` runs each test in its own process, so a handler stays for its own test only.
fn on<E, F>(handler: F)
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync + 'static,
{
    support::server().plugin_manager.register_with::<E, _>(
        Arc::new(Blocking(handler, PhantomData)),
        EventPriority::Normal,
        true,
        false,
    );
}

struct Run<F>(F);

impl<F: Fn() + Send + Sync> CommandExecutor for Run<F> {
    fn execute(&self, _context: &CommandContext) -> CommandExecutorResult {
        (self.0)();
        Ok(1)
    }
}

fn plugin_command(name: &'static str, run: impl Fn() + Send + Sync + 'static) {
    register(name, Some("test".to_owned()), run);
}

/// Without a `source` the command belongs to the server.
fn register(name: &'static str, source: Option<String>, run: impl Fn() + Send + Sync + 'static) {
    let mut node: CommandDetachedNode = command(name, "A test.").executes(Run(run)).into();
    node.meta.source = source;
    support::server().command_dispatcher.rcu(|dispatcher| {
        let mut dispatcher = (**dispatcher).clone();
        dispatcher.register(node.clone());
        Arc::new(dispatcher)
    });
}

/// Performs a command as the host does for a plugin (`pumpkin-wasm-host/src/server.rs`).
fn perform(command: &str) {
    let _ = try_perform(command);
}

fn try_perform(command: &str) -> Result<(), TickWaitError> {
    let server = support::server();
    server.run_between_ticks_blocking(|| {
        let source = CommandSender::Console.into_source(server).with_silent();
        server
            .command_dispatcher
            .load()
            .handle_command(&source, command);
    })
}

/// Loads the chunks from `from` to `from + 16` on both axes as `/forceload` does, so their block
/// entities tick.
fn load_chunks(from: BlockPos) {
    let world = support::world();
    let chunks = [from, from.add(16, 0, 0), from.add(0, 0, 16)].map(|pos| pos.chunk_position());
    for chunk in chunks {
        world.set_chunk_forced(chunk, true);
    }
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !chunks
        .iter()
        .all(|chunk| world.level.is_chunk_loaded(chunk))
    {
        assert!(Instant::now() < deadline, "the chunks did not load");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn region(from: BlockPos) -> impl Iterator<Item = BlockPos> {
    (0..SIZE_X).flat_map(move |x| {
        (0..SIZE_Y).flat_map(move |y| (0..SIZE_Z).map(move |z| from.add(x, y, z)))
    })
}

fn inventory_at(pos: &BlockPos) -> Option<Arc<dyn Inventory>> {
    support::world().get_block_entity(pos)?.get_inventory()
}

fn diamonds(stack: &ItemStack) -> u32 {
    if stack.is_empty() || stack.item.id != Item::DIAMOND.id {
        0
    } else {
        u32::from(stack.item_count)
    }
}

fn diamonds_in(from: BlockPos) -> u32 {
    region(from)
        .filter_map(|pos| inventory_at(&pos))
        .map(|inventory| {
            (0..inventory.size())
                .map(|slot| diamonds(&inventory.get_stack(slot)))
                .sum::<u32>()
        })
        .sum()
}

fn diamonds_on_ground() -> u32 {
    support::world()
        .entities
        .load()
        .iter()
        .filter(|entity| !entity.get_entity().is_removed())
        .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
        .map(|entity| diamonds(&entity.get_item_stack().lock().unwrap()))
        .sum()
}

/// Empties the containers and removes the blocks, so nothing drops.
fn clear(from: BlockPos) {
    let world = support::world();
    for pos in region(from) {
        if let Some(inventory) = inventory_at(&pos) {
            for slot in 0..inventory.size() {
                inventory.set_stack(slot, ItemStack::EMPTY.clone());
            }
        }
        world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::empty());
    }
    for entity in world.entities.load().iter() {
        if entity.cast_any().is::<ItemEntity>() {
            entity.get_entity().remove();
        }
    }
}

/// A plugin command that has to wait for something slow, and what became of it.
fn waits_behind(slow: impl FnOnce() + Send + 'static, started: &mpsc::Receiver<()>) -> bool {
    let holder = std::thread::spawn(slow);
    started.recv_timeout(Duration::from_secs(20)).unwrap();
    let ran = try_perform("quick").is_ok();
    holder.join().unwrap();
    ran
}

/// Nobody waits in a circle here: the holder only works for 12 s, as the reload of a large pack or
/// a spike of the world generation does. `server.execute` of `NeoForge` runs the task afterwards.
#[test]
fn a_call_of_a_plugin_is_not_lost_behind_slow_work() {
    const SLOW: Duration = Duration::from_secs(12);
    const PLAYERS: usize = 3;
    let _serial = support::serial();
    let (sender, started) = mpsc::channel();
    let sender = Mutex::new(sender);
    register("slow", None, move || {
        let _ = sender.lock().unwrap().send(());
        std::thread::sleep(SLOW);
    });
    plugin_command("quick", || ());
    let behind_a_command = waits_behind(|| perform("slow"), &started);

    let (sender, started) = mpsc::channel();
    let sender = Mutex::new(sender);
    let first = AtomicBool::new(true);
    on::<LevelTickEventPre, _>(move |_| {
        if first.swap(false, Ordering::AcqRel) {
            let _ = sender.lock().unwrap().send(());
            std::thread::sleep(SLOW);
        }
    });
    let behind_a_handler = waits_behind(|| support::server().tick(), &started);

    // The handlers of the parallel phase of the players: each makes one call and waits for it.
    for index in 0..PLAYERS {
        support::player(&format!("Slow{index}")).set_client_loaded(true);
    }
    let ran = Arc::new(AtomicUsize::new(0));
    let done = ran.clone();
    plugin_command("counted", move || {
        std::thread::sleep(SLOW);
        done.fetch_add(1, Ordering::SeqCst);
    });
    let left = AtomicUsize::new(PLAYERS);
    on::<PlayerTickEventPost, _>(move |_| {
        if left
            .try_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
                left.checked_sub(1)
            })
            .is_ok()
        {
            perform("counted");
        }
    });
    support::server().tick();
    assert_eq!(
        (
            behind_a_command,
            behind_a_handler,
            ran.load(Ordering::SeqCst)
        ),
        (true, true, PLAYERS),
        "(ran behind a slow command, ran behind a slow handler, calls of {PLAYERS} handlers)"
    );
}

/// The first handler of an event leaves a task behind, as a subtask of a Wasm guest. The second
/// handler belongs to another plugin and moves an item in two steps.
#[test]
fn a_task_of_a_handler_does_not_run_inside_the_next_handler() {
    let _serial = support::serial();
    let [giver, taker] = ["From", "To"].map(support::player);
    giver
        .inventory()
        .set_stack(0, ItemStack::new(1, &Item::DIAMOND));
    let seen = Arc::new(Mutex::new(Vec::new()));
    let (result, players) = (seen.clone(), [giver.clone(), taker.clone()]);
    plugin_command("count-diamonds", move || {
        let count: u32 = players
            .iter()
            .map(|player| diamonds(&player.inventory().get_stack(0)))
            .sum();
        result.lock().unwrap().push(count);
    });
    let tasks = Arc::new(Mutex::new(Vec::new()));
    let left = tasks.clone();
    let first = AtomicBool::new(true);
    on::<LevelTickEventPre, _>(move |_| {
        if first.swap(false, Ordering::AcqRel) {
            let guest = support::guest();
            left.lock().unwrap().push(std::thread::spawn(move || {
                std::thread::sleep(Duration::from_millis(100));
                guest_call::enter(&guest, || perform("count-diamonds"));
            }));
        }
    });
    let first = AtomicBool::new(true);
    on::<LevelTickEventPre, _>(move |_| {
        if first.swap(false, Ordering::AcqRel) {
            let item = giver.inventory().remove_stack(0);
            std::thread::sleep(Duration::from_millis(500));
            taker.inventory().set_stack(0, item);
        }
    });
    support::server().tick();
    for task in tasks.lock().unwrap().drain(..) {
        task.join().unwrap();
    }
    assert_eq!(*seen.lock().unwrap(), [1], "diamonds that the command saw");
}

/// Which blocks have the diamonds at the start of a round.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Full {
    /// Each hopper takes the diamond of the barrel above it.
    Barrels,
    /// Each hopper puts its diamond into the barrel below it.
    Hoppers,
}

/// Fills a region with layers of hoppers and barrels and runs `call` in a handler of another world,
/// while the block entities of the overworld tick. Returns the rounds with a wrong count.
fn beside_the_hoppers_of_another_world(
    name: &str,
    full: Full,
    to: Option<BlockPos>,
    call: impl Fn(u64) + Send + Sync + 'static,
) -> Vec<(u64, u32)> {
    const ROUNDS: u64 = 24;
    let from = BlockPos::new(5_808, 100, 0);
    load_chunks(from);
    let other = {
        let _runtime = support::RUNTIME.enter();
        support::server().create_world(name.to_owned(), Dimension::OVERWORLD)
    };
    let fill = || {
        clear(from);
        if let Some(to) = to {
            clear(to);
        }
        for pos in region(from) {
            let barrel = (pos.0.y - from.0.y) % 2 == 1;
            let block = if barrel {
                &Block::BARREL
            } else {
                &Block::HOPPER
            };
            support::world().set_block_state(&pos, block.default_state.id, BlockFlags::empty());
            if barrel == (full == Full::Barrels) {
                let inventory = inventory_at(&pos).unwrap();
                inventory.set_stack(0, ItemStack::new(1, &Item::DIAMOND));
            }
        }
    };
    let total = u32::try_from(SIZE_X * SIZE_Y * SIZE_Z / 2).unwrap();
    let count = || diamonds_in(from) + to.map_or(0, diamonds_in) + diamonds_on_ground();
    fill();
    let deadline = Instant::now() + support::SLOW_RUNNER;
    // Nothing refills the highest full block. A lower one can fill and empty again in one tick.
    let highest = from.add(0, SIZE_Y - if full == Full::Barrels { 1 } else { 2 }, 0);
    while !inventory_at(&highest).unwrap().get_stack(0).is_empty() {
        assert!(Instant::now() < deadline, "the hoppers do not tick");
        support::server().tick();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(count(), total, "without a call");

    let round = Arc::new(AtomicU64::new(0));
    let armed = Arc::new(AtomicBool::new(false));
    on::<LevelTickEventPre, _>({
        let (round, armed) = (round.clone(), armed.clone());
        move |event| {
            if Arc::ptr_eq(&event.world, &other) && armed.swap(false, Ordering::AcqRel) {
                call(round.load(Ordering::Relaxed));
            }
        }
    });
    let mut wrong = Vec::new();
    for index in 0..ROUNDS {
        round.store(index, Ordering::Relaxed);
        fill();
        armed.store(true, Ordering::Release);
        support::server().tick();
        assert!(!armed.load(Ordering::Acquire), "the handler did not run");
        let count = count();
        if count != total {
            wrong.push((index, count));
        }
    }
    wrong
}

fn clone_beside_the_hoppers(name: &str, full: Full) -> Vec<(u64, u32)> {
    let to = BlockPos::new(5_808, 100, SIZE_Z);
    beside_the_hoppers_of_another_world(name, full, Some(to), |round| {
        std::thread::sleep(Duration::from_millis(round % 6));
        perform(
            "execute in minecraft:overworld run clone 5808 100 0 5815 115 7 5808 100 8 filtered minecraft:barrel move",
        );
    })
}

/// The handler makes the call itself, so it runs at once. The worlds tick in parallel.
#[test]
fn a_clone_move_of_a_handler_beside_the_hoppers_of_another_world_keeps_the_count() {
    let _serial = support::serial();
    let wrong = clone_beside_the_hoppers("review_clone", Full::Barrels);
    assert!(wrong.is_empty(), "(round, diamonds) of 512: {wrong:?}");
}

/// A hopper can still hold the barrel that the command moves away.
#[test]
fn a_clone_move_of_a_handler_beside_hoppers_that_fill_the_barrels_keeps_the_count() {
    let _serial = support::serial();
    let wrong = clone_beside_the_hoppers("review_clone_fill", Full::Hoppers);
    assert!(wrong.is_empty(), "(round, diamonds) of 512: {wrong:?}");
}

fn data_merge_beside_the_hoppers(name: &str, full: Full) -> Vec<(u64, u32)> {
    let from = BlockPos::new(5_808, 100, 0);
    beside_the_hoppers_of_another_world(name, full, None, move |_| {
        let end = Instant::now() + Duration::from_millis(40);
        while Instant::now() < end {
            for pos in region(from).filter(|pos| (pos.0.y - from.0.y) % 2 == 1) {
                let BlockPos(at) = pos;
                perform(&format!(
                    "execute in minecraft:overworld run data merge block {} {} {} {{CustomName:\"{}\"}}",
                    at.x,
                    at.y,
                    at.z,
                    rand::random::<u32>()
                ));
                if Instant::now() > end {
                    break;
                }
            }
        }
    })
}

/// `/data merge` reads the block entity, changes the data and builds a new one from it.
#[test]
fn a_data_merge_of_a_handler_beside_the_hoppers_of_another_world_keeps_the_count() {
    let _serial = support::serial();
    let wrong = data_merge_beside_the_hoppers("review_data", Full::Barrels);
    assert!(wrong.is_empty(), "(round, diamonds) of 512: {wrong:?}");
}

/// A hopper can still hold the block entity that the command replaces.
#[test]
fn a_data_merge_of_a_handler_beside_hoppers_that_fill_the_barrels_keeps_the_count() {
    let _serial = support::serial();
    let wrong = data_merge_beside_the_hoppers("review_data_fill", Full::Hoppers);
    assert!(wrong.is_empty(), "(round, diamonds) of 512: {wrong:?}");
}

/// A handler of the move of a hopper changes the name of the container that gets the item. In
/// `NeoForge` `/data` loads into the block entity that is there, and the hopper goes on with it.
#[test]
fn a_hopper_whose_target_gets_new_data_in_the_event_of_the_move_keeps_its_item() {
    let _serial = support::serial();
    let barrel = BlockPos::new(5_808, 100, 0);
    let hopper = barrel.add(0, 1, 0);
    load_chunks(barrel);
    let armed = Arc::new(AtomicBool::new(false));
    on::<InventoryMoveItemEvent, _>({
        let armed = armed.clone();
        move |event| {
            if event.target_pos == barrel && armed.swap(false, Ordering::AcqRel) {
                perform("data merge block 5808 100 0 {CustomName:\"named\"}");
            }
        }
    });
    let counts = [false, true].map(|with_the_command| {
        clear(barrel);
        let world = support::world();
        for (pos, block) in [(barrel, &Block::BARREL), (hopper, &Block::HOPPER)] {
            world.set_block_state(&pos, block.default_state.id, BlockFlags::empty());
        }
        armed.store(with_the_command, Ordering::Release);
        let inventory = inventory_at(&hopper).unwrap();
        inventory.set_stack(0, ItemStack::new(1, &Item::DIAMOND));
        let deadline = Instant::now() + support::SLOW_RUNNER;
        while !inventory.get_stack(0).is_empty() {
            assert!(Instant::now() < deadline, "the hopper does not tick");
            support::server().tick();
            std::thread::sleep(Duration::from_millis(5));
        }
        assert!(!armed.load(Ordering::Acquire), "the handler did not run");
        diamonds_in(barrel) + diamonds_on_ground()
    });
    assert_eq!(counts, [1, 1], "diamonds (without, with the command)");
}

/// The content of each kind of block stays once through a change of its data and a move, and
/// `/data` changes no block state, as `BlockEntity.loadAdditional` does not.
#[test]
fn the_content_of_each_block_survives_a_change_of_its_data_and_a_move() {
    type Fill = Result<&'static Item, &'static str>;
    let _serial = support::serial();
    let world = support::world();
    let at = BlockPos::new(5_808, 100, 0);
    let to = at.add(2, 0, 0);
    load_chunks(at);
    let campfire = "{Items:[{Slot:0b,id:\"minecraft:diamond\",count:1}]}";
    let lectern = "{Book:{id:\"minecraft:writable_book\",count:1}}";
    let bees =
        "{bees:[{entity_data:{id:\"minecraft:bee\"},min_ticks_in_hive:600,ticks_in_hive:0}]}";
    let recipes = "{RecipesUsed:{\"minecraft:iron_ingot_from_smelting_iron_ore\":5}}";
    let kinds: [(&Block, Fill, &str); 12] = [
        (&Block::OAK_SHELF, Ok(&Item::DIAMOND), "minecraft:diamond"),
        (
            &Block::CHISELED_BOOKSHELF,
            Ok(&Item::BOOK),
            "minecraft:book",
        ),
        (
            &Block::DECORATED_POT,
            Ok(&Item::DIAMOND),
            "minecraft:diamond",
        ),
        (
            &Block::JUKEBOX,
            Ok(&Item::MUSIC_DISC_13),
            "minecraft:music_disc_13",
        ),
        (&Block::BREWING_STAND, Ok(&Item::POTION), "minecraft:potion"),
        (&Block::FURNACE, Ok(&Item::DIAMOND), "minecraft:diamond"),
        (&Block::CRAFTER, Ok(&Item::DIAMOND), "minecraft:diamond"),
        (&Block::SHULKER_BOX, Ok(&Item::DIAMOND), "minecraft:diamond"),
        (&Block::CAMPFIRE, Err(campfire), "minecraft:diamond"),
        (&Block::LECTERN, Err(lectern), "minecraft:writable_book"),
        (&Block::BEEHIVE, Err(bees), "min_ticks_in_hive"),
        (
            &Block::FURNACE,
            Err(recipes),
            "iron_ingot_from_smelting_iron_ore",
        ),
    ];
    let count = |pos: &BlockPos, needle: &str| {
        let data = world.get_block_entity_nbt(pos);
        data.map_or(0, |data| format!("{data:?}").matches(needle).count())
    };
    let mut wrong = Vec::new();
    for (block, fill, needle) in kinds {
        clear(at);
        world.set_block_state(&at, block.default_state.id, BlockFlags::empty());
        match fill {
            Ok(item) => inventory_at(&at)
                .unwrap()
                .set_stack(0, ItemStack::new(1, item)),
            Err(data) => perform(&format!("data merge block 5808 100 0 {data}")),
        }
        let (state, filled) = (world.get_block_state_id(&at), count(&at, needle));
        let before = world.get_block_entity(&at).unwrap();
        perform("data merge block 5808 100 0 {review:1b}");
        assert!(
            !Arc::ptr_eq(&before, &world.get_block_entity(&at).unwrap()),
            "{}: the command did not run",
            block.name
        );
        let changed = (count(&at, needle), world.get_block_state_id(&at) == state);
        perform("clone 5808 100 0 5808 100 0 5810 100 0 replace move");
        let moved = (count(&at, needle), count(&to, needle));
        let dropped = world
            .entities
            .load()
            .iter()
            .filter(|entity| entity.cast_any().is::<ItemEntity>())
            .count();
        if (filled, changed, moved, dropped) != (1, (1, true), (0, 1), 0) {
            wrong.push((block.name, needle, filled, changed, moved, dropped));
        }
    }
    assert!(
        wrong.is_empty(),
        "(block, content, filled, (after /data, same state), (source, target) of /clone, on the \
         ground): {wrong:#?}"
    );
}

/// The gate used no timer before, so any executor could poll the call.
#[test]
fn a_thread_without_a_runtime_can_wait_for_the_gate() {
    let _serial = support::serial();
    let server = support::server();
    let ran = std::thread::spawn(|| futures::executor::block_on(server.run_between_ticks(|| 7)))
        .join()
        .map_err(|panic| {
            panic
                .downcast_ref::<String>()
                .cloned()
                .unwrap_or_else(|| "a panic".to_owned())
        });
    assert_eq!(ran, Ok(Ok(7)));
}

/// A handler that waits for a task of its own is a circle. The call of a plugin ends after 10 s,
/// so the close of a world has to end too.
#[test]
fn a_close_of_a_world_in_a_task_that_the_handler_waits_for_ends() {
    let _serial = support::serial();
    let _runtime = support::RUNTIME.enter();
    let name = "review_circle";
    let home = support::world();
    let arena = support::server().create_world(name.to_owned(), Dimension::OVERWORLD);
    let (player, mut peer) = support::player_with_peer(name, NegotiatedState::default());
    support::RUNTIME.spawn(async move {
        let _ = tokio::io::copy(&mut peer, &mut tokio::io::sink()).await;
    });
    player.set_client_loaded(true);
    let place = Vector3::new(8.5, 100.0, 8.5);
    player.get_entity().set_pos(place);
    support::RUNTIME.block_on(player.teleport_world(arena.clone(), place, None, None));
    assert!(Arc::ptr_eq(&player.world(), &arena));
    let (done, closed) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = support::server().run_between_ticks_blocking(|| {
            let (task_done, task) = mpsc::channel();
            support::RUNTIME.spawn(async move {
                player.teleport_world(home, place, None, None).await;
                let _ = task_done.send(support::server().unload_world(name).await);
            });
            let _ = done.send(task.recv());
        });
    });
    let result = closed.recv_timeout(Duration::from_secs(60));
    assert!(
        result.is_ok(),
        "the close and the gate still wait after 60 s"
    );
}

/// The last snapshot of a closing world is taken, and the world still accepts entities.
#[test]
fn an_entity_that_a_closing_world_accepts_is_not_lost() {
    let _serial = support::serial();
    let _runtime = support::RUNTIME.enter();
    let name = "review_closing";
    let open = || {
        let world = support::server().create_world(name.to_owned(), Dimension::OVERWORLD);
        let chunk = BlockPos::new(8, 100, 8).chunk_position();
        world.set_chunk_forced(chunk, true);
        let deadline = Instant::now() + support::SLOW_RUNNER;
        while !world.level.is_chunk_loaded(&chunk) {
            assert!(Instant::now() < deadline, "the chunk did not load");
            std::thread::sleep(Duration::from_millis(10));
        }
        world
    };
    let count = |world: &Arc<World>| {
        world
            .entities
            .load()
            .iter()
            .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
            .map(|entity| diamonds(&entity.get_item_stack().lock().unwrap()))
            .sum::<u32>()
    };
    let world = open();
    support::server().tick();
    let item = || {
        let place = Vector3::new(8.5, 100.0, 8.5);
        let entity = Entity::new(world.clone(), place, &EntityType::ITEM);
        Arc::new(ItemEntity::new(entity, ItemStack::new(1, &Item::DIAMOND)))
    };
    assert!(world.spawn_entity(item()));
    let closes = support::RUNTIME.spawn(support::server().unload_world(name));
    let (mut accepted, mut refused) = (1, 0);
    while support::server().get_world_by_name(name).is_some() && !closes.is_finished() {
        if world.spawn_entity(item()) {
            accepted += 1;
        } else {
            refused += 1;
        }
        std::thread::sleep(Duration::from_micros(200));
    }
    assert_eq!(support::RUNTIME.block_on(closes).unwrap(), Ok(()));
    let again = open();
    let deadline = Instant::now() + Duration::from_secs(10);
    while count(&again) < accepted && Instant::now() < deadline {
        support::server().tick();
        std::thread::sleep(Duration::from_millis(20));
    }
    // The last one can come after the end of the close.
    let back = count(&again);
    assert!(back >= 1, "the control: no item came back");
    assert!(
        back + 1 >= accepted,
        "{accepted} items accepted, {refused} refused, {back} in the save"
    );
}

/// A caller that goes away, such as a call with a time limit, does not end the unload. The world has
/// to load again after it.
#[test]
fn a_world_loads_again_after_an_unload_whose_caller_went_away() {
    let _serial = support::serial();
    let _runtime = support::RUNTIME.enter();
    let name = "review_dropped";
    let world = support::server().create_world(name.to_owned(), Dimension::OVERWORLD);
    support::RUNTIME.block_on(async {
        tokio::select! {
            biased;
            result = support::server().unload_world(name) => assert_eq!(result, Ok(())),
            () = std::future::ready(()) => {}
        }
    });
    let deadline = Instant::now() + support::SLOW_RUNNER;
    let load = || {
        support::server().try_create_world_with_seed(name.to_owned(), Dimension::OVERWORLD, None)
    };
    let again = loop {
        match load() {
            Ok(again) if !Arc::ptr_eq(&again, &world) => break Ok(again),
            Err(err) if Instant::now() > deadline => break Err(err),
            _ => assert!(Instant::now() < deadline, "the unload did not end"),
        }
        support::server().tick();
        std::thread::sleep(Duration::from_millis(20));
    };
    assert_eq!(again.map(|_| ()), Ok(()));
}
