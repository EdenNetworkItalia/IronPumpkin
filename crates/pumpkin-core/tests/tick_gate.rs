//! Calls of plugins against the ticks and the commands of the server. Each test has a time limit:
//! two calls that wait for each other fail the test.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicBool, AtomicUsize, Ordering},
        mpsc,
    },
    time::Duration,
};

use pumpkin_core::{
    command::{
        CommandSender,
        argument_builder::{ArgumentBuilder, command},
        context::command_context::CommandContext,
        node::{CommandExecutor, CommandExecutorResult, detached::CommandDetachedNode},
    },
    entity::EntityBase,
    net::java::neoforge::NegotiatedState,
    plugin::{
        BoxFuture, EventHandler, EventPriority, Payload,
        level::tick::PlayerTickEventPost,
        server::{server_tick_end::ServerTickEndEvent, server_tick_start::ServerTickStartEvent},
        world::level_tick::LevelTickEventPost,
    },
    server::{Server, ticker::Ticker},
};
use pumpkin_data::dimension::Dimension;
use pumpkin_util::math::vector3::Vector3;

const LIMIT: Duration = Duration::from_secs(60);

/// The time in which a call reaches the gate and waits there.
const ARRIVES: Duration = Duration::from_millis(300);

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

/// Handlers stay registered on the shared server, so each one runs for its own test only.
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

/// Registers a command as `Context::register_command` does for a plugin.
fn plugin_command(name: &'static str, run: impl Fn() + Send + Sync + 'static) {
    let mut node: CommandDetachedNode = command(name, "A test.").executes(Run(run)).into();
    node.meta.source = Some("test".to_owned());
    support::server().command_dispatcher.rcu(|dispatcher| {
        let mut dispatcher = (**dispatcher).clone();
        dispatcher.register(node.clone());
        Arc::new(dispatcher)
    });
}

/// A plugin command that counts its runs.
fn counter(name: &'static str) -> Arc<AtomicUsize> {
    let count = Arc::new(AtomicUsize::new(0));
    let runs = count.clone();
    plugin_command(name, move || {
        runs.fetch_add(1, Ordering::Relaxed);
    });
    count
}

/// Runs `task` on its own thread. Panics when it does not end.
fn within<R: Send + 'static>(what: &str, task: impl FnOnce() -> R + Send + 'static) -> R {
    let (done, result) = mpsc::channel();
    std::thread::spawn(move || {
        let _ = done.send(task());
    });
    let result = result.recv_timeout(LIMIT);
    assert!(result.is_ok(), "{what} does not end");
    result.unwrap()
}

fn perform(command: &str) {
    let server = support::server();
    let source = CommandSender::Console.into_source(server).with_silent();
    server
        .command_dispatcher
        .load()
        .handle_command(&source, command);
}

/// Performs a command as a Wasm guest does: another thread runs it, and the caller waits.
fn perform_as_guest(command: &'static str) {
    std::thread::spawn(move || {
        support::server().run_between_ticks_blocking(|| perform(command));
    })
    .join()
    .unwrap();
}

/// Runs `task` as a tick or a command does, with the gate held.
fn holding_the_gate(task: impl FnOnce()) {
    support::server().run_between_ticks_blocking(task);
}

fn fire_an_event() {
    let event = LevelTickEventPost::new(support::world());
    let server = support::server();
    server.plugin_manager.fire_blocking(server, event);
}

#[test]
fn a_handler_inside_a_tick_performs_a_command() {
    let _serial = support::serial();
    let count = counter("in-a-tick");
    let performed = AtomicBool::new(false);
    on::<LevelTickEventPost, _>(move |_| {
        if !performed.swap(true, Ordering::Relaxed) {
            perform_as_guest("in-a-tick");
        }
    });

    within("the tick", || support::server().tick());

    assert_eq!(count.load(Ordering::Relaxed), 1);
}

/// The players tick in parallel, and each one has a handler that performs a command.
#[test]
fn handlers_in_a_parallel_phase_perform_commands() {
    const PLAYERS: usize = 8;
    let _serial = support::serial();
    for index in 0..PLAYERS {
        support::player(&format!("Parallel{index}")).set_client_loaded(true);
    }
    let count = counter("in-parallel");
    let active = Arc::new(AtomicBool::new(true));
    let on_tick = active.clone();
    on::<PlayerTickEventPost, _>(move |event| {
        if on_tick.load(Ordering::Relaxed) && event.player.gameprofile.name.starts_with("Parallel")
        {
            perform_as_guest("in-parallel");
        }
    });

    within("the tick", || support::server().tick());

    active.store(false, Ordering::Relaxed);
    assert_eq!(count.load(Ordering::Relaxed), PLAYERS);
}

/// A task of a plugin waits for the end of the tick with a lock of the plugin, and then the tick
/// runs a handler that needs the lock. A Wasm guest has such a lock: the admission of its store.
#[test]
fn a_call_that_waits_with_the_lock_of_a_handler_runs() {
    let _serial = support::serial();
    let lock = Arc::new(Mutex::new(0));
    let active = Arc::new(AtomicBool::new(true));
    let (in_handler, on_tick) = (lock.clone(), active.clone());
    on::<LevelTickEventPost, _>(move |_| {
        if on_tick.load(Ordering::Relaxed) {
            *in_handler.lock().unwrap() += 1;
        }
    });
    let (held, is_held) = mpsc::channel();
    let (inside, is_inside) = mpsc::channel();
    let in_task = lock.clone();
    let task = std::thread::spawn(move || {
        within("the call of the plugin", move || {
            let mut value = in_task.lock().unwrap();
            held.send(()).unwrap();
            is_inside.recv().unwrap();
            support::server().run_between_ticks_blocking(|| *value += 10);
        });
    });
    is_held.recv().unwrap();

    within("the tick", move || {
        holding_the_gate(|| {
            inside.send(()).unwrap();
            std::thread::sleep(ARRIVES);
            fire_an_event();
        });
    });

    task.join().unwrap();
    active.store(false, Ordering::Relaxed);
    assert_eq!(*lock.lock().unwrap(), 11);
}

/// The same with the command of a plugin instead of an event.
#[test]
fn a_call_that_waits_with_the_lock_of_a_command_runs() {
    let _serial = support::serial();
    let lock = Arc::new(Mutex::new(0));
    let in_command = lock.clone();
    plugin_command("needs-the-lock", move || *in_command.lock().unwrap() += 1);
    let (held, is_held) = mpsc::channel();
    let (inside, is_inside) = mpsc::channel();
    let in_task = lock.clone();
    let task = std::thread::spawn(move || {
        within("the call of the plugin", move || {
            let mut value = in_task.lock().unwrap();
            held.send(()).unwrap();
            is_inside.recv().unwrap();
            support::server().run_between_ticks_blocking(|| *value += 10);
        });
    });
    is_held.recv().unwrap();

    within("the command", move || {
        holding_the_gate(|| {
            inside.send(()).unwrap();
            std::thread::sleep(ARRIVES);
            perform("needs-the-lock");
        });
    });

    task.join().unwrap();
    assert_eq!(*lock.lock().unwrap(), 11);
}

#[test]
fn two_plugins_command_each_other() {
    const DEPTH: usize = 6;
    const ROUNDS: usize = 20;
    let _serial = support::serial();
    let left = Arc::new(AtomicUsize::new(0));
    let runs = Arc::new(AtomicUsize::new(0));
    for (name, other) in [("ping", "pong"), ("pong", "ping")] {
        let (left, runs) = (left.clone(), runs.clone());
        plugin_command(name, move || {
            runs.fetch_add(1, Ordering::Relaxed);
            let goes_on = left.try_update(Ordering::Relaxed, Ordering::Relaxed, |left| {
                left.checked_sub(1)
            });
            if goes_on.is_ok() {
                perform_as_guest(other);
            }
        });
    }

    within("the commands", move || {
        for _ in 0..ROUNDS {
            left.store(DEPTH, Ordering::Relaxed);
            std::thread::scope(|scope| {
                scope.spawn(|| perform_as_guest("ping"));
                scope.spawn(|| perform_as_guest("pong"));
                scope.spawn(|| support::server().tick());
            });
        }
    });

    assert_eq!(runs.load(Ordering::Relaxed), ROUNDS * (DEPTH + 2));
}

/// Runs `call` once inside a tick as the import of a Wasm guest does: a worker of the runtime
/// runs it, and the handler waits for its end.
fn import_inside_a_tick<F>(what: &str, call: impl Fn() -> F + Send + Sync + 'static)
where
    F: Future<Output = ()> + Send + 'static,
{
    let ran = Arc::new(AtomicBool::new(false));
    let first = ran.clone();
    on::<LevelTickEventPost, _>(move |_| {
        if !first.swap(true, Ordering::Relaxed) {
            let (done, end) = mpsc::channel();
            let call = call();
            support::RUNTIME.spawn(async move {
                call.await;
                done.send(()).unwrap();
            });
            end.recv().unwrap();
        }
    });
    within(what, || support::server().tick());
    assert!(ran.load(Ordering::Relaxed), "{what} ran");
}

/// A teleport to another world and a respawn unload the chunks that the player leaves, and an
/// unload waits for the end of the tick.
#[test]
fn a_handler_inside_a_tick_moves_a_player_to_another_world() {
    let _serial = support::serial();
    let _runtime = support::RUNTIME.enter();
    let home = support::world();
    let other =
        support::server().create_world("tick_gate_nether".to_owned(), Dimension::THE_NETHER);
    // The respawn packet waits for the writer of the client.
    let (player, mut peer) = support::player_with_peer("Traveller", NegotiatedState::default());
    support::RUNTIME.spawn(async move {
        let _ = tokio::io::copy(&mut peer, &mut tokio::io::sink()).await;
    });
    player.set_client_loaded(true);
    let place = Vector3::new(8.5, 100.0, 8.5);
    player.get_entity().set_pos(place);

    let (traveller, target) = (player.clone(), other.clone());
    import_inside_a_tick("the teleport", move || {
        let (player, world) = (traveller.clone(), target.clone());
        async move { player.teleport_world(world, place, None, None).await }
    });
    assert!(Arc::ptr_eq(&player.world(), &other));

    let traveller = player.clone();
    import_inside_a_tick("the respawn", move || {
        let player = traveller.clone();
        async move { player.respawn().await }
    });
    assert!(Arc::ptr_eq(&player.world(), &home));

    // The world has the unloads of the player that left, and its close waits for them.
    import_inside_a_tick("the unload of the world", || async {
        let unloaded = support::server().unload_world("tick_gate_nether").await;
        assert_eq!(unloaded, Ok(()));
    });
    assert!(
        support::server()
            .get_world_by_name("tick_gate_nether")
            .is_none()
    );
}

/// The handlers of `ServerTickEvent` change the world as a tick does, so no command runs beside
/// them.
#[test]
fn the_events_around_a_tick_run_with_the_gate_held() {
    let _serial = support::serial();
    let inside = Arc::new(Mutex::new([None; 2]));
    let (start, end) = (inside.clone(), inside.clone());
    on::<ServerTickStartEvent, _>(move |_| {
        start.lock().unwrap()[0] = Some(support::server().is_inside_tick());
    });
    on::<ServerTickEndEvent, _>(move |_| {
        end.lock().unwrap()[1] = Some(support::server().is_inside_tick());
        support::server().stop_token.cancel();
    });

    within("the ticker", || Ticker::run(support::server()));

    assert_eq!(*inside.lock().unwrap(), [Some(true); 2], "[start, end]");
}

/// `/stop` from a handler inside a tick, while another plugin always has a call that waits.
#[test]
fn the_ticker_stops_while_a_plugin_call_waits() {
    let _serial = support::serial();
    let ticker = std::thread::spawn(|| within("the ticker", || Ticker::run(support::server())));
    let stopped = Arc::new(AtomicBool::new(false));
    let calls = Arc::new(AtomicUsize::new(0));
    let caller = std::thread::spawn({
        let (stopped, calls) = (stopped.clone(), calls.clone());
        move || {
            within("the calls of the plugin", move || {
                while !stopped.load(Ordering::Relaxed) {
                    support::server().run_between_ticks_blocking(|| {
                        calls.fetch_add(1, Ordering::Relaxed);
                        std::thread::sleep(Duration::from_millis(1));
                    });
                }
            });
        }
    });
    within("the calls beside the ticks", {
        let calls = calls.clone();
        move || {
            while calls.load(Ordering::Relaxed) < 20
                || support::server().tick_count.load(Ordering::Relaxed) < 5
            {
                std::thread::sleep(Duration::from_millis(5));
            }
        }
    });

    let performed = AtomicBool::new(false);
    on::<LevelTickEventPost, _>(move |_| {
        if !performed.swap(true, Ordering::Relaxed) {
            perform_as_guest("stop");
        }
    });

    ticker.join().unwrap();
    let before = calls.load(Ordering::Relaxed);
    within("a call after the last tick", move || {
        while calls.load(Ordering::Relaxed) == before {
            std::thread::sleep(Duration::from_millis(5));
        }
    });
    stopped.store(true, Ordering::Relaxed);
    caller.join().unwrap();
}

/// A panic in a call must not leave the gate closed.
#[test]
fn a_panic_between_two_ticks_opens_the_gate() {
    let _serial = support::serial();
    let result = std::panic::catch_unwind(|| {
        holding_the_gate(|| std::panic::resume_unwind(Box::new("in a command")));
    });
    assert!(result.is_err());
    assert!(!support::server().is_inside_tick());
    let lock = Mutex::new(());
    within("the next tick", || support::server().tick());
    drop(lock.lock().unwrap_or_else(PoisonError::into_inner));
}
