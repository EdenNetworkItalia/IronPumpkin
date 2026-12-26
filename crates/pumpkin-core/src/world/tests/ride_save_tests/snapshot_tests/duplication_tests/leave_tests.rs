//! Leaves and unloads, and the paths on which an item reaches a player without a use of its chunk.

use super::*;

/// The unloads of one tick are one pass, because a pass reads all entities. Each unload gets its own
/// entities.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unloads_of_one_tick_share_one_pass() -> TestResult {
    let (_folder, server, world) = started(&[HERE, THERE]).await?;
    let cows = [POS, Vector3::new(24.5, 64.0, 8.5)].map(|pos| {
        let cow = entity(&world, &EntityType::COW);
        cow.get_entity().set_pos(pos);
        assert!(world.spawn_entity(cow.clone()));
        cow.get_entity().entity_uuid
    });
    let serves = server.saves.start_serving(server.simulation_pool.clone());
    let writes = server.saves.hold_writes().await;
    let unloads = [HERE, THERE].map(|pos| {
        let (server, world) = (server.clone(), world.clone());
        let chunks = std::iter::once(pos).collect();
        tokio::spawn(async move { server.saves.unload(&world, chunks).await })
    });
    wait_until("both unloads wait", || server.saves.waiting_unloads() == 2).await;
    server.simulation_pool.install(|| server.saves.serve());
    let queued = server.saves.queued_writes();
    drop(writes);
    let mut unloaded = Vec::new();
    for unload in unloads {
        let entities = unload.await?;
        unloaded.push(
            entities
                .iter()
                .map(|entity| entity.get_entity().entity_uuid)
                .collect::<Vec<_>>(),
        );
    }
    drop(serves);
    server.shutdown().await;
    assert_eq!(queued, 1);
    assert_eq!(unloaded, cows.map(|cow| vec![cow]));
    Ok(())
}

/// A player that left its world and has not ended its leave took a stack out of a chest. Each save
/// that writes the chest has this player.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_during_a_leave_has_the_file_of_the_leaving_player() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (leaving, _peer) = test_support::java_sound_recipient(&server, &world, "Leaving")?;
    let chest = chest_at(&world, AT);
    chest.set_stack(0, diamonds(5));
    server.save_all().await?;
    leaving.inventory().set_stack(0, chest.remove_stack(0));
    chest.mark_dirty();
    leaving.remove(true).await;
    let during = file_and_chest(&folder, &server, &leaving).await?;
    leaving.save_on_disconnect(&server).await;
    server.remove_player(&leaving);
    let after = file_and_chest(&folder, &server, &leaving).await?;
    server.shutdown().await;
    assert_eq!(during, [(0, 5), (5, 0)], "(player file, chest)");
    assert_eq!(after, [(5, 0); 2], "(player file, chest)");
    Ok(())
}

/// A stack drifts out of the chunk that stored it, a player picks it up there and leaves. In
/// vanilla, a crash finds it in the old chunk and in the player file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stack_that_moved_before_its_pickup_has_one_copy() -> TestResult {
    const FAR: Vector2<i32> = Vector2::new(5, 0);
    const AWAY: Vector3<f64> = Vector3::new(88.5, 65.0, 8.5);
    let (folder, server, world) = started(&[HERE, FAR]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Finder")?;
    let item = item_at(&world, diamonds(5));
    server.save_all().await?;
    item.get_entity().set_pos(AWAY);
    player.get_entity().set_pos(AWAY);
    touch_entities(&world, &player);
    leave(&server, &player).await;
    let copies = file_and_ground(&folder, &server, &player).await?;
    server.shutdown().await;
    assert_eq!(copies, [(0, 5), (5, 0)], "(player file, old chunk)");
    Ok(())
}

/// A player throws a stack, it drifts out of the reach of the player, and another one picks it up and
/// leaves. In vanilla, a crash finds it in both player files.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_thrown_stack_that_another_player_picks_up_far_away_has_one_copy() -> TestResult {
    const FAR: Vector2<i32> = Vector2::new(5, 0);
    const AWAY: Vector3<f64> = Vector3::new(88.5, 65.0, 8.5);
    let (folder, server, world) = started(&[HERE, FAR]).await?;
    let (thrower, _peer) = test_support::java_sound_recipient(&server, &world, "Thrower")?;
    let (finder, _peer) = test_support::java_sound_recipient(&server, &world, "Finder")?;
    thrower.get_entity().set_pos(POS);
    thrower.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    let stack = thrower.inventory().remove_stack(0);
    let item = thrower.spawn_dropped_item(stack, false).ok_or("no item")?;
    item.get_entity().set_pos(AWAY);
    item.set_pickup_delay(0);
    finder.get_entity().set_pos(AWAY);
    touch_entities(&world, &finder);
    leave(&server, &finder).await;
    let ids = [&thrower, &finder].map(|player| player.gameprofile.id);
    let count = async |server: Arc<Server>, _: Arc<World>| {
        Ok((in_file(&server, ids[0])?, in_file(&server, ids[1])?))
    };
    let copies = around_a_save(&folder, &server, count).await?;
    server.shutdown().await;
    assert_eq!(copies, [(5, 0), (0, 5)], "(thrower, finder)");
    Ok(())
}

/// The entities of a chunk unload while its terrain stays loaded, as in a forced chunk. A player
/// dropped a stack there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unloaded_stack_waits_for_the_save_with_its_player() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Thrower")?;
    player.get_entity().set_pos(POS);
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    player.throw_item(player.inventory().remove_stack(0));
    let chunks = std::iter::once(HERE).collect();
    let unloaded = server.saves.unload(&world, chunks).await.len();
    let in_memory = in_entities(&world).await;
    let copies = file_and_ground(&folder, &server, &player).await?;
    server.shutdown().await;
    assert_eq!((unloaded, in_memory), (1, 5));
    assert_eq!(copies, [(5, 0), (0, 5)], "(player file, chunk)");
    Ok(())
}
