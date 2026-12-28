//! The independent review of the full snapshot: each test names the moment that the files must hold.

use super::*;
use crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent;

/// Holds the first event until the test releases it.
struct HoldsFirst {
    entered: Mutex<Option<oneshot::Sender<()>>>,
    release: Mutex<Option<oneshot::Receiver<()>>>,
}

impl HoldsFirst {
    fn new() -> (Arc<Self>, oneshot::Receiver<()>, oneshot::Sender<()>) {
        let (entered_tx, entered_rx) = oneshot::channel();
        let (release_tx, release_rx) = oneshot::channel();
        let handler = Self {
            entered: Mutex::new(Some(entered_tx)),
            release: Mutex::new(Some(release_rx)),
        };
        (Arc::new(handler), entered_rx, release_tx)
    }

    fn hold(&self) -> BoxFuture<'_, ()> {
        let entered = self.entered.lock().unwrap().take();
        let release = self.release.lock().unwrap().take();
        Box::pin(async move {
            if let Some(entered) = entered {
                let _ = entered.send(());
            }
            if let Some(release) = release {
                let _ = release.await;
            }
        })
    }
}

impl EventRwHandler<EntitySpawnEvent> for HoldsFirst {
    fn handle<'a>(&'a self, _: &'a Arc<Server>, _: &'a mut EntitySpawnEvent) -> BoxFuture<'a, ()> {
        self.hold()
    }
}

impl EventRwHandler<WorldSaveEvent> for HoldsFirst {
    fn handle<'a>(&'a self, _: &'a Arc<Server>, _: &'a mut WorldSaveEvent) -> BoxFuture<'a, ()> {
        self.hold()
    }
}

/// Puts a full folder in the place of the file of the player and of its older copy, until the
/// result runs.
fn block_file(
    server: &Arc<Server>,
    player: Uuid,
) -> Result<impl FnOnce() -> std::io::Result<()>, std::io::Error> {
    let data = server.player_data_storage.data_path().to_path_buf();
    let paths = ["dat", "dat_old"].map(|end| {
        (
            data.join(format!("{player}.{end}")),
            data.join(format!("aside_{end}")),
        )
    });
    for (path, aside) in &paths {
        let _ = std::fs::rename(path, aside);
        std::fs::create_dir_all(path.join("blocked"))?;
    }
    Ok(move || {
        for (path, aside) in &paths {
            std::fs::remove_dir_all(path)?;
            let _ = std::fs::rename(aside, path);
        }
        Ok(())
    })
}

/// The entity region does not write in a save. Later a player throws a stack, and the chunk unloads.
/// The retry of the failed write must not put the later records on the disk without the player.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_retry_of_an_entity_chunk_writes_no_later_moment() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Thrower")?;
    player.get_entity().set_pos(POS);
    player.inventory().set_stack(0, diamonds(5));
    let cow = entity(&world, &EntityType::COW);
    assert!(world.spawn_entity(cow));
    let entities = world.level.level_folder.entities_folder.clone();
    let mode = std::fs::metadata(&entities)?.permissions();
    std::fs::set_permissions(&entities, std::fs::Permissions::from_mode(0o555))?;
    if std::fs::write(entities.join("probe"), b"").is_ok() {
        // No mode stops root.
        return Ok(());
    }
    let failed = server.save_all().await;

    player.throw_item(player.inventory().remove_stack(0));
    let unloaded = server.saves.unload(&world, std::iter::once(HERE).collect());
    let unloaded = unloaded.await.len();
    std::fs::set_permissions(&entities, mode)?;
    // The chunk system does this each second.
    world.level.flush_due_regions().await;
    let id = player.gameprofile.id;
    let counts = crashed(&folder, async |server: Arc<Server>, world: Arc<World>| {
        Ok((in_file(&server, id)?, in_entities(&world).await))
    })
    .await?;
    server.shutdown().await;
    assert!(failed.is_err(), "the save did not fail");
    assert_eq!(unloaded, 2, "the cow and the stack");
    assert_eq!(counts, (5, 0), "(player file, chunk)");
    Ok(())
}

/// A tick that takes longer than 3 s takes a part of a stack. An unload that ran beside it would read
/// the stack before that and remove it from the world after it, so the unload waits for the tick.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unload_beside_a_long_tick_does_not_copy_a_stack() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Finder")?;
    player.get_entity().set_pos(Vector3::new(8.5, 65.0, 8.5));
    player.inventory().set_stack(0, diamonds(62));
    for slot in 1..36 {
        let dirt = ItemStack::new(64, &Item::DIRT);
        player.inventory().set_stack(slot, dirt);
    }
    item_at(&world, diamonds(5));
    // Its read comes after the one of the stack.
    let cow = entity(&world, &EntityType::COW);
    let last = cow.get_entity().entity_uuid;
    assert!(world.spawn_entity(cow));

    let (touch, touches) = std::sync::mpsc::channel::<()>();
    let (touched, done) = std::sync::mpsc::channel();
    let (started, ready) = std::sync::mpsc::channel();
    let ticker = {
        let (server, world, player) = (server.clone(), world.clone(), player.clone());
        std::thread::spawn(move || {
            let _runtime = server.runtime.enter();
            let _serves = server.saves.start_serving(server.simulation_pool.clone());
            started.send(()).unwrap();
            // The long tick reaches the player.
            if touches.recv().is_ok() {
                touch_entities(&world, &player);
                let _ = touched.send(());
            }
        })
    };
    ready.recv()?;
    let mut once = Some(touch.clone());
    fault_tests::on_write(Some(Box::new(move |entity| {
        if entity.entity_uuid == last
            && let Some(touch) = once.take()
        {
            let _ = touch.send(());
            let _ = done.recv_timeout(Duration::from_secs(5));
        }
    })));
    let unload = {
        let (server, world) = (server.clone(), world.clone());
        let chunks = std::iter::once(HERE).collect();
        tokio::spawn(async move { server.saves.unload(&world, chunks).await })
    };
    tokio::time::sleep(Duration::from_secs(4)).await;
    let _ = touch.send(());
    unload.await?;
    fault_tests::on_write(None);
    ticker.join().unwrap();
    let counts = (
        in_inventory(player.inventory().as_ref()),
        in_entities(&world).await,
    );
    server.shutdown().await;
    assert_eq!(counts, (64, 3), "(player, chunk) of 67 diamonds");
    Ok(())
}

/// The file of a player does not write, and the server crashes before the next save.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_player_file_and_the_chest_have_one_moment() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
    let chest = chest_at(&world, AT);
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    chest.set_stack(0, player.inventory().remove_stack(0));
    chest.mark_dirty();
    let id = player.gameprofile.id;
    let unblock = block_file(&server, id)?;
    let failed = server.save_all().await;
    unblock()?;
    let counts = crashed(&folder, async |server: Arc<Server>, world: Arc<World>| {
        Ok((in_file(&server, id)?, in_terrain(&world).await))
    })
    .await?;
    server.shutdown().await;
    assert!(failed.is_err());
    assert_eq!(counts, (5, 0), "(player file, chest)");
    Ok(())
}

/// The state of a leave still waits after a failed save, so a later tick saves again. The autosave is
/// off here; with the default it comes after 5 minutes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_save_is_tried_again() -> TestResult {
    let folder = tempfile::tempdir()?;
    let server = test_support::server_with(&folder, |config| {
        config.world.autosave_ticks = 0;
    })
    .await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Leaver")?;
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    player.inventory().set_stack(0, diamonds(2));
    leave(&server, &player).await;
    let asked = server.saves.is_asked();
    let unblock = block_file(&server, player.gameprofile.id)?;
    let failed = server.save_all().await;
    unblock()?;
    // No tick has started a save yet, so the 30 s are over.
    server.tick_saves();
    let again = server.saves.runs_background();
    server.end_autosave().await;
    server.shutdown().await;
    assert!(asked && failed.is_err());
    assert!(again, "the state of the leave waits, and no save comes");
    Ok(())
}

/// `/save-off`, then `/save-all flush`, then a backup copies the folder: nothing changes a file until
/// `/save-on`. An autosave has started before, and a plugin still handles its event.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_autosave_from_before_save_off_writes_nothing_after_it() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
    let chest = chest_at(&world, AT);
    player.inventory().set_stack(0, diamonds(5));
    let (handler, entered, release) = HoldsFirst::new();
    server
        .plugin_manager
        .register_blocking::<WorldSaveEvent, _>(handler, EventPriority::Normal, None);
    server.autosave_at_next_tick();
    server.tick_saves();
    entered.await?;
    server.set_saving_off(true);
    server.save_all().await?;
    let id = player.gameprofile.id;
    let count = async |server: Arc<Server>, world: Arc<World>| {
        Ok((in_file(&server, id)?, in_terrain(&world).await))
    };
    let flushed = crashed(&folder, count).await?;
    chest.set_stack(0, player.inventory().remove_stack(0));
    chest.mark_dirty();
    let _ = release.send(());
    server.end_autosave().await;
    let later = crashed(&folder, count).await?;
    server.shutdown().await;
    assert_eq!([flushed, later], [(5, 0); 2], "(player file, chest)");
    Ok(())
}

/// The ticker has ended, and a command still runs: its stack is in no place that a save reads.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_first_save_of_the_stop_waits_for_a_command() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Dropper")?;
    player.get_entity().set_pos(POS);
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    let (handler, entered, release) = HoldsFirst::new();
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(handler, EventPriority::Normal, None);
    let command = {
        let (server, player) = (server.clone(), player.clone());
        tokio::task::spawn_blocking(move || {
            let _runtime = server.runtime.enter();
            server.run_alone_blocking(|| {
                player.drop_item(player.inventory().remove_stack(0));
            });
        })
    };
    entered.await?;
    let mut save = start_save(&server);
    let ended = tokio::time::timeout(Duration::from_secs(2), &mut save).await;
    let id = player.gameprofile.id;
    let counts = crashed(&folder, async |server: Arc<Server>, world: Arc<World>| {
        Ok((in_file(&server, id)?, in_entities(&world).await))
    })
    .await?;
    let _ = release.send(());
    command.await?;
    if ended.is_err() {
        save.await??;
    }
    server.shutdown().await;
    assert_eq!(counts, (5, 0), "(player file, chunk)");
    Ok(())
}

/// The task of a connection panics in a packet handler: nothing takes the player out of the server.
/// The player joins again, and the saves write the new session.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_player_whose_task_panicked_does_not_win_over_its_next_session() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (first, _peer) = test_support::java_sound_recipient(&server, &world, "Ghost")?;
    first.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    let id = first.gameprofile.id;
    // The panic drops the claim of the profile, and nothing else.
    let joined = server.add_player(first.client.clone(), first.gameprofile.clone(), None);
    let Some((second, _, online)) = joined else {
        server.shutdown().await;
        return Ok(());
    };
    second.inventory().set_stack(0, diamonds(9));
    server.save_all().await?;
    let count = crashed(&folder, async |server: Arc<Server>, _| in_file(&server, id)).await?;
    drop(online);
    server.shutdown().await;
    assert_eq!(count, 9, "the file has the state of the first session");
    Ok(())
}

/// A chunk that unloads again and again under `/save-off` waits with its newest copy. A generated
/// neighbour waits too, so only the copies of `HERE` count.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chunk_waits_with_its_newest_copy_only() -> TestResult {
    let (_folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    server.set_saving_off(true);
    for round in 0..4 {
        load_here(&world).await;
        let block = [Block::STONE, Block::DIRT][round % 2].default_state.id;
        world.set_block_state(&AT, block, BlockFlags::empty());
        unload_here(&world).await;
    }
    let waiting = world.level.queue_terrain(&[], false);
    let copies = waiting.positions().filter(|pos| *pos == HERE).count();
    drop(waiting);
    server.shutdown().await;
    assert_eq!(copies, 1, "copies of one chunk after 4 unloads");
    Ok(())
}

/// A mod panics while the state of a leaving player is written, once. The chest that the player
/// filled is saved, so the player must not keep the stack in its file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leave_that_a_mod_breaks_once_is_saved_later() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Leaver")?;
    let chest = chest_at(&world, AT);
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    chest.set_stack(0, player.inventory().remove_stack(0));
    chest.mark_dirty();
    fault_tests::break_entity(Some(player.get_entity().entity_uuid));
    leave(&server, &player).await;
    fault_tests::break_entity(None);
    let saved = server.save_all().await;
    let id = player.gameprofile.id;
    let counts = crashed(&folder, async |server: Arc<Server>, world: Arc<World>| {
        Ok((in_file(&server, id)?, in_terrain(&world).await))
    })
    .await?;
    server.shutdown().await;
    assert_eq!((counts, saved), ((0, 5), Ok(())), "(player file, chest)");
    Ok(())
}

/// The mod is still broken at the next login: the player waits, and never gets the older file. Once
/// the mod works, the join has the state of the leave, without a save between them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_join_waits_for_a_leave_that_a_mod_breaks() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Leaver")?;
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    player.inventory().set_stack(0, diamonds(2));
    let (client, profile) = (player.client.clone(), player.gameprofile.clone());
    fault_tests::break_entity(Some(player.get_entity().entity_uuid));
    leave(&server, &player).await;
    let refused = server.disconnect_all_players_with_profile(profile.id).await;
    let joined = server.add_player(client.clone(), profile.clone(), None);
    fault_tests::break_entity(None);
    assert!(refused.is_some() && joined.is_none());

    let refused = server.disconnect_all_players_with_profile(profile.id).await;
    assert!(refused.is_none());
    let (joined, _, online) = server
        .add_player(client, profile, None)
        .ok_or("the player did not join")?;
    assert_eq!(in_inventory(joined.inventory().as_ref()), 2);
    drop(online);
    server.shutdown().await;
    Ok(())
}
