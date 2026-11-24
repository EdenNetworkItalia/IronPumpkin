use pumpkin_util::math::vector2::Vector2;
use std::{num::NonZero, sync::Arc};

use pumpkin_protocol::{
    bedrock::client::network_chunk_publisher_update::CNetworkChunkPublisherUpdate,
    java::client::play::CCenterChunk,
};
use pumpkin_world::{chunk_system::ChunkLoading, cylindrical_chunk_iterator::Cylindrical};

use crate::{
    entity::{EntityBase, player::Player},
    net::ClientPlatform,
    world::World,
};

/// The view distance of the server for the platform of `player` (vanilla
/// `ChunkMap.serverViewDistance`). The chunks of every player load at this distance.
fn get_server_view_distance(player: &Player) -> Option<NonZero<u8>> {
    let server = player.world().server.upgrade()?;
    Some(match player.client.as_ref() {
        ClientPlatform::Java(_) => server.advanced_config.networking.java.view_distance,
        ClientPlatform::Bedrock(_) => server.advanced_config.networking.bedrock.view_distance,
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
    let entity = &player.get_entity();
    let new_chunk_center = entity.chunk_pos.load();
    let old_cylindrical = player.watched_section.load();

    // Vanilla `ChunkMap.move` -> re-pair on every move, not only on a view change.
    let world = player.world();
    world.entity_tracker.update_player_position(player, &world);

    // This does break when a new player spawns
    // if old_cylindrical.center == new_chunk_center {
    //     return;
    // }

    let view_distance = get_view_distance(player);
    let new_cylindrical = Cylindrical::new(new_chunk_center, view_distance);

    // Vanilla `ChunkMap.move` also updates the tickets when only `skipPlayer` changes: a
    // gamemode change or a change of the `spectatorsGenerateChunks` game rule.
    update_load_ticket(player, &world, new_chunk_center);

    if old_cylindrical == new_cylindrical {
        return;
    }

    match player.client.as_ref() {
        ClientPlatform::Java(java_client) => {
            java_client.try_send_packet(&CCenterChunk {
                chunk_x: new_chunk_center.x.into(),
                chunk_z: new_chunk_center.y.into(),
            });
        }
        ClientPlatform::Bedrock(bedrock_client) => {
            if let Ok(data) = bedrock_client.serialize_packet(&CNetworkChunkPublisherUpdate::new(
                player.get_entity().block_pos.load(),
                u32::from(view_distance.get()) * 16,
            )) {
                bedrock_client.try_enqueue_packet(data);
            }
        }
    }
    let (loading_iter, unloading_iter) =
        Cylindrical::changed_chunks(old_cylindrical, new_cylindrical);
    let loading_chunks: Vec<_> = loading_iter.collect();
    let unloading_chunks: Vec<_> = unloading_iter.collect();

    {
        let mut sender = player
            .chunk_sender
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        for pos in &unloading_chunks {
            sender.unload_chunk(&player.client, *pos);
        }
        for pos in &loading_chunks {
            sender.enqueue_chunk(*pos);
        }
    }
    crate::plugin::level_events::chunk_unwatch(player, &world, unloading_chunks.iter().copied());
    player.watched_section.store(new_cylindrical);

    // Make sure the watched section and the chunk watcher updates are async atomic. We want to
    // ensure what we unload when the player disconnects is correct.
    if !loading_chunks.is_empty() || !unloading_chunks.is_empty() {
        let level = world.level.clone();
        let world_clone = world.clone();
        let loading_chunks_clone = loading_chunks.clone();
        let unloading_chunks_clone = unloading_chunks;

        if let Some(server) = world.server.upgrade() {
            server.spawn_task(async move {
                level.mark_chunks_as_newly_watched(&loading_chunks_clone);
                let chunks_to_clean = level.mark_chunks_as_not_watched(&unloading_chunks_clone);

                if !chunks_to_clean.is_empty() {
                    world_clone
                        .remove_entities_in_chunks(&chunks_to_clean)
                        .await;
                    world_clone.level.clean_entity_chunks(&chunks_to_clean);
                }
            });
        }
    }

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
/// `PLAYER_LOADING` ticket. Vanilla puts it at level 31 on every chunk within the server view
/// distance, so the chunks are entity ticking to the view distance, block ticking one chunk
/// further and full two chunks further. One ticket at the player chunk gives the same levels.
/// The simulation ticket of vanilla has no loading flag, so the simulation distance is only in
/// `ActiveChunkTracker`.
fn update_load_ticket(player: &Arc<Player>, world: &Arc<World>, center: Vector2<i32>) {
    let spectators_generate_chunks = world
        .level_info
        .load()
        .game_rules
        .spectators_generate_chunks;
    let new_ticket = (!player.is_spectator() || spectators_generate_chunks).then(|| {
        let load_distance =
            get_server_view_distance(player).unwrap_or_else(|| get_view_distance(player));
        (
            center,
            ChunkLoading::get_level_from_view_distance(u8::from(load_distance) + 2),
        )
    });
    let mut held_ticket = player
        .held_chunk_ticket
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if *held_ticket == new_ticket {
        return;
    }
    let mut loading = world
        .level
        .chunk_loading
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    if let Some((center, level)) = new_ticket {
        loading.add_ticket(center, level);
    }
    if let Some((center, level)) = std::mem::replace(&mut *held_ticket, new_ticket) {
        loading.remove_ticket(center, level);
    }
    loading.send_change();
    drop(loading);
    drop(held_ticket);
    if new_ticket.is_none() {
        world
            .level
            .should_unload
            .store(true, std::sync::atomic::Ordering::Relaxed);
        world.level.level_channel.notify();
    }
}
