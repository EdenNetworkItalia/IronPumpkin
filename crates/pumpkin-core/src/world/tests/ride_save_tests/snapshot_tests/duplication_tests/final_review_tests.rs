//! The second look at the save fixes: the second place of a player file, two sessions of one account
//! and the deleted chunk.

use super::full_snapshot_tests::block_file;
use super::*;
use crate::plugin::EventRwHandler;
use crate::plugin::api::events::player::player_file::PlayerEventSaveToFile;
use std::sync::atomic::AtomicUsize;

struct Counts(AtomicUsize);

impl EventRwHandler<PlayerEventSaveToFile> for Counts {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        _: &'a mut PlayerEventSaveToFile,
    ) -> BoxFuture<'a, ()> {
        self.0.fetch_add(1, Ordering::SeqCst);
        Box::pin(async {})
    }
}

/// A mod with its own file for each player writes it in `SaveToFile`. The next join reads the second
/// place, so the file of the mod must be as new.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_mod_saves_its_file_with_the_second_place() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
    let counts = Arc::new(Counts(AtomicUsize::new(0)));
    server
        .plugin_manager
        .register_blocking::<PlayerEventSaveToFile, _>(counts.clone(), EventPriority::Normal, None);
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    let first = counts.0.load(Ordering::SeqCst);
    player.inventory().set_stack(0, diamonds(2));
    let unblock = block_file(&server, player.gameprofile.id)?;
    let failed = server.save_all().await;
    let second = counts.0.load(Ordering::SeqCst);
    unblock()?;
    let read = in_file(&server, player.gameprofile.id)?;
    server.shutdown().await;
    assert!(failed.is_err());
    assert_eq!(read, 2, "the join reads the second place");
    assert_eq!((first, second), (1, 2), "SaveToFile after each save");
    Ok(())
}

/// The first leave still waits for a save. The second session changed the state, and a mod breaks its
/// leave. A login that passed the check of the online sessions before that must not get the first
/// state.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_join_never_gets_the_state_before_a_broken_leave() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let (first, _peer) = test_support::java_sound_recipient(&server, &world, "Twice")?;
    first.inventory().set_stack(0, diamonds(5));
    let (client, profile) = (first.client.clone(), first.gameprofile.clone());
    leave(&server, &first).await;
    let (second, _, online) = server
        .add_player(client.clone(), profile.clone(), None)
        .ok_or("the player did not join")?;
    let taken = in_inventory(second.inventory().as_ref());
    second.inventory().set_stack(0, diamonds(2));
    fault_tests::break_entity(Some(second.get_entity().entity_uuid));
    leave(&server, &second).await;
    drop(online);
    let third = server.add_player(client, profile, None);
    fault_tests::break_entity(None);
    let got = third
        .as_ref()
        .map(|(player, ..)| in_inventory(player.inventory().as_ref()));
    drop(third);
    server.shutdown().await;
    assert_eq!(taken, 5);
    assert_eq!(
        got, None,
        "the join has a state from before the last session"
    );
    Ok(())
}

/// A plugin deletes a chunk, the save ends at the players, and the chunk generates again before the
/// next save. No save mixes the old chunk or its entities with the new ones.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deleted_chunk_that_generates_again_has_no_old_item() -> TestResult {
    let (folder, server, overworld) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &overworld, "Owner")?;
    let world = empty_world(&server)?;
    load_here(&world).await;
    chest_at(&world, AT).set_stack(0, diamonds(3));
    item_at(&world, diamonds(4));
    server.save_all().await?;
    unload_here(&world).await;
    assert!(!world.delete_chunk(HERE).await, "a live item stays");
    // The tick does this for a chunk that unloaded.
    let unloaded = server.saves.unload(&world, std::iter::once(HERE).collect());
    assert_eq!(unloaded.await.len(), 1);
    assert!(world.delete_chunk(HERE).await);
    let on_disk = async |server: Arc<Server>, _: Arc<World>| {
        let vault = empty_world(&server)?;
        Ok((in_terrain(&vault).await, in_entities(&vault).await))
    };

    let unblock = block_file(&server, player.gameprofile.id)?;
    let place = server.player_data_storage.data_path().join("unwritten");
    std::fs::write(&place, b"")?;
    let failed = server.save_all().await;
    unblock()?;
    std::fs::remove_file(&place)?;
    let after_failure = crashed(&folder, on_disk).await?;

    load_here(&world).await;
    let old_chest = world.get_block_entity(&AT).is_some();
    let live = in_entities(&world).await;
    chest_at(&world, AT).set_stack(0, diamonds(2));
    unload_here(&world).await;
    let before_save = crashed(&folder, on_disk).await?;
    server.save_all().await?;
    let saved = crashed(&folder, on_disk).await?;
    server.shutdown().await;
    assert!(failed.is_err());
    assert_eq!((old_chest, live), (false, 0), "the new chunk");
    assert_eq!(
        [after_failure, before_save, saved],
        [(3, 4), (3, 4), (2, 0)]
    );
    Ok(())
}
