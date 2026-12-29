//! Task 2.18 of `openspec/changes/archive/2026-12-29-neoforge-shaped-plugin-api`: v0.2 Wasm plugins and native mods
//! share the one dispatch of `PluginManager::fire_dyn` for every event of the table "Mutators and
//! their events" of `design.md`, and the scenarios "One dispatch for native and Wasm handlers" and
//! "One event pipeline" of the spec `neoforge-event-bus`.
//!
//! The two plugins are real v0.2 guests of `crates/ironpumpkin-test-guest` (`dispatch-guest` and
//! `dispatch-peer`), loaded by the v0.2 host next to the native mods of this file. The test builds
//! them itself, with a nested `cargo build` into `target/tmp/wasm-dispatch/target`, so it needs
//! the `wasm32-wasip3` standard library and a host cargo. Android runs no host cargo, so the file
//! is empty there.
//!
//! ```text
//! rustup target add wasm32-wasip3
//! cargo test -p ironpumpkin-mods --test wasm_dispatch
//! ```
//!
//! Each event has four blocking handlers that receive cancelled events (native ones with
//! receive-canceled, Wasm ones always, see `Context::register_event`): the mod `dispatch` at `High` (N1),
//! `dispatch-guest` at `High` (W1, registered after the mod) and at `Normal` (W2), and the mod
//! `dispatch` at `Low` (N2). Each handler logs the field of the event that the test changes and
//! the cancel flag, and then runs the action that the test gave it. `dispatch-peer` registers the
//! same handlers after `dispatch-guest` and only logs, except in the scenario of the v0.2 world
//! call.
#![cfg(not(target_os = "android"))]
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

use std::{
    any::Any,
    collections::HashMap,
    fs::File,
    path::{Path, PathBuf},
    process::Command,
    sync::{Arc, LazyLock, Mutex, MutexGuard, PoisonError},
};

use ironpumpkin_mods::{ModInit, NativeMod, register_mod};
use pumpkin_core::{
    block::entities::{BlockEntity, barrel::BarrelBlockEntity},
    command::CommandSender,
    entity::{
        Entity, EntityBase, item::ItemEntity, living::LivingEntity, player::Player,
        projectile::owner::ProjectileOwner, r#type::from_type,
    },
    item::items::bow::BowItem,
    plugin::{
        BoxFuture, EventHandler, EventPriority, Payload,
        block::{block_break::BlockBreakEvent, block_place::BlockPlaceEvent},
        entity::{
            creature_spawn::{CreatureSpawnEvent, CreatureSpawnReason},
            entity_damage::EntityDamageEvent,
            entity_damage_by_block::EntityDamageByBlockEvent,
            entity_damage_by_entity::EntityDamageByEntityEvent,
            entity_death::{EntityDeathEvent, PlayerDeathEvent},
            entity_potion_effect::EntityPotionEffectEvent,
            entity_regain_health::EntityRegainHealthEvent,
            entity_spawn::EntitySpawnEvent,
            item_spawn::ItemSpawnEvent,
        },
        level::{
            BlockEventEntityPlaceEvent, EntityInvulnerabilityCheckEvent, EntityLeaveLevelEvent,
            ExplosionEventDetonate, ExplosionEventStart, ExplosionKnockbackEvent,
        },
        living::{
            DamageContainer, ItemDrop, LivingDamageEventPost, LivingDamageEventPre,
            LivingDropsEvent, LivingEntityUseItemEventStart, LivingEntityUseItemEventStop,
            LivingExperienceDropEvent, LivingKnockBackEvent, LivingShieldBlockEvent,
            MobEffectEventApplicable, MobEffectEventApplicableResult,
        },
        player::ArrowLooseEvent,
        startup::STARTUP_HOOK,
        world::lightning_strike::LightningStrikeEvent,
    },
    server::Server,
    world::ExplosionInteraction,
};
use pumpkin_data::{
    Block, BlockStateId, Enchantment,
    damage::DamageType,
    data_component_impl::EquipmentSlot,
    effect::StatusEffect,
    entity::EntityType,
    game_rules::{GameRule, GameRuleValue},
    item::Item,
    item_stack::ItemStack,
    potion::Effect,
};
use pumpkin_inventory::inventory::Inventory;
use pumpkin_util::{
    Hand,
    math::{position::BlockPos, vector3::Vector3},
    permission::PermissionLvl,
};
use pumpkin_wasm_host::WasmPluginLoader;
use pumpkin_world::world::BlockFlags;

const GUEST: &str = "dispatch-guest";
const PEER: &str = "dispatch-peer";

/// A field that the test reads and sets as text, the same text as in the guest.
trait Field {
    fn show(&self) -> String;
    fn assign(&mut self, value: &str);
}

macro_rules! parsed_field {
    ($($ty:ty),*) => {$(
        impl Field for $ty {
            fn show(&self) -> String {
                self.to_string()
            }

            fn assign(&mut self, value: &str) {
                *self = value.parse().unwrap();
            }
        }
    )*};
}

parsed_field!(bool, u8, u32, i32, f32);

/// The affected blocks of an explosion: the length, and a truncation.
impl Field for Vec<BlockPos> {
    fn show(&self) -> String {
        self.len().to_string()
    }

    fn assign(&mut self, value: &str) {
        self.truncate(value.parse().unwrap());
    }
}

/// The drops of a death: the length, and a truncation.
impl Field for Vec<ItemDrop> {
    fn show(&self) -> String {
        self.len().to_string()
    }

    fn assign(&mut self, value: &str) {
        self.truncate(value.parse().unwrap());
    }
}

/// A knockback: the vertical part, and a push straight up.
impl Field for Vector3<f64> {
    fn show(&self) -> String {
        self.y.to_string()
    }

    fn assign(&mut self, value: &str) {
        *self = Self::new(0.0, value.parse().unwrap(), 0.0);
    }
}

/// The damage of a hit: the container holds it, and a change goes through its setter.
impl Field for DamageContainer {
    fn show(&self) -> String {
        self.new_damage().to_string()
    }

    fn assign(&mut self, value: &str) {
        self.set_new_damage(value.parse().unwrap());
    }
}

impl Field for MobEffectEventApplicableResult {
    fn show(&self) -> String {
        match self {
            Self::Apply => "apply",
            Self::Default => "default",
            Self::DoNotApply => "do-not-apply",
        }
        .to_owned()
    }

    fn assign(&mut self, value: &str) {
        *self = match value {
            "apply" => Self::Apply,
            "do-not-apply" => Self::DoNotApply,
            _ => Self::Default,
        };
    }
}

/// What one native handler does with one event: on its fire number `nth` only, or on every fire.
#[derive(Default)]
struct Action {
    nth: Option<u32>,
    value: Option<String>,
    cancel: Option<bool>,
}

impl Action {
    /// Parses the settings of the IPC message `on` of the guest: `nth=2 value=3 cancel=true`.
    fn parse(settings: &str) -> Self {
        let mut action = Self::default();
        for setting in settings.split_whitespace() {
            let (name, value) = setting.split_once('=').unwrap();
            match name {
                "nth" => action.nth = Some(value.parse().unwrap()),
                "value" => action.value = Some(value.to_owned()),
                _ => {
                    assert_eq!(name, "cancel", "not a setting: {setting}");
                    action.cancel = Some(value.parse().unwrap());
                }
            }
        }
        action
    }
}

#[derive(Default)]
struct Native {
    actions: HashMap<(&'static str, u32), Action>,
    fires: HashMap<(&'static str, u32), u32>,
    log: Vec<String>,
    modb: Vec<String>,
}

static NATIVE: LazyLock<Mutex<Native>> = LazyLock::new(Mutex::default);

fn native() -> MutexGuard<'static, Native> {
    NATIVE.lock().unwrap_or_else(PoisonError::into_inner)
}

/// Logs what native handler `slot` sees, then runs its action.
fn record<E>(
    name: &'static str,
    slot: u32,
    event: &mut E,
    field: FieldView<E>,
    cancelled: CancelView<E>,
) {
    let mut native = native();
    let fire = native.fires.entry((name, slot)).or_default();
    *fire += 1;
    let fire = *fire;
    // The two views borrow the event one after the other: an event that keeps its damage behind
    // an accessor cannot lend the damage and the cancel flag together.
    let entry = format!(
        "{name} N{} {} {}",
        slot + 1,
        field(event).map_or_else(|| "-".to_owned(), |field| field.show()),
        cancelled(event).map_or_else(|| "-".to_owned(), |cancelled| cancelled.to_string()),
    );
    native.log.push(entry);
    let Some(action) = native.actions.get(&(name, slot)) else {
        return;
    };
    if action.nth.is_some_and(|nth| nth != fire) {
        return;
    }
    if let (Some(value), Some(field)) = (&action.value, field(event)) {
        field.assign(value);
    }
    if let (Some(cancel), Some(cancelled)) = (action.cancel, cancelled(event)) {
        *cancelled = cancel;
    }
}

type FieldView<E> = for<'a> fn(&'a mut E) -> Option<&'a mut dyn Field>;
type CancelView<E> = for<'a> fn(&'a mut E) -> Option<&'a mut bool>;

/// A native handler of the mod `dispatch`: N1 for slot 0, N2 for slot 1.
struct Probe<E> {
    name: &'static str,
    slot: u32,
    field: FieldView<E>,
    cancelled: CancelView<E>,
}

impl<E: Payload + Send + Sync + 'static> EventHandler<E> for Probe<E> {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut E,
    ) -> BoxFuture<'a, ()> {
        record(self.name, self.slot, event, self.field, self.cancelled);
        Box::pin(async {})
    }
}

/// Registers N1 and N2 for each event, with the field that the test changes and the cancel flag.
macro_rules! probes {
    ($cx:ident; $($event:ident => |$e:ident| ($field:expr, $cancel:expr)),* $(,)?) => {$(
        for (slot, priority) in [(0, EventPriority::High), (1, EventPriority::Low)] {
            // A view with no field or no cancel flag leaves the event unused.
            let field: FieldView<$event> = |$e| {
                let _ = &$e;
                $field
            };
            let cancelled: CancelView<$event> = |$e| {
                let _ = &$e;
                $cancel
            };
            $cx.register_event::<$event, _>(
                Arc::new(Probe { name: stringify!($event), slot, field, cancelled }),
                priority,
                true,
                true,
            );
        }
    )*};
}

/// The native mod of the four-handler chain.
struct DispatchMod;

impl NativeMod for DispatchMod {
    fn id(&self) -> &'static str {
        "dispatch"
    }

    fn display_name(&self) -> &'static str {
        "Dispatch"
    }

    fn version(&self) -> &'static str {
        "1.0.0"
    }

    fn init(&self, cx: &mut ModInit) {
        probes!(cx;
            BlockBreakEvent => |e| (Some(&mut e.exp), Some(&mut e.cancelled)),
            BlockPlaceEvent => |e| (None, Some(&mut e.cancelled)),
            BlockEventEntityPlaceEvent => |e| (None, Some(&mut e.cancelled)),
            EntitySpawnEvent => |e| (None, Some(&mut e.cancelled)),
            CreatureSpawnEvent => |e| (None, Some(&mut e.cancelled)),
            ItemSpawnEvent => |e| (None, Some(&mut e.cancelled)),
            LightningStrikeEvent => |e| (None, Some(&mut e.cancelled)),
            ExplosionEventStart => |e| (None, Some(&mut e.cancelled)),
            ExplosionEventDetonate => |e| (Some(&mut e.affected_blocks), None),
            ExplosionKnockbackEvent => |e| (Some(&mut e.knockback), None),
            EntityInvulnerabilityCheckEvent => |e| (Some(&mut e.invulnerable), None),
            EntityDamageEvent => |e| (Some(e.container_mut()), Some(&mut e.cancelled)),
            EntityDamageByEntityEvent => |e| (Some(&mut e.damage), Some(&mut e.cancelled)),
            EntityDamageByBlockEvent => |e| (Some(&mut e.damage), Some(&mut e.cancelled)),
            LivingShieldBlockEvent => |e| (Some(&mut e.blocked_damage), None),
            LivingKnockBackEvent => |e| (Some(&mut e.strength), Some(&mut e.cancelled)),
            LivingDamageEventPre => |e| (Some(e.container_mut()), None),
            LivingDamageEventPost => |_e| (None, None),
            EntityDeathEvent => |e| (Some(&mut e.dropped_exp), None),
            PlayerDeathEvent => |e| (Some(&mut e.dropped_exp), Some(&mut e.cancelled)),
            LivingExperienceDropEvent => |e| (
                Some(&mut e.dropped_experience),
                Some(&mut e.cancelled)
            ),
            LivingDropsEvent => |e| (Some(&mut e.drops), Some(&mut e.cancelled)),
            EntityRegainHealthEvent => |e| (Some(&mut e.amount), Some(&mut e.cancelled)),
            EntityLeaveLevelEvent => |_e| (None, None),
            LivingEntityUseItemEventStart => |e| (Some(&mut e.duration), Some(&mut e.cancelled)),
            LivingEntityUseItemEventStop => |e| (None, Some(&mut e.cancelled)),
            ArrowLooseEvent => |e| (Some(&mut e.charge), Some(&mut e.cancelled)),
            MobEffectEventApplicable => |e| (Some(&mut e.result), None),
            EntityPotionEffectEvent => |e| (Some(&mut e.amplifier), Some(&mut e.cancelled)),
        );
    }
}

/// Mod B of the scenarios: it watches breaks and spawns last, at `Lowest`.
struct ModB;

impl NativeMod for ModB {
    fn id(&self) -> &'static str {
        "modb"
    }

    fn display_name(&self) -> &'static str {
        "Mod B"
    }

    fn version(&self) -> &'static str {
        "1.0.0"
    }

    fn init(&self, cx: &mut ModInit) {
        cx.register_event::<BlockBreakEvent, _>(Arc::new(Watch), EventPriority::Lowest, true, true);
        cx.register_event::<EntitySpawnEvent, _>(
            Arc::new(Watch),
            EventPriority::Lowest,
            true,
            true,
        );
    }
}

register_mod!(DispatchMod);
register_mod!(ModB);

struct Watch;

impl EventHandler<BlockBreakEvent> for Watch {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut BlockBreakEvent,
    ) -> BoxFuture<'a, ()> {
        let player = event
            .player
            .as_ref()
            .map_or("none", |player| player.gameprofile.name.as_str());
        native()
            .modb
            .push(format!("break by {player}, cancelled {}", event.cancelled));
        Box::pin(async {})
    }
}

impl EventHandler<EntitySpawnEvent> for Watch {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntitySpawnEvent,
    ) -> BoxFuture<'a, ()> {
        // Only the pig of the spawn test counts: the chunk generation of the random seed spawns
        // the entities of its structures, such as the chest minecarts of a mineshaft.
        if event.entity_type != EntityType::PIG.id.to_string() {
            return Box::pin(async {});
        }
        let joined = event.world.get_entity_by_id(event.entity_id).is_some();
        native().modb.push(format!(
            "spawn of {}, joined {joined}, cancelled {}",
            event.entity_id, event.cancelled
        ));
        Box::pin(async {})
    }
}

/// Builds both guest targets into `target`, and returns their release directory. The nested
/// build needs a target directory of its own: the outer `cargo test` holds the lock of the main
/// one until the tests end. Cargo makes the build a no-op when the guests are fresh.
///
/// The two guests build one after the other: each rustc takes ~8 GB for the v0.2 bindings, and
/// two in parallel ran a 16 GB CI runner out of memory.
fn build_guests(target: &Path) -> PathBuf {
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    for guest in ["--lib", "--examples"] {
        let output = Command::new(&cargo)
            .current_dir(Path::new(env!("CARGO_MANIFEST_DIR")).join("../.."))
            .env("CARGO_TARGET_DIR", target)
            .args([
                "build",
                "--manifest-path",
                "crates/ironpumpkin-test-guest/Cargo.toml",
                "--target",
                "wasm32-wasip3",
                "--release",
                "--locked",
                guest,
            ])
            .output();
        assert!(
            output.is_ok(),
            "{} does not start: {:?}",
            Path::new(&cargo).display(),
            output.as_ref().err()
        );
        let output = output.unwrap();
        assert!(
            output.status.success(),
            "the build of the v0.2 test guests failed. If `std` is missing for `wasm32-wasip3`, \
             run `rustup target add wasm32-wasip3`:\n{}",
            String::from_utf8_lossy(&output.stderr)
        );
    }
    target.join("wasm32-wasip3/release")
}

/// The server with both mods and both plugins, created once per process.
///
/// The guests, the components and the compiled code that the loader keeps in `cache` live in one
/// directory for all processes of this test, so only the first process builds and compiles them
/// (about 6 s for each component in a debug build). The lock keeps a process from reading a file
/// that another process writes.
static SETUP: LazyLock<()> = LazyLock::new(|| {
    STARTUP_HOOK.set(ironpumpkin_mods::init_mods).unwrap();
    let server = support::server();
    // A chunk that ends its generation late would spawn animals into the log of a later run.
    support::world().set_game_rule(&GameRule::SpawnMobs, GameRuleValue::Bool(false));
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join("wasm-dispatch");
    std::fs::create_dir_all(&dir).unwrap();
    let lock = File::create(dir.join("load.lock")).unwrap();
    lock.lock().unwrap();
    let release = build_guests(&dir.join("target"));
    // The `wasm32-wasip3` target links a component, so the guests load as built.
    let guest = release.join("ironpumpkin_test_guest.wasm");
    let peer = release.join("examples/dispatch_peer.wasm");
    support::RUNTIME.block_on(async {
        server
            .plugin_manager
            .add_loader(server, Arc::new(WasmPluginLoader::new(false)))
            .await;
        for path in [guest, peer] {
            server
                .plugin_manager
                .try_load_plugin(server, &path)
                .await
                .unwrap();
        }
    });
    drop(lock);
    assert!(server.plugin_manager.is_plugin_active(GUEST));
    assert!(server.plugin_manager.is_plugin_active(PEER));
});

/// Takes the lock of the shared world, and starts the first run.
fn setup() -> MutexGuard<'static, ()> {
    LazyLock::force(&SETUP);
    let serial = support::serial();
    next_run();
    serial
}

fn ipc(plugin: &str, message: &str) -> String {
    let reply = support::RUNTIME
        .block_on(support::server().plugin_manager.send_message(
            "wasm-dispatch-test",
            plugin,
            message.as_bytes(),
        ))
        .unwrap()
        .unwrap();
    String::from_utf8(reply).unwrap()
}

/// Gives handler `handler` (N1, W1, W2, N2, or P1 and P2 of `dispatch-peer`) its action on
/// `event`: `nth=<n>`, `value=<v>`, `cancel=<bool>`.
fn act(handler: &str, event: &'static str, settings: &str) {
    match handler {
        "N1" | "N2" => {
            let slot = u32::from(handler == "N2");
            native()
                .actions
                .insert((event, slot), Action::parse(settings));
        }
        _ => {
            let (plugin, slot) = match handler {
                "W1" => (GUEST, 1),
                "W2" => (GUEST, 2),
                "P1" => (PEER, 1),
                _ => (PEER, 2),
            };
            ipc(plugin, &format!("on {event} {slot} {settings}"));
        }
    }
}

/// The entries of `event` in the log of `plugin`, without the event name, and the log taken.
fn guest_log(plugin: &str, event: &str) -> Vec<String> {
    let log = ipc(plugin, "log");
    assert!(
        !log.lines().any(|line| line.starts_with("error")),
        "{plugin}: {log}"
    );
    log.lines()
        .filter_map(|line| line.strip_prefix(event)?.strip_prefix(' '))
        .map(str::to_owned)
        .collect()
}

/// What the four handlers saw of `event`, in the order of the dispatch: for each fire, the
/// entries of N1, W1, W2 and N2.
fn seen(event: &str) -> Vec<String> {
    let native: Vec<String> = std::mem::take(&mut native().log)
        .into_iter()
        .filter_map(|line| Some(line.strip_prefix(event)?.strip_prefix(' ')?.to_owned()))
        .collect();
    let guest = guest_log(GUEST, event);
    let slot = |entries: &[String], slot: &str| -> Vec<String> {
        entries
            .iter()
            .filter(|entry| entry.starts_with(slot))
            .cloned()
            .collect()
    };
    let columns = [
        slot(&native, "N1"),
        slot(&guest, "W1"),
        slot(&guest, "W2"),
        slot(&native, "N2"),
    ];
    assert!(
        columns
            .iter()
            .all(|column| column.len() == columns[0].len()),
        "{event}: each handler sees each fire: {columns:?}"
    );
    (0..columns[0].len())
        .flat_map(|fire| columns.iter().map(move |column| column[fire].clone()))
        .collect()
}

/// Asserts that every fire of `event` matches `pattern`, the four entries of one fire, where `*`
/// matches any value.
fn assert_fires(event: &str, pattern: &[String; 4]) {
    let seen = seen(event);
    assert!(!seen.is_empty(), "{event} did not fire");
    let matches = |entry: &str, expected: &str| {
        let (entry, expected): (Vec<&str>, Vec<&str>) =
            (entry.split(' ').collect(), expected.split(' ').collect());
        entry.len() == expected.len()
            && entry
                .iter()
                .zip(&expected)
                .all(|(word, expected)| *expected == "*" || word == expected)
    };
    for fire in seen.chunks(4) {
        assert!(
            fire.iter()
                .zip(pattern)
                .all(|(entry, expected)| matches(entry, expected)),
            "{event}: {seen:?} does not match {pattern:?}"
        );
    }
}

fn fire(n1: &str, w1: &str, w2: &str, n2: &str) -> [String; 4] {
    [
        format!("N1 {n1}"),
        format!("W1 {w1}"),
        format!("W2 {w2}"),
        format!("N2 {n2}"),
    ]
}

/// Each handler sets the field of `event` to the next of `values`: N1 the first, W1 the second
/// and W2 the third. Each handler sees the value of the handler before it, so the chain proves
/// the order N1, W1, W2, N2 and the write-back from native to Wasm and from Wasm to native.
fn chain<T>(
    event: &'static str,
    values: [&str; 3],
    cancellable: bool,
    trigger: impl FnOnce() -> T,
) -> T {
    act("N1", event, &format!("value={}", values[0]));
    act("W1", event, &format!("value={}", values[1]));
    act("W2", event, &format!("value={}", values[2]));
    let result = trigger();
    let cancelled = if cancellable { "false" } else { "-" };
    assert_fires(
        event,
        &fire(
            &format!("* {cancelled}"),
            &format!("{} {cancelled}", values[0]),
            &format!("{} {cancelled}", values[1]),
            &format!("{} {cancelled}", values[2]),
        ),
    );
    result
}

/// The chain of [`chain`] on the cancel flag of an event without another settable field: N1
/// cancels, W1 un-cancels, W2 cancels and N2 un-cancels, so the action runs.
fn cancel_chain<T>(event: &'static str, trigger: impl FnOnce() -> T) -> T {
    act("N1", event, "cancel=true");
    act("W1", event, "cancel=false");
    act("W2", event, "cancel=true");
    act("N2", event, "cancel=false");
    let result = trigger();
    assert_fires(event, &fire("* false", "* true", "* false", "* true"));
    result
}

/// W1 cancels `event`: W2 and N2 get it cancelled.
fn wasm_cancels<T>(event: &'static str, trigger: impl FnOnce() -> T) -> T {
    act("W1", event, "cancel=true");
    let result = trigger();
    assert_fires(event, &fire("* false", "* false", "* true", "* true"));
    result
}

/// N1 cancels `event`: W1, W2 and N2 get it cancelled.
fn native_cancels<T>(event: &'static str, trigger: impl FnOnce() -> T) -> T {
    act("N1", event, "cancel=true");
    let result = trigger();
    assert_fires(event, &fire("* false", "* true", "* true", "* true"));
    result
}

/// An event without a settable field: all four handlers get each fire.
fn observe<T>(event: &'static str, trigger: impl FnOnce() -> T) -> T {
    let result = trigger();
    assert_fires(event, &fire("- -", "- -", "- -", "- -"));
    result
}

/// Clears the actions and the logs of all handlers, before a test and between two runs of one.
fn next_run() {
    *native() = Native::default();
    ipc(GUEST, "reset");
    ipc(PEER, "reset");
}

/// A position of the test `slot`, in a chunk of its own.
const fn spot(slot: i32) -> BlockPos {
    BlockPos::new(slot * 16 + 8, 120, 8)
}

fn load(pos: BlockPos) {
    let world = support::world();
    let chunk = pos.chunk_position();
    {
        let mut loading = world.level.chunk_loading.lock().unwrap();
        loading.add_force_ticket(chunk);
        loading.send_change();
    };
    let deadline = std::time::Instant::now() + support::SLOW_RUNNER;
    while !world.level.is_chunk_loaded(&chunk) {
        assert!(
            std::time::Instant::now() < deadline,
            "the chunk of {pos} did not load"
        );
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
}

fn set(pos: BlockPos, block: &Block) {
    support::world().set_block_state(&pos, block.default_state.id, BlockFlags::empty());
}

fn state_at(pos: BlockPos) -> BlockStateId {
    support::world().get_block_state_id(&pos)
}

/// A player at `x`, with the permission that ignores the spawn protection.
fn player_at(name: &str, x: f64) -> Arc<Player> {
    let player = support::player(name);
    player.permission_lvl.store(PermissionLvl::Four);
    player
        .living_entity
        .entity
        .set_pos(Vector3::new(x, 100.0, 0.5));
    player
}

fn create(entity_type: &'static EntityType, x: f64) -> Arc<dyn EntityBase> {
    from_type(
        entity_type,
        Vector3::new(x, 120.0, 0.5),
        &support::world(),
        uuid::Uuid::new_v4(),
    )
}

/// Spawns a mob of `entity_type` at `x`, in the air and away from the other tests.
fn spawn(entity_type: &'static EntityType, x: f64) -> Arc<dyn EntityBase> {
    let entity = create(entity_type, x);
    assert!(support::world().spawn_entity(entity.clone()));
    entity
}

fn living(entity: &Arc<dyn EntityBase>) -> &LivingEntity {
    entity.get_living_entity().unwrap()
}

fn health(entity: &Arc<dyn EntityBase>) -> f32 {
    living(entity).health.load()
}

fn is_live(entity: &Arc<dyn EntityBase>) -> bool {
    support::world()
        .get_entity_by_uuid(entity.get_entity().entity_uuid)
        .is_some()
}

fn count_near(entity_type: &EntityType, pos: Vector3<f64>) -> usize {
    support::world()
        .entities
        .load()
        .iter()
        .filter(|entity| {
            let entity = entity.get_entity();
            entity.entity_type == entity_type
                && entity.pos.load().squared_distance_to_vec(&pos) < 4.0
        })
        .count()
}

/// The experience points of the orbs near `pos`: the value of an orb times the orbs merged into
/// it, so the sum does not depend on how the orbs merge.
fn orb_points_near(pos: Vector3<f64>) -> i32 {
    support::world()
        .entities
        .load()
        .iter()
        .filter(|entity| entity.get_entity().pos.load().squared_distance_to_vec(&pos) < 4.0)
        .filter_map(|entity| {
            entity
                .cast_any()
                .downcast_ref::<pumpkin_core::entity::experience_orb::ExperienceOrbEntity>()
        })
        .map(|orb| orb.value() * orb.count())
        .sum()
}

/// The table row `World::break_block`, and the first scenario of "One dispatch for native and
/// Wasm handlers": a native handler at `High` cancels, and the Wasm handler at `Normal` gets the
/// event cancelled.
#[test]
fn block_break_event_of_break_block() {
    let _serial = setup();
    let pos = spot(2);
    load(pos);
    let player = player_at("Breaker", 40.5);
    let break_stone = || {
        set(pos, &Block::STONE);
        support::world().break_block(&pos, Some(&player), BlockFlags::NOTIFY_ALL);
        state_at(pos) != Block::STONE.default_state.id
    };

    assert!(chain("BlockBreakEvent", ["3", "4", "5"], true, break_stone));
    next_run();
    assert!(
        !wasm_cancels("BlockBreakEvent", break_stone),
        "the block stays"
    );
    next_run();
    assert!(
        !native_cancels("BlockBreakEvent", break_stone),
        "the block stays"
    );
}

/// The projectile of a mod: a mining laser with its shooter as the owner.
struct MiningLaser {
    entity: Entity,
    owner: ProjectileOwner,
}

impl EntityBase for MiningLaser {
    fn get_entity(&self) -> &Entity {
        &self.entity
    }

    fn get_living_entity(&self) -> Option<&LivingEntity> {
        None
    }

    fn cast_any(&self) -> &dyn Any {
        self
    }

    fn get_projectile_owner(&self) -> Option<&ProjectileOwner> {
        Some(&self.owner)
    }
}

/// The table row `World::destroy_block`, and the scenario "A projectile of a mod breaks a block":
/// the laser of mod A calls `destroy_block` with itself as the breaker, a v0.2 plugin cancels, and
/// the handler of mod B with receive-canceled gets the event cancelled, with the shooter.
#[test]
fn block_break_event_of_destroy_block_by_a_projectile() {
    let _serial = setup();
    let pos = spot(3);
    load(pos);
    let shooter = player_at("Shooter", 56.5);
    let world = support::world();
    let laser = MiningLaser {
        entity: Entity::new(world.clone(), shooter.position(), &EntityType::SNOWBALL),
        owner: ProjectileOwner::new(Some(&shooter.living_entity.entity)),
    };
    let hit = || {
        set(pos, &Block::STONE);
        world.destroy_block(&pos, true, Some(&laser))
    };

    assert!(!wasm_cancels("BlockBreakEvent", hit), "the block stays");
    assert_eq!(state_at(pos), Block::STONE.default_state.id);
    assert_eq!(native().modb, ["break by Shooter, cancelled true"]);
    next_run();
    assert!(!native_cancels("BlockBreakEvent", hit), "the block stays");
    next_run();
    assert!(chain("BlockBreakEvent", ["3", "4", "5"], true, hit));
    assert_eq!(state_at(pos), Block::AIR.default_state.id);
}

/// The table row `World::place_block` with a player: `BlockPlaceEvent`.
#[test]
fn block_place_event_of_place_block() {
    let _serial = setup();
    let pos = spot(4);
    load(pos);
    let player = player_at("Placer", 72.5);
    let place = || {
        set(pos, &Block::AIR);
        support::world().place_block(&pos, Block::STONE.default_state.id, player.as_ref())
            && state_at(pos) == Block::STONE.default_state.id
    };

    assert!(cancel_chain("BlockPlaceEvent", place));
    next_run();
    assert!(!wasm_cancels("BlockPlaceEvent", place));
    next_run();
    assert!(!native_cancels("BlockPlaceEvent", place));
}

/// The table row `World::place_block` with an entity that is not a player:
/// `BlockEventEntityPlaceEvent`.
#[test]
fn block_event_entity_place_event_of_place_block() {
    let _serial = setup();
    let pos = spot(5);
    load(pos);
    let pig = spawn(&EntityType::PIG, 88.5);
    let place = || {
        set(pos, &Block::AIR);
        support::world().place_block(&pos, Block::STONE.default_state.id, pig.as_ref())
            && state_at(pos) == Block::STONE.default_state.id
    };

    assert!(cancel_chain("BlockEventEntityPlaceEvent", place));
    next_run();
    assert!(!wasm_cancels("BlockEventEntityPlaceEvent", place));
    next_run();
    assert!(!native_cancels("BlockEventEntityPlaceEvent", place));
}

/// The table row `World::spawn_entity`, and the scenario "A plugin sees a mod spawn": the plugin
/// gets the event before the entity joins (mod B, which runs after the plugin, does not find the
/// entity yet), and its cancel returns `false` to the mod.
#[test]
fn entity_spawn_event_of_spawn_entity() {
    let _serial = setup();
    let spawn_pig = || {
        let pig = create(&EntityType::PIG, 1000.5);
        let spawned = support::world().spawn_entity(pig.clone());
        (spawned, is_live(&pig), pig.get_entity().entity_id)
    };

    let (spawned, live, id) = cancel_chain("EntitySpawnEvent", spawn_pig);
    assert!(spawned && live);
    assert_eq!(
        native().modb,
        [format!("spawn of {id}, joined false, cancelled false")]
    );
    next_run();
    let (spawned, live, _) = wasm_cancels("EntitySpawnEvent", spawn_pig);
    assert!(!spawned && !live, "the cancel returns false to the mod");
    next_run();
    let (spawned, live, _) = native_cancels("EntitySpawnEvent", spawn_pig);
    assert!(!spawned && !live);
}

/// The table row `World::spawn_entity_non_save`.
#[test]
fn entity_spawn_event_of_spawn_entity_non_save() {
    let _serial = setup();
    let spawn_pig = || {
        let pig = create(&EntityType::PIG, 1016.5);
        support::world().spawn_entity_non_save(pig.clone());
        is_live(&pig)
    };

    assert!(cancel_chain("EntitySpawnEvent", spawn_pig));
    next_run();
    assert!(!wasm_cancels("EntitySpawnEvent", spawn_pig));
    next_run();
    assert!(!native_cancels("EntitySpawnEvent", spawn_pig));
}

/// The table row `World::add_entity_silent`: the rider of a spawned mob fires its own
/// `EntitySpawnEvent`, the second fire, and a cancel keeps only the rider out.
#[test]
fn entity_spawn_event_of_a_rider() {
    let _serial = setup();
    let spawn_jockey = || {
        let spider = create(&EntityType::SPIDER, 1032.5);
        let rider = create(&EntityType::SKELETON, 1032.5);
        spider
            .get_mob()
            .unwrap()
            .get_mob_entity()
            .add_pending_rider(rider.clone());
        assert!(support::world().spawn_entity(spider.clone()));
        (is_live(&spider), is_live(&rider))
    };
    let first = fire("- false", "- false", "- false", "- false");

    act("W1", "EntitySpawnEvent", "nth=2 cancel=true");
    assert_eq!(spawn_jockey(), (true, false));
    let second = fire("- false", "- false", "- true", "- true");
    assert_eq!(seen("EntitySpawnEvent"), [first.clone(), second].concat());
    next_run();
    act("N1", "EntitySpawnEvent", "nth=2 cancel=true");
    assert_eq!(spawn_jockey(), (true, false));
    let second = fire("- false", "- true", "- true", "- true");
    assert_eq!(seen("EntitySpawnEvent"), [first, second].concat());
}

/// The table row `World::spawn_creature`: `CreatureSpawnEvent`, then `EntitySpawnEvent`.
#[test]
fn creature_spawn_event_of_spawn_creature() {
    let _serial = setup();
    let player = player_at("Breeder", 1048.5);
    let spawn_zombie = || {
        let zombie = create(&EntityType::ZOMBIE, 1048.5);
        let spawned = support::world().spawn_creature(
            zombie.clone(),
            CreatureSpawnReason::SpawnerEgg,
            Some(player.clone()),
        );
        spawned && is_live(&zombie)
    };

    assert!(cancel_chain("CreatureSpawnEvent", spawn_zombie));
    next_run();
    assert!(!wasm_cancels("CreatureSpawnEvent", spawn_zombie));
    next_run();
    assert!(!native_cancels("CreatureSpawnEvent", spawn_zombie));
}

/// The table row `World::drop_stack`: `ItemSpawnEvent`, then `EntitySpawnEvent`.
#[test]
fn item_spawn_event_of_drop_stack() {
    let _serial = setup();
    let pos = spot(6);
    load(pos);
    let center = pos.to_centered_f64();
    let drop_diamond = || {
        let before = count_near(&EntityType::ITEM, center);
        support::world().drop_stack(&pos, ItemStack::new(1, &Item::DIAMOND));
        count_near(&EntityType::ITEM, center) - before
    };

    assert_eq!(cancel_chain("ItemSpawnEvent", drop_diamond), 1);
    next_run();
    assert_eq!(wasm_cancels("ItemSpawnEvent", drop_diamond), 0);
    next_run();
    assert_eq!(native_cancels("ItemSpawnEvent", drop_diamond), 0);
}

/// The table row `World::scatter_stack`: `EntitySpawnEvent` for the stack.
#[test]
fn entity_spawn_event_of_scatter_stack() {
    let _serial = setup();
    let pos = spot(7);
    load(pos);
    let center = pos.to_centered_f64();
    let scatter = || {
        let before = count_near(&EntityType::ITEM, center);
        support::world().scatter_stack(
            center.x,
            center.y,
            center.z,
            ItemStack::new(1, &Item::STICK),
        );
        count_near(&EntityType::ITEM, center) - before
    };

    assert_eq!(cancel_chain("EntitySpawnEvent", scatter), 1);
    next_run();
    assert_eq!(wasm_cancels("EntitySpawnEvent", scatter), 0);
    next_run();
    assert_eq!(native_cancels("EntitySpawnEvent", scatter), 0);
}

/// The table row `World::strike_lightning`: `LightningStrikeEvent`, then `EntitySpawnEvent`.
#[test]
fn lightning_strike_event_of_strike_lightning() {
    let _serial = setup();
    let pos = Vector3::new(1064.5, 120.0, 0.5);
    let strike = || {
        let before = count_near(&EntityType::LIGHTNING_BOLT, pos);
        support::world().strike_lightning(pos, true);
        count_near(&EntityType::LIGHTNING_BOLT, pos) - before
    };

    assert_eq!(cancel_chain("LightningStrikeEvent", strike), 1);
    next_run();
    assert_eq!(wasm_cancels("LightningStrikeEvent", strike), 0);
    next_run();
    assert_eq!(native_cancels("LightningStrikeEvent", strike), 0);
}

/// Dirt at `pos` and air around it, for an explosion at its center.
fn dirt_at(pos: BlockPos) {
    load(pos);
    for dx in -2..=2 {
        for dy in -2..=2 {
            for dz in -2..=2 {
                set(pos.offset(Vector3::new(dx, dy, dz)), &Block::AIR);
            }
        }
    }
    set(pos, &Block::DIRT);
}

fn explode(pos: BlockPos) -> bool {
    dirt_at(pos);
    support::world().explode(pos.to_centered_f64(), 4.0, ExplosionInteraction::Tnt);
    state_at(pos) == Block::DIRT.default_state.id
}

/// The table row `World::explode`: `ExplosionEventStart` (`ExplosionEvent.Start`). Its only
/// settable field is the cancel flag.
#[test]
fn explosion_event_start_of_explode() {
    let _serial = setup();
    let pos = spot(8);

    assert!(!cancel_chain("ExplosionEventStart", || explode(pos)));
    next_run();
    assert!(
        wasm_cancels("ExplosionEventStart", || explode(pos)),
        "the dirt stays"
    );
    next_run();
    assert!(
        native_cancels("ExplosionEventStart", || explode(pos)),
        "the dirt stays"
    );
}

/// The table row `World::explode`: `ExplosionEventDetonate`. Five blocks of dirt are affected,
/// and the chain truncates them to 3, 2 and none, so the dirt stays.
#[test]
fn explosion_event_detonate_of_explode() {
    let _serial = setup();
    let pos = spot(9);
    let column = [
        pos,
        pos.up(),
        pos.down(),
        pos.offset(Vector3::new(1, 0, 0)),
        pos.offset(Vector3::new(-1, 0, 0)),
    ];

    chain("ExplosionEventDetonate", ["3", "2", "0"], false, || {
        dirt_at(pos);
        for dirt in column {
            set(dirt, &Block::DIRT);
        }
        support::world().explode(pos.to_centered_f64(), 4.0, ExplosionInteraction::Tnt);
    });
    assert!(
        column
            .iter()
            .all(|dirt| state_at(*dirt) == Block::DIRT.default_state.id)
    );
}

/// The table row `World::explode`: `ExplosionKnockbackEvent` for an item next to the explosion,
/// which takes the knockback of the last handler.
#[test]
fn explosion_knockback_event_of_explode() {
    let _serial = setup();
    let pos = spot(10);
    dirt_at(pos);
    let world = support::world();
    let item = Arc::new(ItemEntity::new(
        Entity::new(
            world.clone(),
            pos.up().offset(Vector3::new(1, 0, 0)).to_centered_f64(),
            &EntityType::ITEM,
        ),
        ItemStack::new(1, &Item::STICK),
    ));
    world.spawn_entity(item.clone());
    next_run();

    chain("ExplosionKnockbackEvent", ["5", "6", "7"], false, || {
        world.explode(pos.up().to_centered_f64(), 4.0, ExplosionInteraction::Tnt);
    });
    let velocity = item.get_entity().velocity.load();
    assert!(velocity.y >= 7.0 && velocity.x < 1.0, "{velocity:?}");
}

/// The table row `EntityBase::damage`: `EntityInvulnerabilityCheckEvent`. W2 leaves the pig
/// invulnerable, so it takes no damage.
#[test]
fn entity_invulnerability_check_event_of_damage() {
    let _serial = setup();
    let pig = spawn(&EntityType::PIG, 1080.5);
    let health = health(&pig);

    // A bool cannot give three handlers three distinct values, so this chain does not prove the
    // order; the rows with numeric or enum fields do.
    chain(
        "EntityInvulnerabilityCheckEvent",
        ["true", "false", "true"],
        false,
        || pig.damage(pig.as_ref(), 2.0, DamageType::GENERIC),
    );
    assert_eq!(self::health(&pig), health);
}

/// Damages a fresh pig at `x` by 5 with `hit`, and returns the damage it took.
fn damage_taken(x: f64, hit: impl FnOnce(&Arc<dyn EntityBase>)) -> f32 {
    let pig = spawn(&EntityType::PIG, x);
    let before = health(&pig);
    hit(&pig);
    before - health(&pig)
}

fn generic(pig: &Arc<dyn EntityBase>) {
    pig.damage(pig.as_ref(), 5.0, DamageType::GENERIC);
}

/// The table row `EntityBase::damage`: `EntityDamageEvent` (`NeoForge`
/// `LivingIncomingDamageEvent`), and the second scenario of "One dispatch for native and Wasm
/// handlers": the Wasm handler at `High` cancels, and the native handler at `Low` gets the event
/// cancelled, and the entity takes no damage.
#[test]
fn entity_damage_event_of_damage() {
    let _serial = setup();

    let taken = chain("EntityDamageEvent", ["4", "3", "2"], true, || {
        damage_taken(1096.5, generic)
    });
    assert_eq!(taken, 2.0);
    next_run();
    assert_eq!(
        wasm_cancels("EntityDamageEvent", || damage_taken(1112.5, generic)),
        0.0
    );
    next_run();
    assert_eq!(
        native_cancels("EntityDamageEvent", || damage_taken(1128.5, generic)),
        0.0
    );
}

/// The table row `EntityBase::kill`: the damage events of the kill damage.
#[test]
fn entity_damage_event_of_kill() {
    let _serial = setup();
    let kill = |x: f64| {
        let pig = spawn(&EntityType::PIG, x);
        pig.kill(pig.as_ref());
        health(&pig) > 0.0
    };

    assert!(
        wasm_cancels("EntityDamageEvent", || kill(1144.5)),
        "the pig lives"
    );
    next_run();
    assert!(
        native_cancels("EntityDamageEvent", || kill(1160.5)),
        "the pig lives"
    );
    next_run();
    assert!(!kill(1176.5));
}

/// The table row `EntityBase::damage` with a source entity: `EntityDamageByEntityEvent`.
#[test]
fn entity_damage_by_entity_event_of_damage() {
    let _serial = setup();
    let attacker = player_at("Attacker", 1192.5);
    let by_attacker = |pig: &Arc<dyn EntityBase>| {
        pig.damage_with_context(
            pig.as_ref(),
            5.0,
            DamageType::GENERIC,
            None,
            Some(attacker.as_ref()),
            Some(attacker.as_ref()),
        );
    };

    let taken = chain("EntityDamageByEntityEvent", ["4", "3", "2"], true, || {
        damage_taken(1192.5, by_attacker)
    });
    assert_eq!(taken, 2.0);
    next_run();
    let taken = wasm_cancels("EntityDamageByEntityEvent", || {
        damage_taken(1208.5, by_attacker)
    });
    assert_eq!(taken, 0.0);
    next_run();
    let taken = native_cancels("EntityDamageByEntityEvent", || {
        damage_taken(1224.5, by_attacker)
    });
    assert_eq!(taken, 0.0);
}

/// The table row `EntityBase::damage` with a block position: `EntityDamageByBlockEvent`.
#[test]
fn entity_damage_by_block_event_of_damage() {
    let _serial = setup();
    let by_block = |pig: &Arc<dyn EntityBase>| {
        let at = pig.get_entity().pos.load();
        pig.damage_with_context(pig.as_ref(), 5.0, DamageType::GENERIC, Some(at), None, None);
    };

    let taken = chain("EntityDamageByBlockEvent", ["4", "3", "2"], true, || {
        damage_taken(1240.5, by_block)
    });
    assert_eq!(taken, 2.0);
    next_run();
    assert_eq!(
        wasm_cancels("EntityDamageByBlockEvent", || damage_taken(
            1256.5, by_block
        )),
        0.0
    );
    next_run();
    assert_eq!(
        native_cancels("EntityDamageByBlockEvent", || damage_taken(
            1272.5, by_block
        )),
        0.0
    );
}

/// The table row `EntityBase::damage` of a player with a raised shield: `LivingShieldBlockEvent`.
/// The shield blocks 1 of the 4 damage that W2 leaves.
#[test]
fn living_shield_block_event_of_damage() {
    let _serial = setup();
    let player = player_at("Blocker", 1288.5);
    let shield = ItemStack::new(1, &Item::SHIELD);
    player.living_entity.set_active_hand(
        Hand::Right,
        shield.clone(),
        shield.get_max_use_time() - 10,
    );
    let health = player.living_entity.health.load();
    next_run();

    chain("LivingShieldBlockEvent", ["3", "2", "1"], false, || {
        // In front of the player, which looks along +z.
        player.living_entity.damage_with_context(
            player.as_ref(),
            4.0,
            DamageType::MOB_ATTACK,
            Some(Vector3::new(1288.5, 100.0, 3.5)),
            None,
            None,
        )
    });
    assert_eq!(player.living_entity.health.load(), health - 3.0);
}

fn horizontal_speed(entity: &Arc<dyn EntityBase>) -> f64 {
    let velocity = entity.get_entity().velocity.load();
    velocity.x.hypot(velocity.z)
}

/// The table row `EntityBase::damage` by an attacker: `LivingKnockBackEvent`.
#[test]
fn living_knock_back_event_of_damage() {
    let _serial = setup();
    let attacker = player_at("Shover", 1304.5);
    let knock = |x: f64| {
        let pig = spawn(&EntityType::PIG, x);
        pig.damage_with_context(
            pig.as_ref(),
            1.0,
            DamageType::PLAYER_ATTACK,
            None,
            Some(attacker.as_ref()),
            Some(attacker.as_ref()),
        );
        horizontal_speed(&pig)
    };

    let speed = chain(
        "LivingKnockBackEvent",
        ["0.25", "0.5", "0.75"],
        true,
        || knock(1306.5),
    );
    assert!((speed - 0.75).abs() < 1e-6, "{speed}");
    next_run();
    assert_eq!(wasm_cancels("LivingKnockBackEvent", || knock(1322.5)), 0.0);
    next_run();
    assert_eq!(
        native_cancels("LivingKnockBackEvent", || knock(1338.5)),
        0.0
    );
}

/// The table row `EntityBase::damage`: `LivingDamageEventPre` sets the damage that the health
/// takes, and `LivingDamageEventPost` reaches all handlers.
#[test]
fn living_damage_events_of_damage() {
    let _serial = setup();

    let taken = chain("LivingDamageEventPre", ["4", "3", "2"], false, || {
        damage_taken(1354.5, generic)
    });
    assert_eq!(taken, 2.0);
    next_run();
    assert_eq!(
        observe("LivingDamageEventPost", || damage_taken(1370.5, generic)),
        5.0
    );
}

/// The table row "the damage that kills" for a mob: `EntityDeathEvent`. The fire site reads no
/// field; the chain changes `dropped_exp` to show the order.
#[test]
fn entity_death_event_of_a_kill_damage() {
    let _serial = setup();

    let taken = chain("EntityDeathEvent", ["1", "2", "3"], false, || {
        damage_taken(1386.5, |pig| {
            pig.damage(pig.as_ref(), 1000.0, DamageType::GENERIC);
        })
    });
    assert!(taken > 0.0);
}

/// The table rows "the damage that kills" and `Player::kill` for a player: `PlayerDeathEvent`.
/// A cancel skips the death handling of the player, so no death location is recorded.
#[test]
fn player_death_event_of_player_kill() {
    let _serial = setup();
    let die = |name: &str, x: f64| {
        let player = player_at(name, x);
        player.kill();
        player.last_death_location.lock().unwrap().is_some()
    };

    assert!(chain("PlayerDeathEvent", ["1", "2", "3"], true, || die(
        "Victim", 1402.5
    )));
    next_run();
    assert!(!wasm_cancels("PlayerDeathEvent", || die("Spared", 1418.5)));
    next_run();
    assert!(!native_cancels("PlayerDeathEvent", || die("Saved", 1434.5)));
}

/// The table row "the damage that kills" for a mob that a player kills:
/// `LivingExperienceDropEvent`. The test sums the points: the two orbs of value 1 can merge.
#[test]
fn living_experience_drop_event_of_a_kill_damage() {
    let _serial = setup();
    let killer = player_at("Hunter", 1450.5);
    let hunt = |x: f64| {
        let zombie = spawn(&EntityType::ZOMBIE, x);
        let pos = zombie.get_entity().pos.load();
        zombie.damage_with_context(
            zombie.as_ref(),
            1000.0,
            DamageType::GENERIC,
            None,
            Some(killer.as_ref()),
            Some(killer.as_ref()),
        );
        orb_points_near(pos)
    };

    assert_eq!(
        chain(
            "LivingExperienceDropEvent",
            ["20", "16", "12"],
            true,
            || hunt(1452.5)
        ),
        12
    );
    next_run();
    assert_eq!(
        wasm_cancels("LivingExperienceDropEvent", || hunt(1468.5)),
        0
    );
    next_run();
    assert_eq!(
        native_cancels("LivingExperienceDropEvent", || hunt(1484.5)),
        0
    );
}

/// The table row "the damage that kills" for a mob that drops items: `LivingDropsEvent`. The
/// handlers cut the list of three drops down to one, and a cancel spawns none.
#[test]
fn living_drops_event_of_a_death() {
    let _serial = setup();
    let die = |x: f64| {
        let villager = spawn(&EntityType::VILLAGER, x);
        let mob = villager.get_mob().unwrap().get_mob_entity();
        for (slot, item) in [
            (EquipmentSlot::MAIN_HAND, &Item::DIAMOND_SWORD),
            (EquipmentSlot::HEAD, &Item::IRON_HELMET),
            (EquipmentSlot::FEET, &Item::IRON_BOOTS),
        ] {
            mob.set_item_slot_and_drop_when_killed(&slot, ItemStack::new(1, item));
        }
        let pos = villager.get_entity().pos.load();
        living(&villager).damage_with_context(
            villager.as_ref(),
            1000.0,
            DamageType::GENERIC,
            None,
            None,
            None,
        );
        count_near(&EntityType::ITEM, pos)
    };

    assert_eq!(
        chain("LivingDropsEvent", ["2", "1", "1"], true, || die(3100.5)),
        1
    );
    next_run();
    assert_eq!(wasm_cancels("LivingDropsEvent", || die(3116.5)), 0);
    next_run();
    assert_eq!(native_cancels("LivingDropsEvent", || die(3132.5)), 0);
}

/// The table row `LivingEntity::heal`: `EntityRegainHealthEvent` sets the amount.
#[test]
fn entity_regain_health_event_of_heal() {
    let _serial = setup();
    let zombie = spawn(&EntityType::ZOMBIE, 1500.5);
    let heal = || {
        living(&zombie).set_health(5.0);
        living(&zombie).heal(1.0);
        health(&zombie)
    };

    assert_eq!(
        chain("EntityRegainHealthEvent", ["2", "3", "4"], true, heal),
        9.0
    );
    next_run();
    assert_eq!(wasm_cancels("EntityRegainHealthEvent", heal), 5.0);
    next_run();
    assert_eq!(native_cancels("EntityRegainHealthEvent", heal), 5.0);
}

/// The table row `Entity::remove`: `EntityLeaveLevelEvent` reaches all handlers.
#[test]
fn entity_leave_level_event_of_remove() {
    let _serial = setup();
    let pig = spawn(&EntityType::PIG, 1516.5);
    next_run();

    assert!(!observe("EntityLeaveLevelEvent", || {
        pig.get_entity().remove();
        is_live(&pig)
    }));
}

/// The table row `LivingEntity::set_active_hand`: `LivingEntityUseItemEventStart` sets the
/// duration of the use.
#[test]
fn living_entity_use_item_event_start_of_set_active_hand() {
    let _serial = setup();
    let eat = |x: f64| {
        let zombie = spawn(&EntityType::ZOMBIE, x);
        living(&zombie).set_active_hand(Hand::Right, ItemStack::new(1, &Item::BREAD), 32);
        living(&zombie)
            .item_in_use
            .lock()
            .unwrap()
            .is_some()
            .then(|| {
                living(&zombie)
                    .item_use_time
                    .load(std::sync::atomic::Ordering::Relaxed)
            })
    };

    assert_eq!(
        chain(
            "LivingEntityUseItemEventStart",
            ["30", "20", "10"],
            true,
            || eat(1532.5)
        ),
        Some(10)
    );
    next_run();
    assert_eq!(
        wasm_cancels("LivingEntityUseItemEventStart", || eat(1548.5)),
        None
    );
    next_run();
    assert_eq!(
        native_cancels("LivingEntityUseItemEventStart", || eat(1564.5)),
        None
    );
}

/// The table row `Player::release_using_item`: `LivingEntityUseItemEventStop`. A cancel shoots
/// nothing, so the arrows stay.
#[test]
fn living_entity_use_item_event_stop_of_release_using_item() {
    let _serial = setup();
    let player = player_at("Archer", 1580.5);
    let shoot = || {
        let inventory = player.inventory();
        inventory.set_selected_slot(0);
        inventory.set_stack(0, ItemStack::new(1, &Item::BOW));
        inventory.set_stack(1, ItemStack::new(4, &Item::ARROW));
        player.living_entity.set_active_hand(
            Hand::Right,
            ItemStack::new(1, &Item::BOW),
            BowItem::USE_DURATION - 20,
        );
        player.release_using_item();
        player.inventory().get_stack(1).item_count
    };

    assert_eq!(cancel_chain("LivingEntityUseItemEventStop", shoot), 3);
    next_run();
    assert_eq!(wasm_cancels("LivingEntityUseItemEventStop", shoot), 4);
    next_run();
    assert_eq!(native_cancels("LivingEntityUseItemEventStop", shoot), 4);
}

/// The table row `Player::release_using_item`: the release of a bow fires `ArrowLooseEvent`
/// after `LivingEntityUseItemEventStop`. Each handler sees the charge of the handler before it,
/// and a cancel shoots nothing.
#[test]
fn arrow_loose_event_of_release_using_item() {
    let _serial = setup();
    let player = player_at("LooseArcher", 1600.5);
    let shoot = || {
        let inventory = player.inventory();
        inventory.set_selected_slot(0);
        inventory.set_stack(0, ItemStack::new(1, &Item::BOW));
        inventory.set_stack(1, ItemStack::new(4, &Item::ARROW));
        player.living_entity.set_active_hand(
            Hand::Right,
            ItemStack::new(1, &Item::BOW),
            BowItem::USE_DURATION - 20,
        );
        player.release_using_item();
        player.inventory().get_stack(1).item_count
    };

    assert_eq!(chain("ArrowLooseEvent", ["5", "10", "15"], true, shoot), 3);
    next_run();
    assert_eq!(wasm_cancels("ArrowLooseEvent", shoot), 4);
    next_run();
    assert_eq!(native_cancels("ArrowLooseEvent", shoot), 4);
}

const fn speed() -> Effect {
    Effect {
        effect_type: &StatusEffect::SPEED,
        duration: 200,
        amplifier: 0,
        ambient: false,
        show_particles: true,
        show_icon: true,
        blend: false,
    }
}

/// The table row `LivingEntity::add_effect`: `MobEffectEventApplicable`. W2 leaves
/// `DoNotApply`, so the zombie gets no effect.
#[test]
fn mob_effect_event_applicable_of_add_effect() {
    let _serial = setup();
    let zombie = spawn(&EntityType::ZOMBIE, 1596.5);
    next_run();

    chain(
        "MobEffectEventApplicable",
        ["apply", "default", "do-not-apply"],
        false,
        || living(&zombie).add_effect(speed()),
    );
    assert!(!living(&zombie).has_effect(&StatusEffect::SPEED));
}

/// The table row `LivingEntity::add_effect`: `EntityPotionEffectEvent` (`NeoForge`
/// `MobEffectEvent.Added`). The fire site reads only the cancel flag; the chain changes
/// `amplifier` to show the order.
#[test]
fn entity_potion_effect_event_of_add_effect() {
    let _serial = setup();
    let affect = |x: f64| {
        let zombie = spawn(&EntityType::ZOMBIE, x);
        living(&zombie).add_effect(speed());
        living(&zombie).has_effect(&StatusEffect::SPEED)
    };

    assert!(chain(
        "EntityPotionEffectEvent",
        ["1", "2", "3"],
        true,
        || affect(1612.5)
    ));
    next_run();
    assert!(!wasm_cancels("EntityPotionEffectEvent", || affect(1628.5)));
    next_run();
    assert!(!native_cancels("EntityPotionEffectEvent", || affect(
        1644.5
    )));
}

/// The scenario "A v0.2 world call from a Wasm plugin": `dispatch-guest` calls the v0.2
/// `world.spawn-entity`, and `dispatch-peer` cancels the `EntitySpawnEvent`, so no entity spawns.
#[test]
fn a_v0_2_world_call_from_a_wasm_plugin() {
    let _serial = setup();
    let world = support::world();
    let spawn_pig = || -> i32 { ipc(GUEST, "spawn 1660.5 120 0.5").parse().unwrap() };

    let id = spawn_pig();
    assert!(
        world.get_entity_by_id(id).is_some(),
        "the world call spawns"
    );
    next_run();
    act("P1", "EntitySpawnEvent", "cancel=true");
    let id = spawn_pig();
    assert!(world.get_entity_by_id(id).is_none(), "no entity spawns");
    assert_eq!(
        guest_log(PEER, "EntitySpawnEvent"),
        ["W1 - false", "W2 - true"]
    );
    assert_eq!(
        seen("EntitySpawnEvent"),
        fire("- false", "- false", "- true", "- true")
    );
}

/// `set-equipment` only writes the slot and returns. The equipment diff of the next living tick
/// reads the attribute modifiers of the new stack, and the `ItemAttributeModifierEvent` that it
/// fires reaches the handlers of the plugin that made the call.
#[test]
fn a_set_equipment_call_reaches_the_handlers_of_the_calling_plugin_at_the_next_tick() {
    let _serial = setup();
    let world = support::world();

    let id: i32 = ipc(GUEST, "equip 1700.5 120 0.5").parse().unwrap();

    let entity = world.get_entity_by_id(id).unwrap();
    assert!(
        guest_log(GUEST, "ItemAttributeModifierEvent").is_empty(),
        "the call fired the event itself"
    );
    entity
        .get_living_entity()
        .unwrap()
        .tick(entity.as_ref(), support::server());
    assert!(
        !guest_log(GUEST, "ItemAttributeModifierEvent").is_empty(),
        "the handler of the calling plugin ran"
    );
}

/// A Wasm handler of `GetEnchantmentLevelEvent` that damages an item (a host call that reads the
/// enchantment levels) does not fire the event again: the host work of the handler reads the item
/// stacks with the event off, as the handler runs on another thread than the fire. Before, the read
/// fired the handler again, down to the depth limit of the chain.
#[test]
fn a_wasm_handler_that_damages_an_item_does_not_fire_itself_again() {
    let _serial = setup();
    act("W1", "GetEnchantmentLevelEvent", "damage=true");
    let stack = ItemStack::new(1, &Item::DIAMOND_HOE);

    let level = stack.get_enchantment_level(&Enchantment::FORTUNE);

    assert_eq!(level, 0);
    assert_eq!(
        guest_log(GUEST, "GetEnchantmentLevelEvent"),
        ["W1 - -", "W2 - -"]
    );
}

/// A Wasm handler of an item hook event that plays two sounds through the synchronous world import
/// keeps the call order: the deferred queue of the store runs the two sounds in order, also while
/// the item hook counter is set.
#[test]
fn deferred_sounds_of_an_item_hook_handler_keep_their_order() {
    let _serial = setup();
    act("W1", "GetEnchantmentLevelEvent", "sounds=true");

    let level = ItemStack::new(1, &Item::DIAMOND_HOE).get_enchantment_level(&Enchantment::FORTUNE);

    assert_eq!(level, 0);
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let mut seen = Vec::new();
    while seen.len() < 2 {
        assert!(
            std::time::Instant::now() < deadline,
            "the sound events did not arrive: {seen:?}"
        );
        seen.extend(
            guest_log(GUEST, "PlayLevelSoundEventAtPosition")
                .into_iter()
                .filter(|entry| entry.starts_with("W1 ")),
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    assert_eq!(
        seen,
        [
            "W1 minecraft:block.stone.break false",
            "W1 minecraft:block.anvil.land false"
        ]
    );
}

/// The scenario "Internal machine state", and the table rows without an event:
/// `World::set_block_state`, `LivingEntity::set_health` and the block entity mutators reach no
/// handler.
#[test]
fn mutators_without_an_event_reach_no_handler() {
    let _serial = setup();
    let pos = spot(11);
    load(pos);
    let zombie = spawn(&EntityType::ZOMBIE, 1676.5);
    let world = support::world();
    next_run();

    set(pos, &Block::BARREL);
    let barrel: Arc<dyn BlockEntity> = Arc::new(BarrelBlockEntity::new(pos));
    world.add_block_entity(barrel.clone());
    world.update_block_entity(&barrel);
    world.remove_block_entity(&pos);
    set(pos, &Block::AIR);
    living(&zombie).set_health(5.0);

    assert_eq!(state_at(pos), Block::AIR.default_state.id);
    assert_eq!(health(&zombie), 5.0);
    assert_eq!(native().log, Vec::<String>::new());
    assert_eq!(ipc(GUEST, "log"), "");
    assert_eq!(ipc(PEER, "log"), "");
}

/// A plugin that performs a command while a Wasm handler listens to `CommandEvent` does not
/// deadlock: the dispatch runs outside the store of the caller, so the event reaches the handlers
/// of both plugins and the call returns.
#[test]
fn a_plugin_performs_a_command_while_wasm_handlers_listen_to_the_command_event() {
    let _serial = setup();
    let _player = support::player("PerformPlayer");

    let reply = ipc(GUEST, "perform PerformPlayer seed");

    assert_eq!(reply, "true");
    assert_eq!(
        guest_log(GUEST, "CommandEvent"),
        ["W1 - false", "W2 - false"]
    );
    assert_eq!(
        guest_log(PEER, "CommandEvent"),
        ["W1 - false", "W2 - false"]
    );
}

/// A plugin that plays a sound while a Wasm handler listens to `PlayLevelSoundEvent.AtPosition`
/// does not deadlock. The import is synchronous, so the guest call holds the root permit: the host
/// plays the sound on a blocking task, the call returns, and then the event reaches the handlers
/// of both plugins.
#[test]
fn a_plugin_plays_a_sound_while_wasm_handlers_listen_to_the_sound_event() {
    let _serial = setup();
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let reply = ipc(GUEST, "sound 5000 100 5000");
        tx.send(reply).unwrap();
    });

    let reply = rx.recv_timeout(std::time::Duration::from_secs(60));
    assert!(reply.is_ok(), "the sound call hangs");
    assert_eq!(reply.unwrap(), "");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let mut seen = [Vec::new(), Vec::new()];
    while seen.iter().any(|log| log.len() < 2) {
        assert!(
            std::time::Instant::now() < deadline,
            "the handlers did not get the sound event: {seen:?}"
        );
        for (log, plugin) in seen.iter_mut().zip([GUEST, PEER]) {
            log.extend(guest_log(plugin, "PlayLevelSoundEventAtPosition"));
        }
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    for log in &seen {
        assert_eq!(
            *log,
            [
                "W1 minecraft:block.stone.break false",
                "W2 minecraft:block.stone.break false"
            ]
        );
    }
}

/// The sound calls of one guest call reach the client in call order, also across the world and the
/// player: the two world sounds, the stop of the first one, and the sound for the player.
#[test]
fn the_sound_calls_of_one_guest_call_keep_their_order() {
    use pumpkin_protocol::{
        java::{
            client::play::{CSoundEffect, CStopSound},
            packet_decoder::TCPNetworkDecoder,
        },
        packet::MultiVersionJavaPacket,
        ser::NetworkReadExt,
    };

    let _serial = setup();
    let (player, peer) = support::player_with_peer(
        "OrderPlayer",
        pumpkin_core::net::java::neoforge::NegotiatedState::default(),
    );
    let position = player.position();
    let mut peer = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));

    ipc(
        GUEST,
        &format!(
            "order OrderPlayer {} {} {}",
            position.x, position.y, position.z
        ),
    );

    let seen = support::RUNTIME.block_on(async {
        let mut seen = Vec::new();
        while seen.len() < 4 {
            let packet =
                tokio::time::timeout(std::time::Duration::from_secs(60), peer.get_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            let mut body = &packet.payload[..];
            if packet.id == CSoundEffect::to_id(pumpkin_data::packet::CURRENT_MC_VERSION) {
                let id = body.get_var_int().unwrap().0;
                seen.push(
                    pumpkin_data::sound::Sound::NAMES[usize::try_from(id - 1).unwrap()].to_owned(),
                );
            } else if packet.id == CStopSound::to_id(pumpkin_data::packet::CURRENT_MC_VERSION) {
                seen.push("stop".to_owned());
            }
        }
        seen
    });
    assert_eq!(
        seen,
        [
            "block.stone.break",
            "block.anvil.land",
            "stop",
            "entity.pig.ambient"
        ]
    );
}

/// A handler of `PlayLevelSoundEvent.AtPosition` that plays one more sound each time does not loop
/// forever: the queue drops the work at the depth of 64.
#[test]
fn a_wasm_handler_that_plays_a_sound_for_each_sound_stops_at_the_depth_limit() {
    let _serial = setup();
    ipc(GUEST, "replay on");

    ipc(GUEST, "sound 7000 100 7000");

    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(120);
    let mut fires = 0;
    while fires < 64 {
        assert!(
            std::time::Instant::now() < deadline,
            "only {fires} fires of the sound event"
        );
        fires += guest_log(GUEST, "PlayLevelSoundEventAtPosition")
            .iter()
            .filter(|entry| entry.starts_with("W1 "))
            .count();
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    // The chain is over: no further fire arrives.
    std::thread::sleep(std::time::Duration::from_millis(500));
    let extra = guest_log(GUEST, "PlayLevelSoundEventAtPosition")
        .iter()
        .filter(|entry| entry.starts_with("W1 "))
        .count();
    ipc(GUEST, "replay off");
    assert_eq!((fires, extra), (64, 0));
}

/// Runs the IPC message `message` of `dispatch-guest` on a thread of its own, and fails when the
/// call does not return. A synchronous import that fires its event in the guest call hangs: the
/// guest call holds the root permit that the Wasm handler of the event needs.
fn ipc_returns(message: &str) -> String {
    let (tx, rx) = std::sync::mpsc::channel();
    let thread_message = message.to_owned();
    std::thread::spawn(move || {
        tx.send(ipc(GUEST, &thread_message)).unwrap();
    });
    let reply = rx.recv_timeout(std::time::Duration::from_secs(60));
    assert!(reply.is_ok(), "the guest call `{message}` hangs");
    reply.unwrap()
}

/// Arms the handler of the events of the synchronous imports, then calls the import group
/// `import` of `dispatch-guest`, and waits until W1 got at least `count` fires of `event`. The
/// host runs the work of the imports after the guest call, so the fires arrive after the reply.
fn import_fires(import: &str, event: &str, count: usize) -> Vec<String> {
    ipc(GUEST, "arm");
    assert_eq!(ipc_returns(&format!("import {import}")), "");
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    let mut seen = Vec::new();
    while seen.len() < count {
        assert!(
            std::time::Instant::now() < deadline,
            "W1 did not get {count} fires of {event}: {seen:?}"
        );
        seen.extend(guest_log(GUEST, event));
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
    seen
}

/// `player.open-sign-editor` fires `PlayerOpenSignEvent` after the guest call.
#[test]
fn a_plugin_opens_a_sign_editor_while_a_wasm_handler_listens_to_the_sign_event() {
    let _serial = setup();
    let _player = support::player("SignImportPlayer");

    let seen = import_fires("sign SignImportPlayer 8008 120 8", "PlayerOpenSignEvent", 1);

    assert_eq!(seen, ["W1 - false"]);
}

/// `player.set-velocity` fires `PlayerVelocityEvent`, and `player.apply-knockback` fires
/// `EntityKnockbackEvent`, after the guest call.
#[test]
fn a_plugin_pushes_a_player_while_wasm_handlers_listen_to_the_velocity_and_knockback_events() {
    let _serial = setup();
    let player = support::player("PushImportPlayer");

    let seen = import_fires("velocity PushImportPlayer", "PlayerVelocityEvent", 1);
    assert_eq!(seen, ["W1 0.5 false"]);
    assert_eq!(
        player.get_entity().velocity.load(),
        Vector3::new(0.0, 0.5, 0.0)
    );

    let seen = import_fires("knockback PushImportPlayer", "EntityKnockbackEvent", 1);
    assert_eq!(seen.len(), 1, "{seen:?}");
}

/// `player.set-server-links` fires `PlayerLinksSendEvent` after the guest call.
#[test]
fn a_plugin_sends_server_links_while_a_wasm_handler_listens_to_the_links_event() {
    let _serial = setup();
    let _player = support::player("LinksImportPlayer");

    let seen = import_fires("links LinksImportPlayer", "PlayerLinksSendEvent", 1);

    assert_eq!(seen, ["W1 - false"]);
}

/// The four statistic imports fire `StatAwardEvent` after the guest call, in call order: the set
/// to 5 fires an award of 5, the increment by 2 an award of 2. The other order would fire 2, then
/// 3.
#[test]
fn the_statistic_calls_of_one_guest_call_keep_their_order() {
    let _serial = setup();
    let player = support::player("StatisticImportPlayer");

    let seen = import_fires(
        "statistics StatisticImportPlayer",
        "PlayerStatisticIncrementEvent",
        4,
    );

    assert_eq!(
        seen,
        ["W1 5 false", "W1 2 false", "W1 5 false", "W1 2 false"]
    );
    assert_eq!(
        player.get_stat(pumpkin_data::statistic::StatisticCategory::Mined, 1),
        7
    );
}

/// `player.sleep` sets the `TimeSinceRest` statistic and fires `StatAwardEvent` after the guest
/// call.
#[test]
fn a_plugin_puts_a_player_to_sleep_while_a_wasm_handler_listens_to_the_statistic_event() {
    let _serial = setup();
    let player = support::player("SleepImportPlayer");

    let seen = import_fires(
        "sleep SleepImportPlayer 8016 120 8",
        "PlayerStatisticIncrementEvent",
        1,
    );

    assert_eq!(seen, ["W1 0 false"]);
    assert_eq!(
        player.sleeping_bed_pos.load(),
        Some(BlockPos::new(8016, 120, 8))
    );
}

/// `world.set-game-rule` fires `GameRuleChangedEvent` after the guest call. The guest reads the
/// new value in the same call, as a plugin of release v0.2 does.
#[test]
fn a_plugin_sets_a_game_rule_while_a_wasm_handler_listens_to_the_game_rule_event() {
    let _serial = setup();
    let world = support::world();
    let before = world.get_game_rule(&GameRule::SpawnPhantoms);
    let value = !matches!(before, GameRuleValue::Bool(true));

    let seen = import_fires(&format!("game-rule {value}"), "GameRuleChangedEvent", 1);

    assert_eq!(seen, ["W1 - -"]);
    assert!(matches!(
        world.get_game_rule(&GameRule::SpawnPhantoms),
        GameRuleValue::Bool(set) if set == value
    ));
}

/// `jukebox-block-entity.stop-playing` fires the `VanillaGameEvent` of the stop after the guest
/// call.
#[test]
fn a_plugin_stops_a_jukebox_while_a_wasm_handler_listens_to_the_game_event() {
    let _serial = setup();
    let pos = spot(501);
    load(pos);
    set(pos, &Block::JUKEBOX);
    let jukebox = Arc::new(pumpkin_core::block::entities::jukebox::JukeboxBlockEntity::new(pos));
    support::world().add_block_entity(jukebox.clone());
    jukebox.start_playing(1000);

    let seen = import_fires(
        &format!("jukebox {} {} {}", pos.0.x, pos.0.y, pos.0.z),
        "GenericGameEvent",
        1,
    );

    assert!(seen.iter().all(|entry| entry == "W1 - false"), "{seen:?}");
    assert!(!jukebox.is_playing());
}

/// `world.set-chunk-force-loaded` updates the active chunks after the guest call, and the update
/// fires `ChunkEvent.Load` for the chunks that loaded since the last update.
#[test]
fn a_plugin_forces_a_chunk_while_a_wasm_handler_listens_to_the_chunk_load_event() {
    let _serial = setup();
    load(spot(502));

    let seen = import_fires("force 600 600", "ChunkLoadEvent", 1);

    assert!(seen.iter().all(|entry| entry == "W1 - false"), "{seen:?}");
}

/// `player.remove-effect` and `player.clear-effects` fire `EffectParticleModificationEvent` for the
/// effects that stay, after the guest call.
#[test]
fn a_plugin_removes_effects_while_a_wasm_handler_listens_to_the_effect_particle_event() {
    let _serial = setup();
    let player = support::player("EffectImportPlayer");
    let living = &player.living_entity;
    living.add_effect(speed());
    living.add_effect(Effect {
        effect_type: &StatusEffect::SLOWNESS,
        ..speed()
    });

    let seen = import_fires(
        "effects EffectImportPlayer",
        "EffectParticleModificationEvent",
        1,
    );

    assert!(seen.iter().all(|entry| entry == "W1 - -"), "{seen:?}");
    assert!(!living.has_effect(&StatusEffect::SPEED));
    assert!(!living.has_effect(&StatusEffect::SLOWNESS));
}

/// `living-entity.reset-all-attributes` leaves the effects.
#[test]
fn a_plugin_resets_the_attributes_and_the_effects_stay() {
    use pumpkin_data::attributes::Attributes;

    let _serial = setup();
    let player = support::player("AttributeImportPlayer");
    let living = &player.living_entity;
    let health = living.get_attribute_base(&Attributes::MAX_HEALTH);
    living.set_attribute_base(&Attributes::MAX_HEALTH, 34.0);
    living.add_effect(speed());

    assert_eq!(
        ipc_returns("import reset-attributes AttributeImportPlayer"),
        ""
    );

    assert!(living.has_effect(&StatusEffect::SPEED));
    assert_eq!(living.get_attribute_base(&Attributes::MAX_HEALTH), health);
}

/// A native blocking handler of `E` that the test registers on the server.
struct OnNative<E, F>(F, std::marker::PhantomData<fn() -> E>);

impl<E, F> EventHandler<E> for OnNative<E, F>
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

fn on_native<E, F>(handler: F)
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync + 'static,
{
    support::server().plugin_manager.register::<E, _>(
        Arc::new(OnNative(handler, std::marker::PhantomData)),
        EventPriority::Normal,
        true,
    );
}

/// Links the Java connection of `player` to the player and puts it in the play state, as a join
/// does. `PacketSentEvent` fires there for a client on the current version.
fn play(player: &Arc<Player>) {
    player.client.set_player(player.clone());
    if let pumpkin_core::net::ClientPlatform::Java(java) = player.client.as_ref() {
        java.connection_state
            .store(pumpkin_protocol::ConnectionState::Play);
    }
}

/// The ids of the packets that arrive at `peer` and that `keep` keeps, until `count` arrived.
fn arrived(
    peer: tokio::net::TcpStream,
    count: usize,
    keep: impl Fn(i32, &[u8]) -> bool,
) -> Vec<i32> {
    let mut peer = pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder::new(
        tokio::io::BufReader::new(peer),
    );
    support::RUNTIME.block_on(async {
        let mut seen = Vec::new();
        while seen.len() < count {
            let packet =
                tokio::time::timeout(std::time::Duration::from_secs(60), peer.get_raw_packet())
                    .await
                    .unwrap()
                    .unwrap();
            if keep(packet.id, &packet.payload) {
                seen.push(packet.id);
            }
        }
        seen
    })
}

fn message_ids() -> (i32, i32) {
    use pumpkin_protocol::{
        java::client::play::{CSystemChatMessage, CTitleText},
        packet::MultiVersionJavaPacket,
    };
    let version = pumpkin_data::packet::CURRENT_MC_VERSION;
    (
        CSystemChatMessage::to_id(version),
        CTitleText::to_id(version),
    )
}

/// `player.send-system-message` and `player.show-title` return while a Wasm handler listens to
/// `PacketSentEvent`: the host fires the event and sends the packets after the guest call, in
/// call order.
#[test]
fn a_plugin_sends_packets_while_a_wasm_handler_listens_to_the_packet_sent_event() {
    let _serial = setup();
    let (player, peer) = support::player_with_peer(
        "PacketImportPlayer",
        pumpkin_core::net::java::neoforge::NegotiatedState::default(),
    );
    play(&player);
    let (chat, title) = message_ids();

    ipc(GUEST, "arm");
    assert_eq!(ipc_returns("import messages PacketImportPlayer"), "");

    let seen = arrived(peer, 3, |id, _| id == chat || id == title);
    assert_eq!(seen, [chat, title, chat]);
    let fired: Vec<String> = guest_log(GUEST, "PacketSentEvent")
        .into_iter()
        .filter(|entry| {
            entry == &format!("W1 {chat} false") || entry == &format!("W1 {title} false")
        })
        .collect();
    assert_eq!(
        fired,
        [
            format!("W1 {chat} false"),
            format!("W1 {title} false"),
            format!("W1 {chat} false")
        ]
    );
}

/// The Wasm handler of `PacketSentEvent` still cancels a deferred packet, and the packet that it
/// adds still goes out in the place of the packet.
#[test]
fn a_wasm_handler_cancels_a_deferred_packet_and_adds_an_extra_packet() {
    let _serial = setup();
    let (player, peer) = support::player_with_peer(
        "PacketRulePlayer",
        pumpkin_core::net::java::neoforge::NegotiatedState::default(),
    );
    play(&player);
    let (chat, title) = message_ids();
    let extra = 0x7f;

    ipc(GUEST, "arm");
    ipc(GUEST, &format!("packet-rule {title} {extra}"));
    assert_eq!(ipc_returns("import messages PacketRulePlayer"), "");

    let seen = arrived(peer, 3, |id, payload| {
        id == chat || id == title || (id == extra && payload == [7])
    });
    assert_eq!(seen, [chat, extra, chat]);
}

/// `player.can-harvest-block` returns inside a guest call while a Wasm handler listens to
/// `PlayerEvent.HarvestCheck`: the Wasm handler does not get the event, and a native handler
/// still changes the result. Outside a guest call the Wasm handler gets the event.
#[test]
fn a_plugin_checks_a_harvest_while_a_wasm_handler_listens_to_the_harvest_check() {
    let _serial = setup();
    let player = support::player("HarvestImportPlayer");
    let pos = spot(503);
    load(pos);
    set(pos, &Block::OBSIDIAN);
    on_native::<pumpkin_core::plugin::player::PlayerEventHarvestCheck, _>(|event| {
        if event.player.gameprofile.name == "HarvestImportPlayer" {
            event.can_harvest = true;
        }
    });

    ipc(GUEST, "arm");
    let reply = ipc_returns(&format!(
        "import harvest HarvestImportPlayer {} {} {}",
        pos.0.x, pos.0.y, pos.0.z
    ));

    assert_eq!(reply, "true");
    assert!(guest_log(GUEST, "PlayerEventHarvestCheck").is_empty());
    let (block, state) = support::world().get_block_and_state(&pos);
    assert!(player.can_harvest(state, block, &pos));
    // W1 has a higher priority than the native handler, so it sees the vanilla value.
    assert_eq!(guest_log(GUEST, "PlayerEventHarvestCheck"), ["W1 false -"]);
}

/// `player.get-tab-list-name` returns inside a guest call while a Wasm handler listens to
/// `PlayerEvent.TabListNameFormat`, and a native handler still sets the name.
#[test]
fn a_plugin_reads_a_tab_list_name_while_a_wasm_handler_listens_to_the_name_event() {
    let _serial = setup();
    let _player = support::player("TabImportPlayer");
    on_native::<pumpkin_core::plugin::player::PlayerEventTabListNameFormat, _>(|event| {
        if event.player.gameprofile.name == "TabImportPlayer" {
            event.display_name = Some(pumpkin_util::text::TextComponent::text("Native tab"));
        }
    });

    ipc(GUEST, "arm");
    let reply = ipc_returns("import tab-name TabImportPlayer");

    assert_eq!(reply, "Native tab");
    assert!(guest_log(GUEST, "PlayerEventTabListNameFormat").is_empty());
}

/// A Wasm handler of `PlayerEvent.Clone` reads the experience and the inventory that the respawn
/// reset took, through `player-event-clone-original-state`.
#[test]
fn a_wasm_handler_reads_the_old_state_of_a_player_that_respawns_after_a_death() {
    let _serial = setup();
    let player = support::player_with_writer("CloneStatePlayer");
    player.set_experience(7, 0.5, 3);
    let mut stack = ItemStack::new(1, &Item::DIAMOND);
    player.inventory.insert_stack_anywhere(&mut stack);
    let slot = (0..36)
        .find(|slot| player.inventory.get_slot(*slot).item.id == Item::DIAMOND.id)
        .unwrap();
    ipc(GUEST, "arm");

    let world = support::world();
    support::RUNTIME.block_on(world.respawn_player(&player, false));

    assert_eq!(
        guest_log(GUEST, "PlayerEventClone"),
        [format!("W1 level=7 progress=0.5 points=3 slots={slot} -")]
    );
}

/// `living-entity.remove-effect` returns inside a guest call while a Wasm handler listens to
/// `EffectParticleModificationEvent`, and a native handler still gets the event of the effect
/// that stays.
#[test]
fn a_plugin_removes_an_effect_while_a_wasm_handler_listens_to_the_particle_event() {
    let _serial = setup();
    let player = support::player("RemoveEffectPlayer");
    let living = &player.living_entity;
    living.add_effect(speed());
    living.add_effect(Effect {
        effect_type: &StatusEffect::SLOWNESS,
        ..speed()
    });
    let native_fires = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fires = Arc::clone(&native_fires);
    let id = player.get_entity().entity_id;
    on_native::<pumpkin_core::plugin::living::EffectParticleModificationEvent, _>(move |event| {
        if event.entity.get_entity().entity_id == id {
            fires.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });

    ipc(GUEST, "arm");
    let reply = ipc_returns("import remove-effect RemoveEffectPlayer");

    assert_eq!(reply, "true");
    assert!(!living.has_effect(&StatusEffect::SPEED));
    assert!(native_fires.load(std::sync::atomic::Ordering::SeqCst) > 0);
    assert!(guest_log(GUEST, "EffectParticleModificationEvent").is_empty());
}

/// `container-block-entity.remove-stack` of a jukebox returns the record inside a guest call while
/// a Wasm handler listens to the game event of the stop, and a native handler still gets it.
#[test]
fn a_plugin_takes_a_record_while_a_wasm_handler_listens_to_the_game_event() {
    let _serial = setup();
    let pos = spot(504);
    load(pos);
    set(pos, &Block::JUKEBOX);
    let jukebox = Arc::new(pumpkin_core::block::entities::jukebox::JukeboxBlockEntity::new(pos));
    support::world().add_block_entity(jukebox.clone());
    jukebox.set_the_item(&support::world(), ItemStack::new(1, &Item::MUSIC_DISC_CAT));
    jukebox.start_playing(1000);
    let native_fires = Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let fires = Arc::clone(&native_fires);
    on_native::<pumpkin_core::plugin::world::GenericGameEvent, _>(move |event| {
        if event.event_key().contains("jukebox_stop_play") {
            fires.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        }
    });

    ipc(GUEST, "arm");
    let reply = ipc_returns(&format!(
        "import remove-stack {} {} {}",
        pos.0.x, pos.0.y, pos.0.z
    ));

    assert_eq!(reply, "some");
    assert!(!jukebox.is_playing());
    assert!(native_fires.load(std::sync::atomic::Ordering::SeqCst) > 0);
    assert!(guest_log(GUEST, "GenericGameEvent").is_empty());
}

/// `living-entity.clear-equipment` returns while a Wasm handler listens to
/// `ItemAttributeModifierEvent`: it clears the equipment at once, and the equipment diff of the
/// next living tick reads the attribute modifiers of the empty main hand and fires the event.
#[test]
fn a_plugin_clears_equipment_while_a_wasm_handler_listens_to_the_attribute_modifier_event() {
    let _serial = setup();
    let id: i32 = ipc(GUEST, "equip 1702.5 120 0.5").parse().unwrap();
    let entity = support::world().get_entity_by_id(id).unwrap();
    let living = entity.get_living_entity().unwrap();
    let main_hand_empty = || {
        living
            .entity_equipment
            .lock()
            .unwrap()
            .get(&pumpkin_data::data_component_impl::EquipmentSlot::MAIN_HAND)
            .is_empty()
    };
    assert!(!main_hand_empty());
    // The diff of the first tick takes the stack that `equip` wrote into the stored stacks.
    living.tick(entity.as_ref(), support::server());
    guest_log(GUEST, "ItemAttributeModifierEvent");

    ipc(GUEST, "arm");
    assert_eq!(ipc_returns(&format!("import clear-equipment {id}")), "");
    assert!(main_hand_empty());
    assert!(
        guest_log(GUEST, "ItemAttributeModifierEvent").is_empty(),
        "the import fired the event itself"
    );
    living.tick(entity.as_ref(), support::server());

    let seen = guest_log(GUEST, "ItemAttributeModifierEvent");
    assert!(!seen.is_empty());
    assert!(seen.iter().all(|entry| entry.ends_with("- -")), "{seen:?}");
}

/// `java-player.send-raw-packet` fires no `PacketSentEvent`, but between two deferred sends of one
/// guest call it goes to the same queue: the client gets the three packets in call order.
#[test]
fn a_raw_packet_between_two_deferred_sends_keeps_its_place() {
    let _serial = setup();
    let (player, peer) = support::player_with_peer(
        "RawOrderPlayer",
        pumpkin_core::net::java::neoforge::NegotiatedState::default(),
    );
    play(&player);
    let (chat, _) = message_ids();
    let raw = 0x7e;

    ipc(GUEST, "arm");
    assert_eq!(
        ipc_returns(&format!("import raw-between RawOrderPlayer {raw}")),
        ""
    );

    let seen = arrived(peer, 3, |id, payload| {
        id == chat || (id == raw && payload == [9])
    });
    assert_eq!(seen, [chat, raw, chat]);
}

/// The marker `words` in the packets that arrive at `peer`, in arrival order, until `count`
/// arrived or the connection closes.
fn marks(peer: tokio::net::TcpStream, words: &[&str], count: usize) -> Vec<String> {
    let mut peer = pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder::new(
        tokio::io::BufReader::new(peer),
    );
    support::RUNTIME.block_on(async {
        let mut seen = Vec::new();
        while seen.len() < count {
            let packet =
                tokio::time::timeout(std::time::Duration::from_secs(60), peer.get_raw_packet())
                    .await
                    .unwrap();
            let Ok(packet) = packet else {
                break;
            };
            for word in words {
                if packet
                    .payload
                    .windows(word.len())
                    .any(|window| window == word.as_bytes())
                {
                    seen.push((*word).to_owned());
                }
            }
        }
        seen
    })
}

/// Waits until W1 got a fire of `event`.
fn w1_fires(event: &str) -> Vec<String> {
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(60);
    loop {
        let seen: Vec<String> = guest_log(GUEST, event)
            .into_iter()
            .filter(|entry| entry.starts_with("W1"))
            .collect();
        if !seen.is_empty() {
            return seen;
        }
        assert!(
            std::time::Instant::now() < deadline,
            "W1 did not get {event}"
        );
        std::thread::sleep(std::time::Duration::from_millis(50));
    }
}

/// A message, then `player.ban`, in one guest call: the ban runs its kick through `run_blocking`,
/// and the client gets the message before the disconnect packet. A kick that does not wait for
/// the deferred message closes the connection first, and the message is lost.
#[test]
fn a_message_before_a_ban_reaches_the_client_before_the_kick() {
    let _serial = setup();
    let (player, peer) = support::player_with_peer(
        "BanOrderPlayer",
        pumpkin_core::net::java::neoforge::NegotiatedState::default(),
    );
    play(&player);

    ipc(GUEST, "arm");
    assert_eq!(ipc_returns("ordered ban BanOrderPlayer"), "");

    assert_eq!(
        marks(peer, &["ordered-banned", "ordered-ban-reason"], 2),
        ["ordered-banned", "ordered-ban-reason"]
    );
}

/// A synchronous message, an asynchronous broadcast (`run_blocking`) and a synchronous message
/// of one guest call reach the client in call order.
#[test]
fn sync_and_async_sends_of_one_guest_call_keep_their_order() {
    let _serial = setup();
    let (player, peer) = support::player_with_peer(
        "BroadcastOrderPlayer",
        pumpkin_core::net::java::neoforge::NegotiatedState::default(),
    );
    play(&player);

    ipc(GUEST, "arm");
    assert_eq!(ipc_returns("ordered broadcast BroadcastOrderPlayer"), "");

    assert_eq!(
        marks(peer, &["ordered-one", "ordered-two", "ordered-three"], 3),
        ["ordered-one", "ordered-two", "ordered-three"]
    );
}

/// A deferred kick of a peer that reads nothing does not hold the deferred queue: the event of
/// the game rule change after it fires at once. It does not wait for the flush timeout of the
/// disconnect packet.
#[test]
fn a_deferred_kick_of_a_stalled_peer_does_not_hold_the_deferred_queue() {
    let _serial = setup();
    let (player, peer) = support::player_with_peer(
        "StalledKickPlayer",
        pumpkin_core::net::java::neoforge::NegotiatedState::default(),
    );
    play(&player);
    // The peer reads nothing: these packets fill the socket, and the disconnect packet waits
    // behind them.
    let java = player.client.java().unwrap();
    let payload = vec![0; 1 << 20];
    for _ in 0..24 {
        assert!(java.try_enqueue_raw_packet_direct(0x7d, &payload));
    }
    let world = support::world();
    let value = !matches!(
        world.get_game_rule(&GameRule::SpawnPhantoms),
        GameRuleValue::Bool(true)
    );

    ipc(GUEST, "arm");
    assert_eq!(
        ipc_returns(&format!("ordered kick StalledKickPlayer {value}")),
        ""
    );

    let start = std::time::Instant::now();
    while guest_log(GUEST, "GameRuleChangedEvent").is_empty() {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(3),
            "the game rule event waited for the kick"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    drop(peer);
}

/// A Wasm handler of `PacketSentEvent` that sends a packet: its send defers in its own guest
/// call, and the client gets the message and then the title of the handler.
#[test]
fn a_wasm_handler_of_the_packet_sent_event_sends_a_packet() {
    let _serial = setup();
    let (player, peer) = support::player_with_peer(
        "PacketReplyPlayer",
        pumpkin_core::net::java::neoforge::NegotiatedState::default(),
    );
    play(&player);

    ipc(GUEST, "arm");
    ipc(GUEST, "packet-reply");
    assert_eq!(ipc_returns("ordered reply PacketReplyPlayer"), "");

    assert_eq!(
        marks(peer, &["reply-me", "replied"], 2),
        ["reply-me", "replied"]
    );
}

/// `mob.set-mob-data` of a shulker returns while a Wasm handler listens to the sound events:
/// the peek from 0 plays the open sound after the guest call.
#[test]
fn a_plugin_sets_the_peek_of_a_shulker_while_a_wasm_handler_listens_to_the_sound_event() {
    let _serial = setup();
    let shulker = spawn(&EntityType::SHULKER, 1706.5);
    guest_log(GUEST, "PlayLevelSoundEventAtPosition");

    let reply = ipc_returns(&format!(
        "import mob-data {}",
        shulker.get_entity().entity_id
    ));

    assert_eq!(reply, "true");
    assert!(!w1_fires("PlayLevelSoundEventAtPosition").is_empty());
}

/// `entity.remove` returns while a Wasm handler listens to `EntityLeaveLevelEvent`: the entity
/// leaves after the guest call.
#[test]
fn a_plugin_removes_an_entity_while_a_wasm_handler_listens_to_the_leave_event() {
    let _serial = setup();
    let pig = spawn(&EntityType::PIG, 1708.5);
    let id = pig.get_entity().entity_id;
    guest_log(GUEST, "EntityLeaveLevelEvent");

    assert_eq!(ipc_returns(&format!("import remove {id}")), "");

    assert!(!w1_fires("EntityLeaveLevelEvent").is_empty());
    let start = std::time::Instant::now();
    while support::world().get_entity_by_id(id).is_some() {
        assert!(start.elapsed() < std::time::Duration::from_secs(60));
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// `container-block-entity.clear` of a playing jukebox returns while a Wasm handler listens to
/// the game event of the stop.
#[test]
fn a_plugin_clears_a_playing_jukebox_while_a_wasm_handler_listens_to_the_game_event() {
    let _serial = setup();
    let pos = spot(505);
    load(pos);
    set(pos, &Block::JUKEBOX);
    let jukebox = Arc::new(pumpkin_core::block::entities::jukebox::JukeboxBlockEntity::new(pos));
    support::world().add_block_entity(jukebox.clone());
    jukebox.set_the_item(&support::world(), ItemStack::new(1, &Item::MUSIC_DISC_CAT));
    jukebox.start_playing(1000);

    let seen = import_fires(
        &format!("clear {} {} {}", pos.0.x, pos.0.y, pos.0.z),
        "GenericGameEvent",
        1,
    );

    assert!(seen.iter().all(|entry| entry == "W1 - false"), "{seen:?}");
    assert!(!jukebox.is_playing());
}

/// `player.get-mining-speed` returns inside a guest call while a Wasm handler listens to
/// `GetEnchantmentLevelEvent`, and a native handler still changes the result: Efficiency 5 on
/// the held pickaxe makes the player mine faster. As in vanilla, the attribute modifiers of the
/// enchantments apply when the equipment changes (`LivingEntity.collectEquipmentChanges`).
#[test]
fn a_plugin_reads_the_mining_speed_while_a_wasm_handler_listens_to_the_enchantment_level() {
    let _serial = setup();
    let player = support::player("MiningImportPlayer");
    player.inventory().set_stack_in_hand(
        pumpkin_util::Hand::Right,
        ItemStack::new(1, &Item::GOLDEN_PICKAXE),
    );
    let pos = spot(506);
    load(pos);
    set(pos, &Block::STONE);
    let command = format!(
        "import mining MiningImportPlayer {} {} {}",
        pos.0.x, pos.0.y, pos.0.z
    );
    let plain: f32 = ipc_returns(&command).parse().unwrap();
    on_native::<pumpkin_core::plugin::enchantment::GetEnchantmentLevelEvent, _>(|event| {
        if event.stack.item.registry_key == "golden_pickaxe" {
            event.set_level(&pumpkin_data::Enchantment::EFFICIENCY, 5);
        }
    });

    for stack in [
        ItemStack::EMPTY.clone(),
        ItemStack::new(1, &Item::GOLDEN_PICKAXE),
    ] {
        player
            .inventory()
            .set_stack_in_hand(pumpkin_util::Hand::Right, stack);
        player
            .living_entity
            .detect_equipment_updates(player.as_ref());
    }

    let enchanted: f32 = ipc_returns(&command).parse().unwrap();

    assert!(enchanted > plain, "{enchanted} <= {plain}");
}

/// 200 messages of one guest call all reach the client, in call order.
#[test]
fn two_hundred_sends_of_one_guest_call_all_reach_the_client() {
    let _serial = setup();
    let (player, peer) = support::player_with_peer(
        "BulkSendPlayer",
        pumpkin_core::net::java::neoforge::NegotiatedState::default(),
    );
    play(&player);
    let words: Vec<String> = (0..200).map(|index| format!("bulk-{index};")).collect();
    let words_ref: Vec<&str> = words.iter().map(String::as_str).collect();

    ipc(GUEST, "arm");
    assert_eq!(ipc_returns("ordered bulk BulkSendPlayer 200"), "");

    assert_eq!(marks(peer, &words_ref, 200), words);
}

/// A writer of the log lines of the process into a buffer.
struct Capture(Arc<std::sync::Mutex<Vec<u8>>>);

impl std::io::Write for Capture {
    fn write(&mut self, bytes: &[u8]) -> std::io::Result<usize> {
        self.0.lock().unwrap().extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> std::io::Result<()> {
        Ok(())
    }
}

/// Two plugins whose handlers of `PacketSentEvent` answer each other's messages: each answer has
/// the depth of the work that caused it plus one, so the chain stops at the depth limit of 64,
/// with the log line of the drop. The server still ticks after it.
#[test]
fn two_plugins_that_answer_each_other_stop_at_the_depth_limit() {
    let _serial = setup();
    let log = Arc::new(std::sync::Mutex::new(Vec::new()));
    let writer = Arc::clone(&log);
    tracing::subscriber::set_global_default(
        tracing_subscriber::fmt()
            .with_ansi(false)
            .with_writer(move || Capture(Arc::clone(&writer)))
            .finish(),
    )
    .unwrap();
    let (player, peer) = support::player_with_peer(
        "RelayPlayer",
        pumpkin_core::net::java::neoforge::NegotiatedState::default(),
    );
    play(&player);

    ipc(GUEST, "relay relay-ping relay-pong");
    ipc(PEER, "relay relay-pong relay-ping");
    assert_eq!(ipc_returns("ordered say RelayPlayer relay-ping"), "");

    // The chain is over when no message arrives for 5 s.
    let mut decoder = pumpkin_protocol::java::packet_decoder::TCPNetworkDecoder::new(
        tokio::io::BufReader::new(peer),
    );
    let count = support::RUNTIME.block_on(async {
        let mut count = 0;
        let mut last = std::time::Instant::now();
        while last.elapsed() < std::time::Duration::from_secs(5) {
            let Ok(packet) =
                tokio::time::timeout(std::time::Duration::from_secs(1), decoder.get_raw_packet())
                    .await
            else {
                continue;
            };
            let payload = packet.unwrap().payload;
            let has = |word: &[u8]| payload.windows(word.len()).any(|window| window == word);
            if has(b"relay-ping") || has(b"relay-pong") {
                count += 1;
                last = std::time::Instant::now();
            }
        }
        count
    });
    ipc(GUEST, "relay-off");
    ipc(PEER, "relay-off");

    assert_eq!(count, 64);
    let log = String::from_utf8(log.lock().unwrap().clone()).unwrap();
    assert!(
        log.contains("Dropped the deferred host work `packet send`: it exceeds the depth of 64"),
        "{log}"
    );
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        support::server().tick();
        tx.send(()).unwrap();
    });
    assert!(
        rx.recv_timeout(std::time::Duration::from_secs(60)).is_ok(),
        "the server tick hangs"
    );
}

/// A message, then a `java-player.kick` that drops the connection without a disconnect packet:
/// the close defers too, so the message reaches the client before the close.
#[test]
fn a_message_before_a_drop_connection_kick_reaches_the_client() {
    let _serial = setup();
    let (player, peer) = support::player_with_peer(
        "DropKickPlayer",
        pumpkin_core::net::java::neoforge::NegotiatedState::default(),
    );
    play(&player);

    ipc(GUEST, "arm");
    assert_eq!(ipc_returns("ordered drop-kick DropKickPlayer"), "");

    assert_eq!(
        marks(peer, &["drop-kick-message"], 1),
        ["drop-kick-message"]
    );
}

/// `context.register-command` returns while a player is online and a Wasm handler listens to
/// `PlayerPermissionCheckEvent`: the resend of the commands runs the permission check of the
/// command for the player after the guest call.
#[test]
fn a_plugin_registers_a_command_while_a_wasm_handler_listens_to_the_permission_check() {
    let _serial = setup();
    let _player = support::player("CommandImportPlayer");

    ipc(GUEST, "arm");
    assert_eq!(
        ipc_returns("import register-command wasm-order-command"),
        ""
    );

    assert!(!w1_fires("PlayerPermissionCheckEvent").is_empty());
}

/// A command block and a tick function run their commands on a thread of the simulation pool. Without
/// a runtime there the call of the guest panicked and stopped the server.
#[test]
fn a_wasm_command_runs_on_a_thread_of_the_tick() {
    let _serial = setup();
    assert_eq!(ipc_returns("import register-command wasm-tick-command"), "");
    let server = support::server();

    let result = server.simulation_pool.install(|| {
        let source = CommandSender::Console.into_source(server);
        let dispatcher = server.command_dispatcher.load();
        dispatcher.execute_input("wasm-tick-command", &source)
    });

    assert_eq!(result.unwrap(), 1);
}

/// `context.reload-commands-for-everyone` is an asynchronous import: the resend of the commands
/// runs the permission check of each command for the online player while the guest call waits for
/// the import, and the Wasm handler of `PlayerPermissionCheckEvent` still runs.
#[test]
fn a_plugin_reloads_the_commands_while_a_wasm_handler_listens_to_the_permission_check() {
    let _serial = setup();
    let _player = support::player("CommandReloadPlayer");

    ipc(GUEST, "arm");
    assert_eq!(ipc_returns("import reload-commands"), "");

    assert!(!w1_fires("PlayerPermissionCheckEvent").is_empty());
}

/// A clear, then a stack in slot 0, of a chest in one guest call: the chest keeps the stack.
#[test]
fn a_clear_then_a_set_stack_of_a_chest_keep_their_order() {
    let _serial = setup();
    let _player = support::player("ChestOrderPlayer");
    let pos = spot(507);
    load(pos);
    set(pos, &Block::CHEST);
    let chest = Arc::new(pumpkin_core::block::entities::chest::ChestBlockEntity::new(
        pos,
    ));
    support::world().add_block_entity(chest.clone());

    ipc(GUEST, "arm");
    assert_eq!(
        ipc_returns(&format!(
            "ordered container ChestOrderPlayer {} {} {}",
            pos.0.x, pos.0.y, pos.0.z
        )),
        ""
    );

    let stack = pumpkin_inventory::Inventory::get_stack(chest.as_ref(), 0);
    assert_eq!(stack.item.registry_key, "stone");
}

/// Calls the async import group `group` of `dispatch-guest`, and fails when the call does not
/// return. An async import that fires its event outside `run_blocking` hangs: wasmtime polls its
/// future outside the re-entry context of the guest call, so the Wasm handler of the event waits
/// for the root admission that the guest call holds.
fn async_import_returns(group: &str) {
    ipc(GUEST, "arm");
    assert_eq!(ipc_returns(&format!("async-import {group}")), "");
}

/// The player inventory imports fire the item hooks when they sync a slot to the client. A Wasm
/// handler of both item events listens, and the calls return.
#[test]
fn a_plugin_changes_a_player_inventory_while_wasm_handlers_listen_to_the_item_events() {
    let _serial = setup();
    let player = support::player("AsyncInventoryPlayer");

    async_import_returns("inventory AsyncInventoryPlayer");

    assert!(
        (0..36).all(|slot| player.inventory().get_stack(slot).is_empty()),
        "the last import cleared the inventory"
    );
}

/// `living-entity.add-effect` fires `EntityPotionEffectEvent`, and `clear-effects` fires the
/// particle event of the removed effect. The handlers of the calling plugin get both.
#[test]
fn a_plugin_adds_and_clears_effects_while_wasm_handlers_listen_to_the_effect_events() {
    let _serial = setup();

    async_import_returns("effects 1800.5 120 0.5");

    assert!(
        !guest_log(GUEST, "EntityPotionEffectEvent").is_empty(),
        "the handler of the calling plugin ran"
    );
}

/// `player.chat` broadcasts the message, which fires `ServerBroadcastEvent`.
#[test]
fn a_plugin_chats_as_a_player_while_a_wasm_handler_listens_to_the_broadcast_event() {
    let _serial = setup();
    let _player = support::player("AsyncChatPlayer");
    ipc(GUEST, "listen");

    async_import_returns("chat AsyncChatPlayer");

    assert_eq!(guest_log(GUEST, "ServerBroadcastEvent"), ["W1 - false"]);
}

/// The v0.2 imports that spawn an entity build it first. The constructor fires
/// `EntityEventEntityConstructing`: the six imports spawn six entities.
#[test]
fn a_plugin_spawns_entities_while_a_wasm_handler_listens_to_the_constructing_event() {
    let _serial = setup();
    ipc(GUEST, "listen");

    async_import_returns("spawn 1802.5 120 0.5");

    let constructed = guest_log(GUEST, "EntityEventEntityConstructing");
    assert!(
        constructed.len() >= 6,
        "each spawn import built an entity: {constructed:?}"
    );
}

/// Waits until `jukebox` holds a record, and checks that it still holds one a while later: a
/// deferred call that runs out of order would clear it.
fn assert_jukebox_keeps_its_record(
    jukebox: &pumpkin_core::block::entities::jukebox::JukeboxBlockEntity,
) {
    let start = std::time::Instant::now();
    while jukebox.get_the_item().is_empty() {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(60),
            "the jukebox holds no record"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
    std::thread::sleep(std::time::Duration::from_millis(500));
    assert_eq!(jukebox.get_the_item().item.registry_key, "music_disc_cat");
}

/// A `clear`, then a `set-stack`, of a jukebox in one guest call: the calls keep their order, so
/// the jukebox holds the record at the end. `set-stack` defers like `clear`, because a jukebox
/// fires the game event of the record.
#[test]
fn a_clear_then_a_set_stack_of_a_jukebox_keep_their_order() {
    let _serial = setup();
    let _player = support::player("JukeboxRecordPlayer");
    let pos = spot(509);
    load(pos);
    set(pos, &Block::JUKEBOX);
    let jukebox = Arc::new(pumpkin_core::block::entities::jukebox::JukeboxBlockEntity::new(pos));
    support::world().add_block_entity(jukebox.clone());

    ipc(GUEST, "arm");
    assert_eq!(
        ipc_returns(&format!(
            "ordered jukebox-record JukeboxRecordPlayer {} {} {}",
            pos.0.x, pos.0.y, pos.0.z
        )),
        ""
    );

    assert_jukebox_keeps_its_record(&jukebox);
}

/// The same order through the generic inventory of the jukebox: `inventory.clear`, then
/// `inventory.set-item`.
#[test]
fn a_clear_then_a_set_item_of_a_jukebox_inventory_keep_their_order() {
    let _serial = setup();
    let _player = support::player("JukeboxInventoryPlayer");
    let pos = spot(510);
    load(pos);
    set(pos, &Block::JUKEBOX);
    let jukebox = Arc::new(pumpkin_core::block::entities::jukebox::JukeboxBlockEntity::new(pos));
    support::world().add_block_entity(jukebox.clone());

    ipc(GUEST, "arm");
    assert_eq!(
        ipc_returns(&format!(
            "ordered jukebox-record-inventory JukeboxInventoryPlayer {} {} {}",
            pos.0.x, pos.0.y, pos.0.z
        )),
        ""
    );

    assert_jukebox_keeps_its_record(&jukebox);
}

/// A stop, then a start, of a jukebox in one guest call: the deferred calls keep their order, so
/// the jukebox plays at the end.
#[test]
fn a_stop_then_a_start_of_a_jukebox_keep_their_order() {
    let _serial = setup();
    let _player = support::player("JukeboxOrderPlayer");
    let pos = spot(508);
    load(pos);
    set(pos, &Block::JUKEBOX);
    let jukebox = Arc::new(pumpkin_core::block::entities::jukebox::JukeboxBlockEntity::new(pos));
    support::world().add_block_entity(jukebox.clone());
    jukebox.start_playing(1000);

    ipc(GUEST, "arm");
    assert_eq!(
        ipc_returns(&format!(
            "ordered container JukeboxOrderPlayer {} {} {}",
            pos.0.x, pos.0.y, pos.0.z
        )),
        ""
    );

    let start = std::time::Instant::now();
    while !jukebox.is_playing() {
        assert!(
            start.elapsed() < std::time::Duration::from_secs(60),
            "the jukebox stopped"
        );
        std::thread::sleep(std::time::Duration::from_millis(20));
    }
}

/// Runs `task` on a thread of its own. `None` when it does not end in time.
fn ends<R: Send + 'static>(task: impl FnOnce() -> R + Send + 'static) -> Option<R> {
    let (tx, rx) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        let _ = tx.send(task());
    });
    rx.recv_timeout(std::time::Duration::from_secs(60)).ok()
}

/// A handler of an event that a command fires performs a command. The first command waits for the
/// handler, so the second one must not wait for the gate.
#[test]
fn a_wasm_handler_performs_a_command_while_the_gate_is_held() {
    let _serial = setup();
    let pos = spot(300);
    load(pos);
    let player = player_at("TickPerformer", 40.5);
    set(pos, &Block::STONE);
    ipc(GUEST, "perform-on BlockBreakEvent TickPerformer seed");

    let ended = ends(move || {
        support::server()
            .run_between_ticks_blocking(|| {
                support::world().break_block(&pos, Some(&player), BlockFlags::NOTIFY_ALL);
            })
            .unwrap();
    });
    assert!(ended.is_some(), "the command never ends");
    assert!(ipc(GUEST, "log").contains("performed true"));
}

/// The same in a real tick: a native handler of the tick breaks a block, and the Wasm handler of
/// that event performs a command.
#[test]
fn a_wasm_handler_performs_a_command_inside_a_tick() {
    use pumpkin_core::plugin::world::level_tick::LevelTickEventPost;

    let _serial = setup();
    let pos = spot(302);
    load(pos);
    let player = player_at("RealPerformer", 40.5);
    set(pos, &Block::STONE);
    ipc(GUEST, "perform-on BlockBreakEvent RealPerformer seed");
    let breaker = Mutex::new(Some(player));
    on_native::<LevelTickEventPost, _>(move |_| {
        let player = breaker.lock().unwrap().take();
        if let Some(player) = player {
            support::world().break_block(&pos, Some(&player), BlockFlags::NOTIFY_ALL);
        }
    });

    let ended = ends(|| support::server().tick());
    assert!(ended.is_some(), "the tick never ends");
    assert!(ipc(GUEST, "log").contains("performed true"));
}

/// A plugin performs a command for a message. It holds the admission of its store while it waits
/// for the gate, and the holder of the gate fires an event at the same plugin.
#[test]
fn a_plugin_performs_a_command_while_a_tick_fires_an_event() {
    let _serial = setup();
    let pos = spot(304);
    load(pos);
    let player = player_at("OutsidePerformer", 40.5);
    set(pos, &Block::STONE);
    let (inside, ticks) = std::sync::mpsc::channel();
    let tick = std::thread::spawn(move || {
        ends(move || {
            support::server()
                .run_between_ticks_blocking(|| {
                    inside.send(()).unwrap();
                    // The plugin calls in the meantime.
                    std::thread::sleep(std::time::Duration::from_secs(2));
                    support::world().break_block(&pos, Some(&player), BlockFlags::NOTIFY_ALL);
                })
                .unwrap();
        })
    });
    ticks.recv().unwrap();
    let reply = ends(|| ipc(GUEST, "perform OutsidePerformer seed"));
    let tick = tick.join().unwrap();
    assert!(
        tick.is_some() && reply.is_some(),
        "tick ended: {}, plugin call ended: {}",
        tick.is_some(),
        reply.is_some()
    );
}

/// Native code inside a tick sends a message to a plugin, which performs a command.
#[test]
fn a_plugin_that_gets_a_message_inside_a_tick_performs_a_command() {
    let _serial = setup();
    load(spot(306));
    let _player = player_at("InsidePerformer", 40.5);
    let outside = ends(|| ipc(GUEST, "perform InsidePerformer seed"));
    let inside = ends(|| {
        support::server()
            .run_between_ticks_blocking(|| ipc(GUEST, "perform InsidePerformer seed"))
            .unwrap()
    });
    assert_eq!(
        (outside.as_deref(), inside.as_deref()),
        (Some("true"), Some("true")),
        "(outside a tick, inside a tick), `None` never ends"
    );
}
