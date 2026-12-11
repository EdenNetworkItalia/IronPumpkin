//! The permission node of an online player goes through `Player::has_permission`: the permission
//! level of the player counts and a `PlayerPermissionCheckEvent` handler can grant the node.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

use std::{marker::PhantomData, sync::Arc};

use ironpumpkin_mods::pumpkin_core::net::java::neoforge::NegotiatedState;
use ironpumpkin_mods::{
    permissions::{PermissionApi, PermissionNode},
    pumpkin_core::{
        plugin::{
            BoxFuture, EventHandler, EventPriority, Payload,
            api::events::player::player_permission_check::PlayerPermissionCheckEvent,
        },
        server::Server,
    },
    pumpkin_util::permission::{PermissionDefault, PermissionLvl},
};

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

#[test]
fn an_online_check_reads_the_permission_check_event_and_the_level_of_the_player() {
    let _serial = support::serial();
    let server = support::server();
    let api = PermissionApi::of(&server.permission_manager);
    let granted = PermissionNode::<bool>::new("onlinemod", "shop.buy", |_, _, _| false);
    let level = PermissionNode::<bool>::new("onlinemod", "shop.sell", |_, _, _| false);
    api.register(&granted).unwrap();
    api.register(&level).unwrap();
    let op_node = PermissionNode::<bool>::new("onlinemod", "op_only", |_, _, _| false);
    api.register(&op_node).unwrap();
    // `register` gave the manager a node with no default: operators of level 2 hold it by default.
    assert!(server.permission_manager.set_default(
        "onlinemod:op_only",
        PermissionDefault::Op(PermissionLvl::Two)
    ));

    let (player, _peer) = support::player_with_peer("PermissionOnline", NegotiatedState::default());
    assert_eq!(api.get_permission(&player, &granted, &[]), Ok(false));
    assert_eq!(api.get_permission(&player, &op_node, &[]), Ok(false));

    server
        .plugin_manager
        .register_with::<PlayerPermissionCheckEvent, _>(
            Arc::new(Blocking(
                |event: &mut PlayerPermissionCheckEvent| {
                    if event.permission == "onlinemod:shop.buy" {
                        event.result = true;
                    }
                },
                PhantomData,
            )),
            EventPriority::Normal,
            true,
            false,
        );
    assert_eq!(api.get_permission(&player, &granted, &[]), Ok(true));
    assert_eq!(api.get_permission(&player, &level, &[]), Ok(false));

    player.permission_lvl.store(PermissionLvl::Four);
    assert_eq!(api.get_permission(&player, &op_node, &[]), Ok(true));
}

/// `Player::has_permission` says no when a handler of `PlayerPermissionCheckEvent` denies the node,
/// also for a player that has an attachment for it. The API gives the same answer.
#[test]
fn a_denial_of_the_permission_check_event_wins_over_a_granting_attachment() {
    let _serial = support::serial();
    let server = support::server();
    let api = PermissionApi::of(&server.permission_manager);
    let node = PermissionNode::<bool>::new("denymod", "denied", |_, _, _| false);
    api.register(&node).unwrap();
    let (player, _peer) = support::player_with_peer("PermissionDeny", NegotiatedState::default());
    server
        .permission_manager
        .set_permission(player.gameprofile.id, "denymod:denied", true);
    assert_eq!(api.get_permission(&player, &node, &[]), Ok(true));

    server
        .plugin_manager
        .register_with::<PlayerPermissionCheckEvent, _>(
            Arc::new(Blocking(
                |event: &mut PlayerPermissionCheckEvent| {
                    if event.permission == "denymod:denied" {
                        event.result = false;
                    }
                },
                PhantomData,
            )),
            EventPriority::Normal,
            true,
            false,
        );

    assert!(!player.has_permission(server, "denymod:denied"));
    assert_eq!(api.get_permission(&player, &node, &[]), Ok(false));
}

/// The same denial for a node whose default resolver grants: the denial still wins, because the
/// resolver is the last fallback.
#[test]
fn a_denial_of_the_permission_check_event_wins_over_a_granting_attachment_and_a_granting_default() {
    let _serial = support::serial();
    let server = support::server();
    let api = PermissionApi::of(&server.permission_manager);
    let node = PermissionNode::<bool>::new("denydefaultmod", "denied", |_, _, _| true);
    api.register(&node).unwrap();
    let (player, _peer) =
        support::player_with_peer("PermissionDenyDefault", NegotiatedState::default());
    server
        .permission_manager
        .set_permission(player.gameprofile.id, "denydefaultmod:denied", true);
    server
        .plugin_manager
        .register_with::<PlayerPermissionCheckEvent, _>(
            Arc::new(Blocking(
                |event: &mut PlayerPermissionCheckEvent| {
                    if event.permission == "denydefaultmod:denied" {
                        event.result = false;
                    }
                },
                PhantomData,
            )),
            EventPriority::Normal,
            true,
            false,
        );

    assert!(!player.has_permission(server, "denydefaultmod:denied"));
    assert_eq!(api.get_permission(&player, &node, &[]), Ok(false));
}
