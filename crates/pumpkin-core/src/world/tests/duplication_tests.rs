//! Items that leave an entity while the chunk of the entity unloads.

use super::SAVE_PAUSES;
use crate::entity::{
    Entity, EntityBase, Teleported, ai::test_support, item::ItemEntity, r#type::from_type,
};
use crate::plugin::api::events::player::player_teleport::TeleportCause;
use pumpkin_data::{entity::EntityType, item::Item, item_stack::ItemStack};
use pumpkin_protocol::RawPacket;
use pumpkin_util::math::{vector2::Vector2, vector3::Vector3};
use std::sync::Arc;
use tokio::sync::oneshot;

/// The unload writes the record of an item entity before it marks the entity as removed. A thread
/// that holds the entity from before (a command that chose its targets, a plugin task) still takes
/// the stack in between, and the record gives the stack again when the chunk loads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_item_taken_during_the_unload_of_its_chunk_is_not_saved_too()
-> Result<(), Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let world = test_support::world(&folder);
    let pos = Vector2::new(0, 0);
    let chunk = world.level.get_entity_chunk(pos).await;
    let item = Arc::new(ItemEntity::new_with_velocity(
        Entity::new(
            world.clone(),
            Vector3::new(1.5, 64.0, 1.5),
            &EntityType::ITEM,
        ),
        ItemStack::new(64, &Item::DIAMOND),
        Vector3::default(),
        0,
    ));
    let entity: Arc<dyn EntityBase> = item.clone();
    assert!(world.add_entity_silent(entity));

    let (entered_tx, entered_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    SAVE_PAUSES
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .push((Arc::as_ptr(&chunk) as usize, (entered_tx, release_rx)));
    let unload = {
        let world = world.clone();
        tokio::spawn(async move { world.remove_entities_in_chunks([pos]).await })
    };
    entered_rx.await?;
    let mut taken = 0;
    item.insert_into(|stack| {
        taken = usize::from(stack.item_count);
        ItemStack::EMPTY.clone()
    });
    release_tx.send(()).map_err(|()| "the unload is gone")?;
    unload.await?;

    let records = chunk
        .data
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .len();
    world.level.shutdown().await;
    assert_eq!((taken, records), if taken == 0 { (0, 1) } else { (64, 0) });
    Ok(())
}

/// A player who changed worlds belongs to the tick of the new world: the old one, whose tick can
/// run at the same time, leaves the packets.
#[tokio::test]
async fn the_packets_of_a_player_wait_for_the_tick_of_its_world()
-> Result<(), Box<dyn std::error::Error>> {
    let folders = [tempfile::tempdir()?, tempfile::tempdir()?];
    let server = test_support::server(&folders[0]).await?;
    let new = server
        .worlds
        .load()
        .first()
        .cloned()
        .ok_or("no overworld")?;
    let old = test_support::world(&folders[1]);
    let (player, _peer) = test_support::java_sound_recipient(&server, &new, "Traveller")?;
    player.inbound_packets.push(RawPacket {
        id: -1,
        payload: Vec::new().into(),
    });

    player.process_inbound_packets(&old);
    assert_eq!(player.inbound_packets.len(), 1);
    player.process_inbound_packets(&new);
    assert_eq!(player.inbound_packets.len(), 0);
    old.level.shutdown().await;
    server.shutdown().await;
    Ok(())
}

/// `Entity.teleport` copies a chest minecart into the other world. A hopper that looked its chest
/// up before gets nothing out of it, and puts nothing in it.
#[tokio::test]
async fn the_chest_of_a_minecart_that_changed_worlds_is_closed()
-> Result<(), Box<dyn std::error::Error>> {
    let folders = [tempfile::tempdir()?, tempfile::tempdir()?];
    let [old, new] = [&folders[0], &folders[1]].map(test_support::world);
    let pos = Vector3::new(8.5, 64.0, 8.5);
    let minecart = from_type(&EntityType::CHEST_MINECART, pos, &old, uuid::Uuid::new_v4());
    assert!(old.add_entity_silent(minecart.clone()));
    let chest = minecart.get_container_inventory().ok_or("no chest")?;
    chest.set_stack(0, ItemStack::new(64, &Item::DIAMOND));

    let Some(Teleported::ToWorld(moved)) =
        minecart
            .get_entity()
            .teleport_and_return(pos, None, None, &new, TeleportCause::Command)
    else {
        return Err("the minecart did not move".into());
    };
    let taken = chest.remove_stack_specific(0, 10).item_count;
    let inserted = chest.update_stack(1, &mut |stack| {
        *stack = ItemStack::new(1, &Item::DIAMOND);
        true
    });

    let arrived = moved
        .get_container_inventory()
        .ok_or("no chest")?
        .get_stack(0)
        .item_count;
    assert_eq!((taken, inserted, arrived), (0, false, 64));
    old.level.shutdown().await;
    new.level.shutdown().await;
    Ok(())
}
