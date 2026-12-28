//! The server, data pack and command events of `NeoForge` 26.3 reach v0.2 plugins (spec
//! `neoforge-event-bus`, requirement "Wasm plugins see the same events", #178): a v0.2 handler
//! gets each event with its fields, writes back the settable fields and cancels it, and the
//! host keeps the fields that `NeoForge` cannot set.

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

mod guest;

use std::sync::{
    Arc, Mutex, PoisonError,
    atomic::{AtomicUsize, Ordering},
};

use guest::{fire, plugin, resource};
use pumpkin_core::{
    command::CommandSender,
    plugin::{
        BoxFuture, DynEventHandler, EventPriority, PluginManager, QueuedEvent,
        player::PermissionsChangedEvent,
        server::{
            CommandEvent, GameShuttingDownEvent, LootTableLoadEvent, OnDatapackSyncEvent,
            TagsUpdatedEventServerDataLoad,
        },
    },
    server::Server,
};
use pumpkin_util::{PermissionLvl, loot_table::DynamicLootTable};
use pumpkin_wasm_host::{
    events::neoforge_event_name, pumpkin::plugin::permission::PermissionLevel,
};

/// A handler reads the sender, the command and the exception, replaces the command and cancels
/// with a message. The host keeps the sender.
#[test]
fn a_plugin_replaces_the_command_and_cancels_with_an_exception() {
    let player = support::player("WasmCommandPlayer");
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    let manager = plugin::<CommandEvent, _>(move |data, state| {
        let sender = data.player.as_ref().map(|player| resource(state, player));
        record.lock().unwrap_or_else(PoisonError::into_inner).push((
            sender.map(|player| player.gameprofile.name.clone()),
            data.sender_name.clone(),
            data.command.clone(),
            data.exception.clone(),
        ));
        data.command = "list".to_owned();
        data.exception = Some("refused".to_owned());
        data.cancelled = true;
    });
    let source = CommandSender::Player(player).into_source(support::server());

    let event = fire(&manager, CommandEvent::new(source, "say hi".to_owned()));

    assert!(event.cancelled);
    assert_eq!(event.command, "list");
    assert_eq!(event.exception.as_deref(), Some("refused"));
    assert_eq!(
        *seen.lock().unwrap_or_else(PoisonError::into_inner),
        [(
            Some("WasmCommandPlayer".to_owned()),
            "WasmCommandPlayer".to_owned(),
            "say hi".to_owned(),
            None
        )]
    );
}

/// The console has no player resource.
#[test]
fn the_console_sender_of_a_command_has_no_player() {
    let manager = plugin::<CommandEvent, _>(|data, _state| {
        assert!(data.player.is_none());
        assert_eq!(data.sender_name, "Server");
    });
    let source = CommandSender::Console.into_source(support::server());

    let event = fire(&manager, CommandEvent::new(source, "seed".to_owned()));

    assert!(!event.cancelled);
    assert_eq!(event.command, "seed");
}

#[test]
fn a_plugin_reads_the_levels_of_a_permission_change_and_cancels_it() {
    let player = support::player("WasmPermissionPlayer");
    let manager = plugin::<PermissionsChangedEvent, _>(|data, state| {
        assert_eq!(
            resource(state, &data.player).gameprofile.name,
            "WasmPermissionPlayer"
        );
        assert!(matches!(data.old_level, PermissionLevel::Zero));
        assert!(matches!(data.new_level, PermissionLevel::Four));
        data.new_level = PermissionLevel::One;
        data.cancelled = true;
    });

    let event = fire(
        &manager,
        PermissionsChangedEvent::new(player, PermissionLvl::Four, PermissionLvl::Zero),
    );

    assert!(event.cancelled);
    assert_eq!(event.new_level, PermissionLvl::Four);
    assert_eq!(event.old_level, PermissionLvl::Zero);
}

#[test]
fn a_plugin_receives_the_player_of_a_datapack_sync() {
    let player = support::player("WasmSyncPlayer");
    let names = Arc::new(Mutex::new(Vec::new()));
    let record = names.clone();
    let manager = plugin::<OnDatapackSyncEvent, _>(move |data, state| {
        record.lock().unwrap_or_else(PoisonError::into_inner).push(
            data.player
                .as_ref()
                .map(|player| resource(state, player).gameprofile.name.clone()),
        );
    });

    fire(&manager, OnDatapackSyncEvent::new(Some(player)));
    fire(&manager, OnDatapackSyncEvent::new(None));

    assert_eq!(
        *names.lock().unwrap_or_else(PoisonError::into_inner),
        [Some("WasmSyncPlayer".to_owned()), None]
    );
}

#[test]
fn a_plugin_cancels_a_loot_table_load_and_the_host_keeps_the_table() {
    let manager = plugin::<LootTableLoadEvent, _>(|data, _state| {
        assert_eq!(data.name, "events:gems");
        data.cancelled = true;
    });
    let table = Arc::new(DynamicLootTable::default());

    let event = fire(
        &manager,
        LootTableLoadEvent::new("events:gems".to_owned(), table.clone()),
    );

    assert!(event.cancelled);
    assert!(Arc::ptr_eq(&event.table, &table));
}

/// A handler that the host registers for an event without a record: a Wasm handler reaches it
/// through `handle_dyn` and has no getter to call, so the double only counts the calls.
struct Counting(Arc<AtomicUsize>);

impl DynEventHandler for Counting {
    fn handle_dyn<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        _event: QueuedEvent,
    ) -> BoxFuture<'a, ()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {})
    }

    fn is_blocking(&self) -> bool {
        true
    }

    fn get_priority(&self) -> &EventPriority {
        &EventPriority::Normal
    }
}

/// The events without a record have a name and no getter: a handler registered for the name
/// receives the event, the same path a Wasm handler takes.
#[test]
#[expect(
    clippy::expect_used,
    reason = "a test fails on the first missing value"
)]
fn a_plugin_receives_the_tags_update_and_the_shutdown() {
    let calls = Arc::new(AtomicUsize::new(0));
    let handler: Arc<dyn DynEventHandler> = Arc::new(Counting(Arc::clone(&calls)));
    let tags = PluginManager::new(Vec::new());
    tags.register_dyn(
        neoforge_event_name("TagsUpdatedEventServerDataLoad").expect("a known name"),
        &handler,
    );
    let shutdown = PluginManager::new(Vec::new());
    shutdown.register_dyn(
        neoforge_event_name("GameShuttingDownEvent").expect("a known name"),
        &handler,
    );

    fire(&tags, TagsUpdatedEventServerDataLoad);
    assert_eq!(calls.load(Ordering::SeqCst), 1);
    assert!(
        !tags.has_handlers::<GameShuttingDownEvent>(),
        "the tags handler does not hear the shutdown"
    );
    fire(&shutdown, GameShuttingDownEvent);
    assert_eq!(calls.load(Ordering::SeqCst), 2);
}

#[test]
fn a_plugin_sees_a_connection_that_negotiates() {
    use pumpkin_core::{
        net::java::neoforge::ConnectionType, plugin::api::events::network::PlayerNegotiationEvent,
    };

    let uuid = uuid::Uuid::new_v4();
    let negotiation = plugin::<PlayerNegotiationEvent, _>(move |data, _state| {
        assert_eq!(data.player_name, "Negotiator");
        assert_eq!(data.player_uuid, uuid.to_string());
    });
    fire(
        &negotiation,
        PlayerNegotiationEvent::new("Negotiator".to_owned(), uuid, ConnectionType::NeoForge),
    );
}
