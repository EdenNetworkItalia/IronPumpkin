use pumpkin_util::math::vector2::Vector2;
use std::{num::NonZero, sync::Arc};

use pumpkin_protocol::{
    bedrock::client::network_chunk_publisher_update::CNetworkChunkPublisherUpdate,
    java::client::play::CCenterChunk, packet::Packet,
};
use pumpkin_world::{chunk_system::ChunkLoading, cylindrical_chunk_iterator::Cylindrical};

use crate::{
    entity::{
        EntityBase,
        player::{HeldChunkTicket, Player},
    },
    net::ClientPlatform,
};

/// The view distance of the server for the platform of `player` (vanilla
/// `ChunkMap.serverViewDistance`). The chunks of every player load at this distance.
fn get_server_view_distance(player: &Player) -> Option<NonZero<u8>> {
    let server = player.world().server.upgrade()?;
    Some(match player.client.as_ref() {
        ClientPlatform::Java(_) => server.advanced_config.networking.java.view_distance,
        ClientPlatform::Bedrock(_) => server.advanced_config.networking.bedrock.view_distance,
        ClientPlatform::SimulatedPlayer(_) => return None,
    })
}

/// The view distance of the client clamped to the server view distance (vanilla
/// `ChunkMap.getPlayerViewDistance`): the server sends the chunks within it.
pub fn get_view_distance(player: &Player) -> NonZero<u8> {
    let fallback = NonZero::new(2).unwrap_or(NonZero::<u8>::MIN);
    let Some(max_view_distance) = get_server_view_distance(player) else {
        return fallback;
    };
    player
        .config
        .load()
        .view_distance
        .clamp(fallback, max_view_distance)
}

// Checks if the target chunk is within Chebyshev distance (L_infinity) of the center chunk.
#[must_use]
#[inline]
pub fn is_within_chebyshev_distance(
    center: Vector2<i32>,
    target: Vector2<i32>,
    distance: i32,
) -> bool {
    (target.x - center.x).abs().max((target.y - center.y).abs()) <= distance
}

#[allow(clippy::too_many_lines)]
pub fn update_position(player: &Arc<Player>) {
    if matches!(player.client.as_ref(), ClientPlatform::SimulatedPlayer(_)) {
        return;
    }
    let entity = &player.get_entity();
    let new_chunk_center = entity.chunk_pos.load();

    // Vanilla `ChunkMap.move` -> re-pair on every move, not only on a view change.
    let world = player.world();
    world.entity_tracker.update_player_position(player, &world);

    let view_distance = get_view_distance(player);
    let new_cylindrical = Cylindrical::new(new_chunk_center, view_distance);

    // Vanilla `ChunkMap.move` also updates the tickets when only `skipPlayer` changes: a
    // gamemode change or a change of the `spectatorsGenerateChunks` game rule.
    update_load_ticket(player);

    if player.watched_section.load() == new_cylindrical {
        return;
    }

    let lock_current_view = || {
        let sender = player
            .chunk_sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        (!entity.is_removed()
            && player
                .client
                .java()
                .is_none_or(|client| client.world_transfers.is_empty())
            && entity.chunk_pos.load() == new_chunk_center
            && Arc::ptr_eq(&player.world(), &world)
            && get_view_distance(player) == view_distance)
            .then_some(sender)
    };

    // Bedrock packet handlers can call back into the player synchronously.
    if let ClientPlatform::Bedrock(client) = player.client.as_ref()
        && let Ok(data) = client.serialize_packet(&CNetworkChunkPublisherUpdate::new(
            entity.block_pos.load(),
            u32::from(view_distance.get()) * 16,
        ))
    {
        client.try_enqueue_packet_data_filtering(
            data,
            |_| lock_current_view(),
            |extra| {
                let stale = crate::net::bedrock::split_raw_packet(&extra).is_some_and(|(id, _)| {
                    i32::from(id) == CNetworkChunkPublisherUpdate::PACKET_ID
                });
                (!stale).then_some(extra)
            },
        );
    }

    let Some(mut sender) = lock_current_view() else {
        return;
    };
    let old_cylindrical = player.watched_section.load();
    if old_cylindrical == new_cylindrical {
        return;
    }

    if let Some(client) = player.client.java() {
        client.try_send_packet(&CCenterChunk {
            chunk_x: new_chunk_center.x.into(),
            chunk_z: new_chunk_center.y.into(),
        });
    }

    let (loading, unloading) = Cylindrical::changed_chunks(old_cylindrical, new_cylindrical);
    let loading_chunks: Vec<_> = loading.collect();
    let unloading_chunks: Vec<_> = unloading.collect();
    for pos in &unloading_chunks {
        sender.unload_chunk(&player.client, *pos);
    }
    for pos in &loading_chunks {
        sender.enqueue_chunk(*pos);
    }
    // The watcher counts change here, in the order of the moves. One task per move could run
    // after the task of the next move, or after the disconnect, and leave a chunk watched.
    world.level.mark_chunks_as_newly_watched(&loading_chunks);
    let chunks_to_clean = world.level.mark_chunks_as_not_watched(&unloading_chunks);
    player.watched_section.store(new_cylindrical);
    drop(sender);

    world.queue_unload(chunks_to_clean);
    crate::plugin::level_events::chunk_unwatch(player, &world, unloading_chunks.iter().copied());

    if !loading_chunks.is_empty() {
        world.spawn_world_entity_chunks(player.clone(), loading_chunks);
    }
}

/// Updates the loading tickets of the spectators after a change of `spectatorsGenerateChunks`.
pub fn update_spectator_tickets(server: &crate::server::Server) {
    for world in server.worlds.load().iter() {
        for player in world.players.load().iter() {
            if player.is_spectator() {
                player.update_chunk_tickets_for_gamemode();
            }
        }
    }
}

/// Vanilla `DistanceManager.updatePlayerTickets`: a player that loads chunks holds one
/// `PLAYER_LOADING` ticket.
///
/// Vanilla puts it at level 31 on every chunk within the server view distance, so the chunks
/// are entity ticking to the view distance, block ticking one chunk further and full two chunks
/// further. One ticket at the player chunk gives the same levels. The simulation ticket of
/// vanilla has no loading flag, so the simulation distance is only in `ActiveChunkTracker`.
pub fn update_load_ticket(player: &Arc<Player>) {
    if matches!(player.client.as_ref(), ClientPlatform::SimulatedPlayer(_)) {
        return;
    }
    let world = player.world();
    let center = player.get_entity().chunk_pos.load();
    let spectators_generate_chunks = world
        .level_info
        .load()
        .game_rules
        .spectators_generate_chunks;
    let loads_chunks = !player.is_spectator() || spectators_generate_chunks;
    let load_distance =
        get_server_view_distance(player).unwrap_or_else(|| get_view_distance(player));
    let ticket_level = ChunkLoading::get_level_from_view_distance(u8::from(load_distance) + 2);
    let mut held_ticket = player
        .held_chunk_ticket
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // A player outside the list of its world has left it, or has not joined it yet. Its
    // cleanup may have run already, so a ticket added now would never be removed. The check
    // runs under the ticket lock, after which the cleanup runs.
    let in_world = world
        .players
        .load()
        .iter()
        .any(|other| Arc::ptr_eq(other, player));
    let new_ticket = (in_world && loads_chunks).then_some((center, ticket_level));
    let unchanged = match (held_ticket.as_ref(), new_ticket) {
        (Some(held), Some((center, ticket_level))) => {
            held.is_in(&world.level) && held.center == center && held.ticket_level == ticket_level
        }
        (None, None) => true,
        _ => false,
    };
    if unchanged {
        return;
    }
    let old_ticket = held_ticket.take();
    let (same_level, other_level): (Option<HeldChunkTicket>, Option<HeldChunkTicket>) =
        match old_ticket {
            Some(old) if old.is_in(&world.level) => (Some(old), None),
            other => (None, other),
        };
    let mut loading = world
        .level
        .chunk_loading
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    // Add first, so the chunks that both tickets cover keep their level.
    if let Some((center, level)) = new_ticket {
        loading.add_ticket(center, level);
    }
    if let Some(old) = &same_level {
        loading.remove_ticket(old.center, old.ticket_level);
    }
    loading.send_change();
    drop(loading);
    if let Some(old) = other_level
        && let Some(level) = old.level.upgrade()
    {
        let mut loading = level
            .chunk_loading
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        loading.remove_ticket(old.center, old.ticket_level);
        loading.send_change();
        drop(loading);
        level
            .should_unload
            .store(true, std::sync::atomic::Ordering::Relaxed);
        level.level_channel.notify();
    }
    *held_ticket = new_ticket.map(|(center, ticket_level)| HeldChunkTicket {
        level: Arc::downgrade(&world.level),
        center,
        ticket_level,
    });
    drop(held_ticket);
    if new_ticket.is_none() {
        world
            .level
            .should_unload
            .store(true, std::sync::atomic::Ordering::Relaxed);
        world.level.level_channel.notify();
    }
}
