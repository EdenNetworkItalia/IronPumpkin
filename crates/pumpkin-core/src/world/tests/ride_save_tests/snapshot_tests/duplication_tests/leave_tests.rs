//! Many players that leave together, and the paths on which an item reaches a player without a use of
//! its chunk.

use super::*;
use crate::world::snapshot::key;
use pumpkin_data::attributes::Attributes;

/// Vanilla saves each player of a proxy that restarts alone. Here a save reads all entities, so the
/// saves of one tick are one pass and one write. The error of a file is the error of its player.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn players_that_leave_in_one_tick_share_one_pass() -> TestResult {
    const PLAYERS: u8 = 12;
    let (_folder, server, world) = started(&[HERE]).await?;
    let (mut players, mut peers) = (Vec::new(), Vec::new());
    for index in 0..PLAYERS {
        let name = format!("Player{index}");
        let (player, peer) = test_support::java_sound_recipient(&server, &world, &name)?;
        player.inventory().set_stack(0, diamonds(index + 1));
        player.remove(true).await;
        players.push(player);
        peers.push(peer);
    }
    let first = players[0].gameprofile.id;
    // Full folders in the place of the file and of its older copy.
    let data = server.player_data_storage.data_path().to_path_buf();
    let blocked = ["dat", "dat_old"].map(|end| data.join(format!("{first}.{end}")));
    for folder in &blocked {
        std::fs::create_dir_all(folder.join("blocked"))?;
    }

    let _serves = server.saves.start_serving(server.simulation_pool.clone());
    let writes = server.saves.hold_writes().await;
    let saves: Vec<_> = players
        .iter()
        .map(|player| {
            let (server, player) = (server.clone(), player.clone());
            tokio::spawn(async move {
                server
                    .player_data_storage
                    .handle_player_leave(&player)
                    .await
            })
        })
        .collect();
    wait_until("all saves wait", || {
        server.saves.waiting_requests() == players.len()
    })
    .await;
    server.simulation_pool.install(|| server.saves.serve());
    let passes = (
        server.saves.queued_writes(),
        server.saves.waiting_requests(),
    );
    drop(writes);
    let mut results = Vec::new();
    for save in saves {
        results.push(save.await?.is_ok());
    }
    let files: Vec<_> = players[1..]
        .iter()
        .map(|player| in_file(&server, player.gameprofile.id))
        .collect::<Result<_, _>>()?;
    server.shutdown().await;
    assert_eq!(passes, (1, 0), "(writes, waiting saves)");
    assert!(!results[0], "the file of the first player is a folder");
    assert!(results[1..].iter().all(|ok| *ok), "{results:?}");
    assert_eq!(files, (2..=i32::from(PLAYERS)).collect::<Vec<_>>());
    Ok(())
}

/// The same for the entity chunks that the players leave: each unload gets its own entities.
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
    wait_until("both unloads wait", || server.saves.waiting_requests() == 2).await;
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

/// A player that left the world and waits for its own save took a stack out of a chest. Each other
/// save that writes the chest has the file of this player too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_during_a_leave_has_the_file_of_the_leaving_player() -> TestResult {
    let mut counts = Vec::new();
    for everything in [false, true] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (leaving, _peer) = test_support::java_sound_recipient(&server, &world, "Leaving")?;
        let (other, _peer) = test_support::java_sound_recipient(&server, &world, "Other")?;
        // As `Server::add_player`. The connection drops it after the save.
        let session = server.online_profiles.claim(leaving.gameprofile.id);
        assert!(
            session
                .as_ref()
                .is_some_and(|session| session.attach(&leaving))
        );
        let chest = chest_at(&world, AT);
        chest.set_stack(0, diamonds(5));
        leaving.get_entity().set_pos(POS);
        other.get_entity().set_pos(POS);
        server.save_all().await?;
        leaving.touch_reach();
        leaving.inventory().set_stack(0, chest.remove_stack(0));
        chest.mark_dirty();
        leaving.remove(true).await;
        if everything {
            server.save_all().await?;
        } else {
            other.touch_reach();
            leave(&server, &other).await;
        }

        let (_image, after, vault) = after_a_crash(&folder).await?;
        counts.push((
            in_file(&after, leaving.gameprofile.id)?,
            in_terrain(&vault).await,
        ));
        after.shutdown().await;
        leaving.save_on_disconnect(&server).await;
        drop(session);
        server.shutdown().await;
    }
    assert_eq!(counts, [(5, 0), (5, 0)], "(player file, chest)");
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
    let stored = in_entities(&world).await;
    item.get_entity().set_pos(AWAY);
    player.get_entity().set_pos(AWAY);
    touch_entities(&world, &player);
    let picked_up = in_inventory(player.inventory().as_ref());
    leave(&server, &player).await;

    let (_image, after, vault) = after_a_crash(&folder).await?;
    let copies = (
        in_file(&after, player.gameprofile.id)?,
        in_entities(&vault).await,
    );
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!((stored, picked_up), (5, 5));
    assert_eq!(copies, (5, 0), "(player file, old chunk)");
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

    let (_image, after, _) = after_a_crash(&folder).await?;
    let copies = (
        in_file(&after, thrower.gameprofile.id)?,
        in_file(&after, finder.gameprofile.id)?,
    );
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!(copies, (0, 5), "(thrower, finder)");
    Ok(())
}

/// An attribute raises the reach of a player, so it can use a chest that is further away.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_longer_reach_touches_more_chunks() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Tall")?;
    player.get_entity().set_pos(POS);
    let far = (key(&world), Vector2::new(2, 0));
    player.touch_reach();
    let normal = player.touched_chunks().contains(&far);
    player
        .living_entity
        .set_attribute_base(&Attributes::BLOCK_INTERACTION_RANGE, 30.0);
    player.touch_reach();
    let long = player.touched_chunks().contains(&far);
    server.shutdown().await;
    assert_eq!((normal, long), (false, true));
    Ok(())
}

/// The entities of a chunk unload while its terrain stays loaded, as in a forced chunk. The player
/// that dropped a stack there goes to the disk soon after it, and not with the next autosave.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_unload_of_a_dropped_stack_takes_its_player_along() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Thrower")?;
    player.get_entity().set_pos(POS);
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    player.throw_item(player.inventory().remove_stack(0));
    player
        .get_entity()
        .set_pos(Vector3::new(4000.5, 64.0, 4000.5));
    let ticker = Ticker::start(&server);
    let unloaded = server
        .saves
        .unload(&world, std::iter::once(HERE).collect())
        .await;
    let start = Instant::now();
    while in_file(&server, player.gameprofile.id)? != 0 {
        assert!(start.elapsed() < DEADLINE, "the player is not saved");
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    ticker.stop();
    let stored = in_entities(&world).await;
    server.shutdown().await;
    assert_eq!((unloaded.len(), stored), (1, 5));
    Ok(())
}
