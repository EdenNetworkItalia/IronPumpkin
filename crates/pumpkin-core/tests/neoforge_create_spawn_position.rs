//! `LevelEvent.CreateSpawnPosition` of `NeoForge` as `LevelEventCreateSpawnPosition`, against a
//! server of the support module. The support server creates a new world, so its startup fires
//! the event; a handler from `STARTUP_HOOK` sees it, as a native mod does.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::sync::{
    Arc, Mutex,
    atomic::{AtomicBool, Ordering},
};

use pumpkin_core::{
    plugin::{
        BoxFuture, EventHandler, EventPriority, level::LevelEventCreateSpawnPosition,
        startup::STARTUP_HOOK,
    },
    server::Server,
};
use pumpkin_data::dimension::Dimension;
use pumpkin_util::world_seed::Seed;
use pumpkin_world::{
    generation::generator::{GeneratorInit, VanillaGenerator},
    world_info::{WorldInfoReader, anvil::AnvilLevelInfo},
};

/// The spawn X and Z of `Seed(0)` on master, before the spawn search moved after the world
/// load.
const SEED_0_SPAWN: (i32, i32) = (-31, 6);

/// The spawn that the handler sets when `CANCEL` is set.
const HANDLER_SPAWN: (i32, i32, i32) = (123, 70, -456);

static SEEN: Mutex<Vec<String>> = Mutex::new(Vec::new());
static CANCEL: AtomicBool = AtomicBool::new(false);

struct Handler;

impl EventHandler<LevelEventCreateSpawnPosition> for Handler {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut LevelEventCreateSpawnPosition,
    ) -> BoxFuture<'a, ()> {
        let info = event.world.level_info.load();
        SEEN.lock().unwrap().push(format!(
            "{} {} {}",
            event.world.dimension == Dimension::OVERWORLD,
            info.spawn_x,
            info.spawn_z
        ));
        if CANCEL.load(Ordering::Relaxed) {
            event.world.level_info.rcu(|info| {
                let mut info = (**info).clone();
                (info.spawn_x, info.spawn_y, info.spawn_z) = HANDLER_SPAWN;
                info
            });
            event.cancelled = true;
        }
        Box::pin(async {})
    }
}

fn register(server: &Arc<Server>) {
    server
        .plugin_manager
        .register_with::<LevelEventCreateSpawnPosition, _>(
            Arc::new(Handler),
            EventPriority::Normal,
            true,
            false,
        );
}

fn server() -> &'static Arc<Server> {
    let _ = STARTUP_HOOK.set(register);
    support::server()
}

fn spawn_xz() -> (i32, i32) {
    let info = support::world().level_info.load();
    (info.spawn_x, info.spawn_z)
}

fn run_set_initial_spawn() {
    let world = support::world();
    let world_path = server().basic_config.get_world_path();
    support::RUNTIME
        .block_on(Server::set_initial_spawn(&world, &world_path))
        .unwrap();
}

/// The startup of a new world fires the event once, for the overworld, before the spawn search,
/// and a handler that does not cancel leaves the spawn of master: `level.dat` has it too.
#[test]
fn a_new_world_fires_create_spawn_position_once_and_keeps_the_spawn_of_master() {
    let _serial = support::serial();
    let server = server();

    assert_eq!(SEEN.lock().unwrap()[0], "true 0 0");
    let generator = VanillaGenerator::new(Seed(0), Dimension::OVERWORLD);
    let searched = generator.find_spawn_position();
    assert_eq!((searched.0.x, searched.0.z), SEED_0_SPAWN);
    assert_eq!(spawn_xz(), SEED_0_SPAWN);
    let saved = AnvilLevelInfo
        .read_world_info(&server.basic_config.get_world_path())
        .unwrap();
    assert_eq!((saved.spawn_x, saved.spawn_z), SEED_0_SPAWN);
}

/// A cancel keeps the spawn that the handler set and skips the vanilla search; without a cancel
/// the search sets the spawn X and Z again.
#[test]
fn cancel_create_spawn_position() {
    let _serial = support::serial();
    let server = server();

    CANCEL.store(true, Ordering::Relaxed);
    run_set_initial_spawn();
    CANCEL.store(false, Ordering::Relaxed);
    let info = support::world().level_info.load_full();
    assert_eq!((info.spawn_x, info.spawn_y, info.spawn_z), HANDLER_SPAWN);
    let saved = AnvilLevelInfo
        .read_world_info(&server.basic_config.get_world_path())
        .unwrap();
    assert_eq!((saved.spawn_x, saved.spawn_y, saved.spawn_z), HANDLER_SPAWN);

    run_set_initial_spawn();
    assert_eq!(spawn_xz(), SEED_0_SPAWN);
}
