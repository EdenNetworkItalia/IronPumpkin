//! Review of the gate between two ticks: what a plugin call that joins a tick can break.
//! Each test counts items or has a time limit.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    sync::{
        Arc, Barrier, Mutex,
        atomic::{AtomicBool, AtomicU64, AtomicUsize, Ordering},
        mpsc,
    },
    time::{Duration, Instant},
};

use pumpkin_core::{
    block::entities::hopper::HopperBlockEntity,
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
        level::tick::PlayerTickEventPost,
        world::level_tick::{LevelTickEventPost, LevelTickEventPre},
    },
    server::{PluginWait, Server, TickWaitError, ticker::Ticker},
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

/// Puts `block` at `pos`, with one diamond when it is a barrel.
fn place(pos: &BlockPos, block: &Block) {
    support::world().set_block_state(pos, block.default_state.id, BlockFlags::empty());
    if block == &Block::BARREL {
        inventory_at(pos)
            .unwrap()
            .set_stack(0, ItemStack::new(1, &Item::DIAMOND));
    }
}

/// A handler starts a task that performs `/clone ... move` and does not wait for it. The task joins
/// the tick, and the block entities tick while the command runs.
#[test]
fn a_joined_clone_move_beside_the_hoppers_of_the_tick_keeps_the_count() {
    const ROUNDS: u64 = 24;
    let _serial = support::serial();
    let from = BlockPos::new(5_808, 100, 0);
    let to = from.add(0, 0, SIZE_Z);
    load_chunks(from);
    let round = Arc::new(AtomicU64::new(0));
    let armed = Arc::new(AtomicBool::new(false));
    let tasks = Arc::new(Mutex::new(Vec::new()));
    on::<LevelTickEventPre, _>({
        let (round, armed, tasks) = (round.clone(), armed.clone(), tasks.clone());
        move |_| {
            if armed.swap(false, Ordering::AcqRel) {
                tasks.lock().unwrap().push(std::thread::spawn(|| {
                    perform(
                        "clone 5808 100 0 5815 115 7 5808 100 8 filtered minecraft:barrel move",
                    );
                }));
                // The work of the handler itself.
                std::thread::sleep(Duration::from_millis(1 + round.load(Ordering::Relaxed) % 6));
            }
        }
    });

    // The hoppers tick: without a command they take items out of the barrels.
    let fill = || {
        clear(from);
        clear(to);
        for pos in region(from) {
            let barrel = (pos.0.y - from.0.y) % 2 == 1;
            place(
                &pos,
                if barrel {
                    &Block::BARREL
                } else {
                    &Block::HOPPER
                },
            );
        }
    };
    let total = u32::try_from(SIZE_X * SIZE_Y * SIZE_Z / 2).unwrap();
    fill();
    let hoppers_hold = || -> u32 {
        region(from)
            .filter_map(|pos| support::world().get_block_entity(&pos))
            .filter(|entity| entity.as_any().is::<HopperBlockEntity>())
            .map(|entity| {
                let inventory = entity.get_inventory().unwrap();
                (0..inventory.size())
                    .map(|slot| diamonds(&inventory.get_stack(slot)))
                    .sum::<u32>()
            })
            .sum()
    };
    // The chunk ticks once its neighbors are loaded.
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while hoppers_hold() == 0 {
        assert!(Instant::now() < deadline, "the hoppers do not tick");
        support::server().tick();
        std::thread::sleep(Duration::from_millis(5));
    }
    assert_eq!(
        diamonds_in(from) + diamonds_on_ground(),
        total,
        "without a command"
    );

    let mut wrong = Vec::new();
    for index in 0..ROUNDS {
        round.store(index, Ordering::Relaxed);
        fill();
        armed.store(true, Ordering::Release);
        support::server().tick();
        for task in tasks.lock().unwrap().drain(..) {
            task.join().unwrap();
        }
        let count = diamonds_in(from) + diamonds_in(to) + diamonds_on_ground();
        if count != total {
            wrong.push((index, count));
        }
    }
    assert!(wrong.is_empty(), "(round, diamonds) of {total}: {wrong:?}");
}

/// Two plugins move the same region while a handler of a third one runs. Between two ticks the
/// second command finds air.
#[test]
fn two_joined_clone_moves_of_one_region_keep_the_count() {
    const ROUNDS: usize = 12;
    let _serial = support::serial();
    let from = BlockPos::new(5_808, 100, 0);
    let targets = [from.add(0, 0, SIZE_Z), from.add(SIZE_X, 0, 0)];
    load_chunks(from);
    let move_twice = || {
        let start = Arc::new(Barrier::new(2));
        let tasks = [
            "clone 5808 100 0 5815 115 7 5808 100 8 replace move",
            "clone 5808 100 0 5815 115 7 5816 100 0 replace move",
        ]
        .map(|command| {
            let start = start.clone();
            std::thread::spawn(move || {
                start.wait();
                perform(command);
            })
        });
        for task in tasks {
            task.join().unwrap();
        }
    };
    let armed = Arc::new(AtomicBool::new(false));
    on::<LevelTickEventPre, _>({
        let armed = armed.clone();
        move |_| {
            if armed.swap(false, Ordering::AcqRel) {
                move_twice();
            }
        }
    });
    let total = u32::try_from(SIZE_X * SIZE_Y * SIZE_Z).unwrap();
    let mut wrong = Vec::new();
    // The first rounds run without a tick: there the commands wait for each other.
    for round in 0..2 * ROUNDS {
        for corner in [from, targets[0], targets[1]] {
            clear(corner);
        }
        for pos in region(from) {
            place(&pos, &Block::BARREL);
        }
        if round < ROUNDS {
            move_twice();
        } else {
            armed.store(true, Ordering::Release);
            support::server().tick();
        }
        let count = diamonds_in(from)
            + diamonds_in(targets[0])
            + diamonds_in(targets[1])
            + diamonds_on_ground();
        if count != total {
            assert!(round >= ROUNDS, "the control fails: {count} of {total}");
            wrong.push((round, count));
        }
    }
    assert!(wrong.is_empty(), "(round, diamonds) of {total}: {wrong:?}");
}

/// The ticks that end in `time` while four tasks perform `command` one after another.
fn ticks_beside(command: &'static str, time: Duration) -> usize {
    const TASKS: usize = 4;
    let stop = Arc::new(AtomicBool::new(false));
    let tasks: Vec<_> = (0..TASKS)
        .map(|_| {
            let stop = stop.clone();
            std::thread::spawn(move || {
                while !stop.load(Ordering::Relaxed) {
                    perform(command);
                }
            })
        })
        .collect();
    let ticks = Arc::new(AtomicUsize::new(0));
    let ticker = std::thread::spawn({
        let (stop, ticks) = (stop.clone(), ticks.clone());
        move || {
            while !stop.load(Ordering::Relaxed) {
                support::server().tick();
                ticks.fetch_add(1, Ordering::Relaxed);
            }
        }
    });
    std::thread::sleep(time);
    let in_time = ticks.load(Ordering::Relaxed);
    stop.store(true, Ordering::Relaxed);
    for task in tasks {
        task.join().unwrap();
    }
    ticker.join().unwrap();
    in_time
}

/// Four tasks of plugins perform commands one after another, as a mass edit does. The gate is
/// fair, so a tick runs after the commands that waited before it.
#[test]
fn a_tick_ends_while_tasks_of_plugins_perform_commands() {
    let _serial = support::serial();
    let time = Duration::from_secs(10);
    let millisecond = || std::thread::sleep(Duration::from_millis(1));
    register("server-millisecond", None, millisecond);
    plugin_command("plugin-millisecond", millisecond);
    let beside_server_commands = ticks_beside("server-millisecond", time);
    let beside_plugin_commands = ticks_beside("plugin-millisecond", time);
    // 10 s are 200 ticks.
    assert!(
        beside_server_commands >= 200 && beside_plugin_commands >= 200,
        "ticks in {time:?}: {beside_server_commands} beside commands of the server, \
         {beside_plugin_commands} beside commands of a plugin"
    );
}

/// A handler moves an item between two players in two steps. A save that no plugin asked for, such
/// as the one of a timer, must not see the first step alone.
#[test]
fn a_save_of_the_server_does_not_see_half_of_a_handler() {
    let _serial = support::serial();
    let [giver, taker] = ["Giver", "Taker"].map(|name| {
        let player = support::player_with_writer(name);
        player.set_client_loaded(true);
        player
    });
    giver
        .inventory()
        .set_stack(0, ItemStack::new(1, &Item::DIAMOND));
    let in_files = {
        let ids = [&giver, &taker].map(|player| player.gameprofile.id);
        move || {
            ids.map(|id| {
                let data = support::server().player_data_storage.load_data(&id);
                format!("{:?}", data.unwrap()).matches("diamond").count()
            })
        }
    };
    let save = || async {
        let server = support::server();
        server.player_data_storage.save_all_players(server).await
    };
    assert!(support::RUNTIME.block_on(save()).is_ok());
    assert_eq!(in_files(), [1, 0], "the files before the move");
    let (sender, result) = mpsc::channel();
    let first = AtomicBool::new(true);
    on::<LevelTickEventPost, _>({
        let (giver, taker) = (giver.clone(), taker.clone());
        move |_| {
            if !first.swap(false, Ordering::Relaxed) {
                return;
            }
            let item = giver.inventory().remove_stack(0);
            let (done, saved) = mpsc::channel();
            // It stands for the timer of the periodic save.
            support::RUNTIME.spawn(async move {
                let _ = save().await;
                let _ = done.send(());
            });
            let saved_inside = saved.recv_timeout(Duration::from_secs(1)).is_ok();
            let in_files = in_files();
            taker.inventory().set_stack(0, item);
            sender.send((saved_inside, in_files)).unwrap();
            support::server().stop_token.cancel();
        }
    });
    Ticker::run(support::server());
    let (saved_inside, in_files) = result.recv().unwrap();
    assert!(
        !saved_inside,
        "the save ran inside the handler, diamonds in the files of [giver, taker]: {in_files:?}"
    );
}

/// The players tick in parallel. A command that one handler waits for runs beside the handler of
/// another player, so two commands of plugins that read and then write one value can meet.
#[test]
fn commands_of_handlers_in_a_parallel_phase_run_one_after_another() {
    const PLAYERS: usize = 8;
    let _serial = support::serial();
    for index in 0..PLAYERS {
        support::player(&format!("Parallel{index}")).set_client_loaded(true);
    }
    let (inside, together) = (Arc::new(AtomicUsize::new(0)), Arc::new(AtomicUsize::new(0)));
    let (now, most) = (inside.clone(), together.clone());
    plugin_command("alone", move || {
        most.fetch_max(now.fetch_add(1, Ordering::SeqCst) + 1, Ordering::SeqCst);
        std::thread::sleep(Duration::from_millis(5));
        now.fetch_sub(1, Ordering::SeqCst);
    });
    on::<PlayerTickEventPost, _>(|_| {
        // Another thread runs the call of a Wasm guest.
        std::thread::spawn(|| perform("alone")).join().unwrap();
    });
    support::server().tick();
    assert_eq!(together.load(Ordering::SeqCst), 1, "commands at one time");
}

/// A command block and a function run on a thread of the tick. The executor of a Wasm command asks
/// for the current runtime there (`pumpkin-wasm-host/src/commands/executor.rs`), and a panic of a
/// tick stops the server.
#[test]
fn a_thread_of_a_tick_has_a_runtime() {
    let _serial = support::serial();
    let has_runtime = support::server()
        .simulation_pool
        .install(|| tokio::runtime::Handle::try_current().is_ok());
    assert!(has_runtime);
}

/// The end of a game in an arena: a native plugin sends the last player home and closes the world.
/// Returns whether that ends, with `call` around it.
fn closes_an_arena(name: &'static str, call: fn(&mut dyn FnMut())) -> bool {
    let _runtime = support::RUNTIME.enter();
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
        call(&mut || {
            support::RUNTIME.block_on(async {
                player.teleport_world(home.clone(), place, None, None).await;
                let result = support::server().unload_world(name).await;
                assert_eq!(result, Ok(()));
            });
        });
        let _ = done.send(());
    });
    closed.recv_timeout(Duration::from_secs(30)).is_ok()
}

/// The close waits for the unloads of the player, and they wait for the gate that the call holds.
#[test]
fn a_plugin_closes_a_world_between_two_ticks() {
    let _serial = support::serial();
    let without_the_gate = closes_an_arena("review_free", |close| close());
    let with_a_plugin_wait = closes_an_arena("review_wait", |close| {
        let _ = support::server().run_between_ticks_blocking(|| {
            let _wait = PluginWait::start();
            close();
        });
    });
    let between_ticks = closes_an_arena("review_gate", |close| {
        let _ = support::server().run_between_ticks_blocking(close);
    });
    assert_eq!(
        (without_the_gate, with_a_plugin_wait, between_ticks),
        (true, true, true),
        "the close ends (without the gate, in the gate with a `PluginWait`, in the gate)"
    );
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
    let armed = Arc::new(AtomicBool::new(true));
    let first = armed.clone();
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
    let armed = Arc::new(AtomicUsize::new(PLAYERS));
    let left = armed.clone();
    on::<PlayerTickEventPost, _>(move |_| {
        if left
            .fetch_update(Ordering::SeqCst, Ordering::SeqCst, |left| {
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

/// Fills `from` with hoppers below barrels and runs `call` in a handler of another world, while the
/// block entities of the overworld tick. Returns the rounds with a wrong count.
fn beside_the_hoppers_of_another_world(
    name: &str,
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
            place(
                &pos,
                if barrel {
                    &Block::BARREL
                } else {
                    &Block::HOPPER
                },
            );
        }
    };
    let total = u32::try_from(SIZE_X * SIZE_Y * SIZE_Z / 2).unwrap();
    let count = || diamonds_in(from) + to.map_or(0, diamonds_in) + diamonds_on_ground();
    fill();
    let deadline = Instant::now() + support::SLOW_RUNNER;
    let top = from.add(0, 1, 0);
    while !inventory_at(&top).unwrap().get_stack(0).is_empty() {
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

/// The handler makes the call itself, so it runs at once. The worlds tick in parallel.
#[test]
fn a_clone_move_of_a_handler_beside_the_hoppers_of_another_world_keeps_the_count() {
    let _serial = support::serial();
    let to = BlockPos::new(5_808, 100, SIZE_Z);
    let wrong = beside_the_hoppers_of_another_world("review_clone", Some(to), |round| {
        std::thread::sleep(Duration::from_millis(round % 6));
        perform(
            "execute in minecraft:overworld run clone 5808 100 0 5815 115 7 5808 100 8 filtered minecraft:barrel move",
        );
    });
    assert!(wrong.is_empty(), "(round, diamonds) of 512: {wrong:?}");
}

/// `/data merge` reads the block entity, changes the data and builds a new one from it.
#[test]
fn a_data_merge_of_a_handler_beside_the_hoppers_of_another_world_keeps_the_count() {
    let _serial = support::serial();
    let from = BlockPos::new(5_808, 100, 0);
    let wrong = beside_the_hoppers_of_another_world("review_data", None, move |_| {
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
    });
    assert!(wrong.is_empty(), "(round, diamonds) of 512: {wrong:?}");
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
