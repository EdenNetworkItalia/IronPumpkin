//! The v0.2 conversions of the `NeoForge` 26.3 server, data pack and command events of the root
//! `event` package, and of `PermissionsChangedEvent`.
//!
//! A blocking handler writes back only the settable fields; the other fields keep the native
//! values, as `NeoForge` has no setter for them. `AddServerReloadListenersEvent` has no record:
//! its only use is to add a reload listener, which is host code. `TagsUpdatedEventServerDataLoad`
//! and `GameShuttingDownEvent` carry no data: they have an `event-type` and no record, so a
//! handler is registered by name and the host needs no conversion.

use pumpkin_core::plugin::{
    api::events::network::PlayerNegotiationEvent,
    player::PermissionsChangedEvent,
    server::{CommandEvent, LootTableLoadEvent, OnDatapackSyncEvent},
};

use crate::{
    events::neoforge::add,
    player::to_wit_permission_level,
    pumpkin::plugin::neoforge_events::{
        CommandEventData, LootTableLoadEventData, OnDatapackSyncEventData,
        PermissionsChangedEventData, PlayerNegotiationEventData,
    },
};

macro_rules! server_event {
    ($($event:tt)*) => {
        neoforge_event!($($event)*);
    };
}

server_event!(
    PlayerNegotiationEvent,
    PlayerNegotiationEventData,
    |this, _state| PlayerNegotiationEventData {
        player_name: this.player_name().to_owned(),
        player_uuid: this.player_uuid().to_string(),
    },
    |target, data| {}
);

server_event!(
    CommandEvent,
    CommandEventData,
    |this, state| CommandEventData {
        player: this
            .source
            .output
            .as_player()
            .map(|player| add(state, player)),
        sender_name: this.source.name.clone(),
        command: this.command.clone(),
        exception: this.exception.clone(),
        cancelled: this.cancelled,
    },
    |target, data| {
        target.command = data.command;
        target.exception = data.exception;
        target.cancelled = data.cancelled;
    }
);

server_event!(
    PermissionsChangedEvent,
    PermissionsChangedEventData,
    |this, state| PermissionsChangedEventData {
        player: add(state, this.player.clone()),
        new_level: to_wit_permission_level(this.new_level),
        old_level: to_wit_permission_level(this.old_level),
        cancelled: this.cancelled,
    },
    |target, data| {
        target.cancelled = data.cancelled;
    }
);

server_event!(
    OnDatapackSyncEvent,
    OnDatapackSyncEventData,
    |this, state| OnDatapackSyncEventData {
        player: this.player.clone().map(|player| add(state, player)),
    },
    |target, data| {}
);

server_event!(
    LootTableLoadEvent,
    LootTableLoadEventData,
    |this, _state| LootTableLoadEventData {
        name: this.name.clone(),
        cancelled: this.cancelled,
    },
    |target, data| {
        target.cancelled = data.cancelled;
    }
);

neoforge_cleanup!(CommandEventData { player });
neoforge_cleanup!(PermissionsChangedEventData { player });
neoforge_cleanup!(OnDatapackSyncEventData { player });
neoforge_cleanup!(LootTableLoadEventData {});
neoforge_cleanup!(PlayerNegotiationEventData {});
