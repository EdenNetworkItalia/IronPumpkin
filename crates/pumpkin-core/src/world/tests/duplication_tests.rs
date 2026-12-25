//! Items that leave an entity while the chunk of the entity unloads.

use super::SAVE_PAUSES;
use crate::entity::{Entity, EntityBase, ai::test_support, item::ItemEntity};
use pumpkin_data::{entity::EntityType, item::Item, item_stack::ItemStack};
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
