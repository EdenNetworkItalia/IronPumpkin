//! The chunk sets of a player: the chunks that load at the server view distance and the chunks
//! that the server sends at the client view distance. The server of this binary runs at view and
//! simulation distance 10, the vanilla defaults.
#![expect(clippy::unwrap_used, reason = "a test fails on the first error")]

mod support;

use std::{num::NonZero, sync::Arc};

use pumpkin_config::AdvancedConfiguration;
use pumpkin_core::{
    entity::{EntityBase, player::Player},
    net::PlayerConfig,
    world::{World, chunker},
};
use pumpkin_world::{chunk_system::ChunkLoading, cylindrical_chunk_iterator::Cylindrical};

const SERVER_VIEW_DISTANCE: u8 = 10;

const fn configure(advanced: &mut AdvancedConfiguration) {
    let distance = NonZero::new(SERVER_VIEW_DISTANCE).unwrap();
    advanced.networking.java.view_distance = distance;
    advanced.networking.java.simulation_distance = distance;
}

fn world() -> Arc<World> {
    let _ = support::CONFIGURE.set(configure);
    support::world()
}

/// Joins a player with the client view distance `view_distance` and adds its chunk tickets.
fn player(name: &str, view_distance: u8) -> Arc<Player> {
    let world = world();
    let player = support::player(name);
    player.config.store(Arc::new(PlayerConfig {
        view_distance: NonZero::new(view_distance).unwrap(),
        ..PlayerConfig::default()
    }));
    chunker::update_position(&player);
    world.update_active_chunks();
    player
}

fn remove(player: &Arc<Player>) {
    let world = world();
    support::RUNTIME.block_on(world.remove_player(player, false));
    player.clean_up_chunk_tickets(&world.level);
    world.update_active_chunks();
}

/// Vanilla loads every player at the server view distance (`DistanceManager
/// .updatePlayerTickets`) and sends the chunks within the clamped client view distance
/// (`ChunkMap.getPlayerViewDistance`).
#[test]
fn a_player_loads_at_the_server_view_distance_and_receives_the_client_view_distance() {
    let _serial = support::serial();
    let world = world();
    let player = player("SmallView", 2);
    let center = player.get_entity().chunk_pos.load();

    assert!(
        player.watched_section.load() == Cylindrical::new(center, NonZero::new(2).unwrap()),
        "the sent set follows the client view distance"
    );
    let loading = world.level.chunk_loading.lock().unwrap();
    let view_level = ChunkLoading::get_level_from_view_distance(SERVER_VIEW_DISTANCE + 1);
    assert!(loading.ticket[&center].contains(&view_level));
    let level = |dx: i32, dz: i32| {
        loading
            .pos_level
            .get(&center.add_raw(dx, dz))
            .copied()
            .unwrap_or(ChunkLoading::MAX_LEVEL)
    };
    let edge = i32::from(SERVER_VIEW_DISTANCE) + 1;
    for (dx, dz) in [(edge, 0), (-edge, edge), (3, -edge)] {
        assert!(level(dx, dz) <= ChunkLoading::FULL_CHUNK_LEVEL, "{dx} {dz}");
    }
    assert!(level(edge + 1, 0) > ChunkLoading::FULL_CHUNK_LEVEL);
    drop(loading);

    remove(&player);
    assert!(
        world
            .level
            .chunk_loading
            .lock()
            .unwrap()
            .ticket
            .get(&center)
            .is_none_or(Vec::is_empty)
    );
}
