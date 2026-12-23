//! Vanilla `KickCommand`, `BanPlayerCommands` and `BanIpCommands` read the reason with
//! `MessageArgument.getMessage`, which replaces each selector with the names it finds.
//!
//! The ban commands save their list in the working directory, so this test uses the server of the
//! support module, which has a working directory of its own.

#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::sync::{Arc, Mutex};

use pumpkin_core::command::CommandSender;
use pumpkin_core::plugin::player::player_kick::PlayerKickEvent;
use pumpkin_core::plugin::{BoxFuture, EventHandler, EventPriority};
use pumpkin_core::server::Server;

/// Keeps the reason of each kick and cancels it, so the players stay in the world.
#[derive(Default)]
struct Kicks(Mutex<Vec<String>>);

impl EventHandler<PlayerKickEvent> for Kicks {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerKickEvent,
    ) -> BoxFuture<'a, ()> {
        self.0.lock().unwrap().push(event.reason.clone());
        event.cancelled = true;
        Box::pin(async {})
    }
}

#[test]
fn the_reasons_of_kick_and_ban_resolve_selectors() {
    const REASON: &str = "ask @a[name=ReasonWitness] first";
    const RESOLVED: &str = "ask ReasonWitness first";
    const BANNED_IP: &str = "203.0.113.7";

    let _serial = support::serial();
    let server = support::server();
    let target = support::player("ReasonTarget");
    let _witness = support::player("ReasonWitness");
    let kicks = Arc::new(Kicks::default());
    server.plugin_manager.register::<PlayerKickEvent, _>(
        kicks.clone(),
        EventPriority::Normal,
        true,
    );
    let source = CommandSender::Console.into_source(server).with_silent();
    let dispatcher = server.command_dispatcher.load();
    let run = |command: &str| {
        let result = dispatcher.execute_input(&format!("{command} {REASON}"), &source);
        assert!(result.is_ok(), "{command}: {result:?}");
    };

    run("kick ReasonTarget");
    assert_eq!(*kicks.0.lock().unwrap(), [RESOLVED]);

    run("ban ReasonTarget");
    let ban = server
        .data
        .banned_player_list
        .read()
        .unwrap()
        .banned_players
        .iter()
        .find(|entry| entry.uuid == target.gameprofile.id)
        .map(|entry| entry.reason.clone());
    assert_eq!(ban.as_deref(), Some(RESOLVED));

    run(&format!("ban-ip {BANNED_IP}"));
    let ip_ban = server
        .data
        .banned_ip_list
        .read()
        .unwrap()
        .banned_ips
        .iter()
        .find(|entry| entry.ip.to_string() == BANNED_IP)
        .map(|entry| entry.reason.clone());
    assert_eq!(ip_ban.as_deref(), Some(RESOLVED));
}
