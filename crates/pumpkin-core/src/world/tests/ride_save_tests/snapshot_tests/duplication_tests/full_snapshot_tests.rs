//! The independent review of the full snapshot: each test names the moment that the files must hold.

use super::*;
use crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent;
use crate::plugin::api::events::level::entity::EntityLeaveLevelEvent;
use crate::server::ironpumpkin::survives;
use pumpkin_util::PermissionLvl;
use pumpkin_util::text::TextComponent;
use tokio::io::AsyncReadExt;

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
pub(super) fn block_file(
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

/// The file of a player does not write, and the server crashes before the next save. The second place
/// has the state of the player, so the file and the chest are both from the failed save.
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
    assert_eq!(counts, (0, 5), "(player file, chest)");
    Ok(())
}

/// The state of a leave is in no file after a failed save, so a later tick saves again. The autosave
/// is off here; with the default it comes after 5 minutes. A state in the second place is safe, and
/// waits for the next save.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_save_is_tried_again() -> TestResult {
    for has_second_place in [false, true] {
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
        let id = player.gameprofile.id;
        let unblock = block_file(&server, id)?;
        // A file where the folder has to be.
        let place = server.player_data_storage.data_path().join("unwritten");
        if !has_second_place {
            std::fs::write(&place, b"")?;
        }
        let failed = server.save_all().await;
        unblock()?;
        if !has_second_place {
            std::fs::remove_file(&place)?;
        }
        // No tick has started a save yet, so the 30 s are over.
        server.tick_saves();
        let again = server.saves.runs_background();
        server.end_autosave().await;
        server.shutdown().await;
        let count = in_file(&server, id)?;
        assert!(asked && failed.is_err());
        assert_eq!(again, !has_second_place, "the save of a later tick");
        assert_eq!(count, 2, "second place: {has_second_place}");
    }
    Ok(())
}

/// The folder of the second files does not read. The save goes on with the own files and reports the
/// folder. A login is refused, because a newer state can be in the folder.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_goes_on_beside_a_folder_that_does_not_read() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
    let chest = chest_at(&world, AT);
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    let place = server.player_data_storage.data_path().join("unwritten");
    std::fs::write(&place, b"")?;
    chest.set_stack(0, player.inventory().remove_stack(0));
    chest.mark_dirty();
    let (client, profile) = (player.client.clone(), player.gameprofile.clone());
    leave(&server, &player).await;
    let saved = server.save_all().await;
    let asks_again = server.saves.is_asked();
    let refused = server
        .add_player(client.clone(), profile.clone(), None)
        .is_none();
    std::fs::remove_file(&place)?;
    let counts = crashed(&folder, async |server: Arc<Server>, world: Arc<World>| {
        Ok((in_file(&server, profile.id)?, in_terrain(&world).await))
    })
    .await?;
    let joined = server.add_player(client, profile.clone(), None).is_some();
    server.shutdown().await;
    let error = saved.err().ok_or("the save reports no error")?;
    assert!(error.contains("unwritten"), "{error}");
    assert!(!asks_again, "all states are in their files");
    assert_eq!(counts, (0, 5), "(player file, chest)");
    assert!(refused && joined, "refused: {refused}, joined: {joined}");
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

/// Panics in the first event.
struct PanicsOnce(AtomicBool);

impl EventRwHandler<EntityLeaveLevelEvent> for PanicsOnce {
    fn handle<'a>(
        &'a self,
        _: &'a Arc<Server>,
        _: &'a mut EntityLeaveLevelEvent,
    ) -> BoxFuture<'a, ()> {
        assert!(self.0.swap(true, Ordering::Relaxed), "a mod in the leave");
        Box::pin(async {})
    }
}

/// The packet loop panics, and then a mod panics in the leave: the player is out of the world, and
/// its next session has the state of the first one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_session_that_panics_leaves_with_its_state() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (first, _peer) = test_support::java_sound_recipient(&server, &world, "Unlucky")?;
    first.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    first.inventory().set_stack(0, diamonds(2));
    server
        .plugin_manager
        .register_blocking::<EntityLeaveLevelEvent, _>(
            Arc::new(PanicsOnce(AtomicBool::new(false))),
            EventPriority::Normal,
            None,
        );
    let packets = survives(async { panic!("a packet handler") }).await;
    assert!(packets.is_none());
    first.end_session(&server, true).await;
    assert!(world.players.load().is_empty());

    let (second, _, online) = server
        .add_player(first.client.clone(), first.gameprofile.clone(), None)
        .ok_or("the player did not join")?;
    let id = second.gameprofile.id;
    assert_eq!(in_inventory(second.inventory().as_ref()), 2);
    second.inventory().set_stack(0, diamonds(7));
    server.save_all().await?;
    let count = crashed(&folder, async |server: Arc<Server>, _| in_file(&server, id)).await?;
    drop(online);
    server.shutdown().await;
    assert_eq!(count, 7);
    Ok(())
}

/// A client that reads nothing holds its player between the change of the world and the end of the
/// teleport. A save there has the new dimension with the new position.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_during_a_teleport_has_the_position_of_the_new_world() -> TestResult {
    let place = Vector3::new(100.5, 70.0, 100.5);
    let (folder, server, world) = started(&[HERE]).await?;
    let nether = review_part1_tests::void_world(&server, "vault", Dimension::THE_NETHER)?;
    let (player, mut peer) = test_support::java_sound_recipient(&server, &world, "Traveller")?;
    player.get_entity().set_pos(POS);
    let id = player.gameprofile.id;
    // More than the connection of the test holds.
    let client = player.client.java().ok_or("no Java client")?;
    client.enqueue_packet_data(vec![0; 200_000].into()).await;
    let teleport = tokio::spawn({
        let (player, nether) = (player.clone(), nether.clone());
        async move { player.teleport_world(nether, place, None, None).await }
    });
    wait_until("the player changes its world", || {
        player.world().uuid == nether.uuid
    })
    .await;
    server.save_all().await?;
    assert!(!teleport.is_finished());
    let saved = crashed(&folder, async |server: Arc<Server>, _| {
        let data = server.player_data_storage.load_data(&id)?;
        let data = data.ok_or("no player file")?;
        let pos = data.get_list("Pos").ok_or("no position")?;
        let dimension = data.get_string("Dimension").ok_or("no dimension")?;
        Ok((dimension.to_string(), pos[0].extract_double()))
    })
    .await?;
    tokio::spawn(async move { tokio::io::copy(&mut peer, &mut tokio::io::sink()).await });
    teleport.await?;
    server.shutdown().await;
    assert_eq!(saved, ("minecraft:the_nether".to_string(), Some(place.x)));
    Ok(())
}

/// A plugin deletes a chunk with a chest under `/save-off`. The chunk is missing in the memory at
/// once, and on the disk from the next save on.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_deleted_chunk_leaves_the_disk_with_the_next_save() -> TestResult {
    let (folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    load_here(&world).await;
    chest_at(&world, AT).set_stack(0, diamonds(3));
    server.save_all().await?;
    assert!(!world.delete_chunk(HERE).await, "a loaded chunk stays");
    unload_here(&world).await;
    let on_disk = async |server: Arc<Server>, _: Arc<World>| {
        Ok(empty_world(&server)?.level.is_chunk_stored(HERE).await)
    };

    server.set_saving_off(true);
    assert!(world.delete_chunk(HERE).await);
    assert!(!world.delete_chunk(HERE).await, "the chunk is gone");
    let held = crashed(&folder, on_disk).await?;
    server.set_saving_off(false);
    server.save_all().await?;
    let saved = crashed(&folder, on_disk).await?;
    load_here(&world).await;
    let chest = world.get_block_entity(&AT);
    server.shutdown().await;
    assert_eq!((held, saved), (true, false));
    assert!(chest.is_none());
    Ok(())
}

/// A player has a place on the disk neither for its file nor for its second file, so the save changes
/// no file at all, also not the one of another player. The other files keep their marks, and the next
/// save writes them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_that_ends_at_the_players_keeps_every_change() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
    let (other, _other_peer) = test_support::java_sound_recipient(&server, &world, "Other")?;
    let other_id = other.gameprofile.id;
    let chest = chest_at(&world, AT);
    let portal = |index: i32| BlockPos::new(5000 + index, 64, 5000);
    let change = |index: u8| {
        let value = i32::from(index);
        other.inventory().set_stack(0, diamonds(index));
        chest.set_stack(0, diamonds(index));
        chest.mark_dirty();
        world.set_custom_data("plugin", "value", NbtTag::Int(value));
        world.portal_poi.lock().unwrap().add_portal(portal(value));
        world.level_info.rcu(|info| {
            let mut info = pumpkin_world::world_info::LevelData::clone(info);
            info.set_pos(value, value);
            info
        });
    };
    let on_disk = async |server: Arc<Server>, world: Arc<World>| {
        let has_second_portal = {
            let mut portals = world.portal_poi.lock().unwrap();
            portals.get_type(&portal(2)).is_some()
        };
        Ok((
            in_file(&server, other_id)?,
            in_terrain(&world).await,
            in_entities(&world).await,
            world.get_custom_data("plugin", "value"),
            has_second_portal,
            world.level_info.load().spawn_x,
        ))
    };
    change(1);
    server.save_all().await?;
    let before = crashed(&folder, on_disk).await?;
    change(2);
    item_at(&world, diamonds(3));

    let unblock = block_file(&server, player.gameprofile.id)?;
    let second = server.player_data_storage.data_path().join("unwritten");
    std::fs::write(&second, b"")?;
    let failed = server.save_all().await;
    unblock()?;
    std::fs::remove_file(&second)?;
    let after_failure = crashed(&folder, on_disk).await?;
    let next = server.save_all().await;
    let after_next = crashed(&folder, on_disk).await?;
    server.shutdown().await;
    assert!(failed.is_err() && next.is_ok(), "{failed:?}, {next:?}");
    assert_eq!(before, (1, 1, 0, Some(NbtTag::Int(1)), false, 1));
    assert_eq!(after_failure, before);
    assert_eq!(after_next, (2, 2, 3, Some(NbtTag::Int(2)), true, 2));
    Ok(())
}

/// Two files of players and one of the world stay blocked over some autosaves. An operator hears of
/// each one once, and once more when it writes again.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_operator_hears_once_of_a_blocked_file() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let (operator, mut peer) = test_support::java_sound_recipient(&server, &world, "Operator")?;
    operator.permission_lvl.store(PermissionLvl::Four);
    let sent = Arc::new(Mutex::new(Vec::new()));
    let reader = tokio::spawn({
        let sent = sent.clone();
        async move {
            let mut bytes = vec![0; 65536];
            while let Ok(read @ 1..) = peer.read(&mut bytes).await {
                sent.lock().unwrap().extend_from_slice(&bytes[..read]);
            }
        }
    });
    let count = |text: &str| {
        let sent = sent.lock().unwrap();
        String::from_utf8_lossy(&sent).matches(text).count()
    };
    let mut players = Vec::new();
    for name in ["First", "Second"] {
        players.push(test_support::java_sound_recipient(&server, &world, name)?);
    }
    let ids = [0, 1].map(|index: usize| players[index].0.gameprofile.id);
    server.save_all().await?;

    let first = block_file(&server, ids[0])?;
    let region = world.level.level_folder.entities_folder.join("r.0.0.mca");
    std::fs::create_dir(&region)?;
    assert!(world.spawn_entity(entity(&world, &EntityType::COW)));
    server.run_autosave().await;
    let second = block_file(&server, ids[1])?;
    for _ in 0..3 {
        server.run_autosave().await;
    }
    first()?;
    for _ in 0..2 {
        server.run_autosave().await;
    }
    second()?;
    std::fs::remove_dir(&region)?;
    server.run_autosave().await;
    operator.send_system_message(&TextComponent::text("the end"));
    wait_until("the operator has all messages", || count("the end") == 1).await;
    let heard = ids.map(|id| {
        let blocked = count(&format!("The server cannot save the data of {id}"));
        (
            blocked,
            count(&format!("The server saves the data of {id} again")),
        )
    });
    let of_the_world = (
        count("The server cannot save the world in"),
        count("The server saves the world in"),
    );
    let of_all = (count("The server cannot save"), count("The server saves"));
    server.shutdown().await;
    reader.abort();
    assert_eq!(heard, [(1, 1); 2], "(blocked, writes again)");
    assert_eq!(of_the_world, (1, 1));
    assert_eq!(of_all, (3, 3));
    Ok(())
}
