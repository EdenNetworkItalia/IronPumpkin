//! The review of the save snapshot: what joins, changes or fails between the request of a save, its
//! copy and its write.

use super::super::fault_tests::break_entity;
use super::*;
use crate::plugin::api::events::player::player_change_world::PlayerChangeWorldEvent;
use std::sync::atomic::Ordering::SeqCst;

pub(super) fn void_world(
    server: &Arc<Server>,
    name: &str,
    dimension: Dimension,
) -> Result<Arc<World>, String> {
    server.create_world_with_generator(name.into(), dimension.clone(), None, |_| {
        Ok(Arc::new(WorldGenerator::Flat(Box::new(
            FlatGenerator::new(Seed(0), dimension, Vec::new(), "minecraft:the_void".into()),
        ))))
    })
}

/// Starts a full save that waits for the end of the tick, runs `during`, then ends the tick.
fn save_all_around<T: Send>(
    server: &Arc<Server>,
    during: impl FnOnce() -> T + Send,
) -> (tokio::task::JoinHandle<Result<(), String>>, T) {
    let handle = tokio::runtime::Handle::current();
    std::thread::scope(|scope| {
        scope
            .spawn(|| {
                let _runtime = handle.enter();
                let serves = server.saves.start_serving(server.simulation_pool.clone());
                let save = {
                    let server = server.clone();
                    handle.spawn(async move { server.save_all().await })
                };
                let start = Instant::now();
                while !server.saves.has_waiting_job() {
                    assert!(start.elapsed() < DEADLINE);
                    std::thread::sleep(Duration::from_millis(1));
                }
                let result = during();
                drop(serves);
                (save, result)
            })
            .join()
            .unwrap()
    })
}

/// A player that joins after the request of a full save and before its copy: the chest that the
/// player used and the player file go to the disk together, or none of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_player_that_joins_while_a_save_waits_for_the_tick_is_in_it() -> TestResult {
    let mut seen = Vec::new();
    for puts in [false, true] {
        let (folder, server, _) = started(&[]).await?;
        let world = void_world(&server, "vault", Dimension::OVERWORLD)?;
        load_here(&world).await;
        let chest = chest_at(&world, AT);
        if !puts {
            chest.set_stack(0, diamonds(5));
        }
        server.save_all().await?;
        let (save, joined) = save_all_around(&server, || {
            let (player, peer) = test_support::java_sound_recipient(&server, &world, "Late")
                .map_err(|e| e.to_string())?;
            player.get_entity().set_pos(POS);
            if puts {
                // The file of the last session, which the join read.
                player.inventory().set_stack(0, diamonds(5));
                let mut data = NbtCompound::new();
                EntityBase::write_nbt(player.as_ref(), &mut data);
                let storage = server.player_data_storage.storage();
                storage
                    .save_player_data(&player.gameprofile.id, data)
                    .map_err(|e| e.to_string())?;
            }
            if puts {
                chest.set_stack(0, player.inventory().remove_stack(0));
            } else {
                player.inventory().set_stack(0, chest.remove_stack(0));
            }
            chest.mark_dirty();
            Ok::<_, String>((player, peer))
        });
        let (player, _peer) = joined?;
        save.await??;

        let (_image, after, _) = after_a_crash(&folder).await?;
        let vault = void_world(&after, "vault", Dimension::OVERWORLD)?;
        let copies = (
            in_file(&after, player.gameprofile.id)?,
            in_terrain(&vault).await,
        );
        after.shutdown().await;
        server.shutdown().await;
        seen.push((puts, copies));
    }
    assert!(
        seen.iter().all(|(_, copies)| copies.0 + copies.1 == 5),
        "(puts, (player file, chest)): {seen:?}"
    );
    Ok(())
}

/// `level.dat` and the points of interest have the state of the snapshot, and a change after it goes
/// into the next save.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_world_info_and_the_points_of_interest_are_the_ones_of_the_snapshot() -> TestResult {
    let (folder, server, world) = started(&[]).await?;
    let portal = |index: i32| BlockPos::new(5000 + index, 64, 5000);
    let change = |index: i32| {
        world.level_info.rcu(|info| {
            let mut info = pumpkin_world::world_info::LevelData::clone(info);
            info.set_pos(index, index);
            info
        });
        world.portal_poi.lock().unwrap().add_portal(portal(index));
    };
    let on_disk = async || -> Result<_, Box<dyn std::error::Error>> {
        let (_image, after, world) = after_a_crash(&folder).await?;
        let spawn = world.level_info.load().spawn_x;
        let portals = [1, 2].map(|index| {
            let mut storage = world.portal_poi.lock().unwrap();
            storage.get_type(&portal(index)).is_some()
        });
        after.shutdown().await;
        Ok((spawn, portals))
    };
    change(1);
    let held = server.saves.hold_writes().await;
    let save = start_save(&server);
    wait_until("the snapshot is taken", || {
        server.saves.queued_writes() == 1
    })
    .await;
    change(2);
    drop(held);
    save.await??;
    let first = on_disk().await?;
    server.save_all().await?;
    let second = on_disk().await?;
    server.shutdown().await;
    assert_eq!(first, (1, [true, false]));
    assert_eq!(second, (2, [true, true]));
    Ok(())
}

/// The chunks of the dragon arena are the ones of the snapshot: a player moved a stack into a chest
/// there after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_dragon_arena_is_written_as_the_snapshot_has_it() -> TestResult {
    let (folder, server, _) = started(&[]).await?;
    let end = void_world(&server, "vault", Dimension::THE_END)?;
    load_here(&end).await;
    let chest = chest_at(&end, AT);
    let (player, _peer) = test_support::java_sound_recipient(&server, &end, "Slayer")?;
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    let fight = end.dragon_fight.as_ref().ok_or("no fight")?;
    fight.lock().unwrap().previously_killed = true;

    let held = server.saves.hold_writes().await;
    let save = start_save(&server);
    wait_until("the snapshot is taken", || {
        server.saves.queued_writes() == 1
    })
    .await;
    chest.set_stack(0, player.inventory().remove_stack(0));
    chest.mark_dirty();
    drop(held);
    save.await??;

    let id = player.gameprofile.id;
    let count = async |server: Arc<Server>, _: Arc<World>| {
        let end = void_world(&server, "vault", Dimension::THE_END)?;
        let killed = {
            let fight = end.dragon_fight.as_ref().ok_or("no fight")?;
            fight.lock().unwrap().previously_killed
        };
        Ok((in_file(&server, id)?, in_terrain(&end).await, killed))
    };
    let copies = around_a_save(&folder, &server, count).await?;
    server.shutdown().await;
    assert_eq!(
        copies,
        [(5, 0, true), (0, 5, true)],
        "(player file, chest, fight)"
    );
    Ok(())
}

/// Panics in the read of the snapshot, outside the write of one entity.
struct Panics(Entity, AtomicBool);

impl EntityBase for Panics {
    fn get_entity(&self) -> &Entity {
        assert!(!self.1.load(SeqCst), "the entity is broken");
        &self.0
    }
    fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
        None
    }
    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// `Server::unload_world` gives the world back after an error, also when its last snapshot panics.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_world_whose_last_snapshot_panics_stays_in_the_server() -> TestResult {
    let (_folder, server, _) = started(&[]).await?;
    let world = void_world(&server, "vault", Dimension::OVERWORLD)?;
    load_here(&world).await;
    let entity = Entity::new(world.clone(), POS, &EntityType::MARKER);
    let broken = Arc::new(Panics(entity, AtomicBool::new(false)));
    assert!(world.spawn_entity(broken.clone()));
    broken.1.store(true, SeqCst);
    let result = server.unload_world("vault").await;
    broken.1.store(false, SeqCst);
    let open = world.admit().is_some();
    let listed = server.worlds.load().iter().any(|w| Arc::ptr_eq(w, &world));
    let closing = world.closing.load(SeqCst);
    let later = server.unload_world("vault").await;
    server.shutdown().await;
    assert!(result.is_err());
    assert!(open, "no player can come into the world");
    later?;
    assert!(
        listed,
        "the unload failed with {result:?}, closing {closing}, and no list has the world"
    );
    Ok(())
}

/// `/save-off` holds the files of all worlds for a backup, so no world unloads.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_unload_of_a_world_leaves_the_files_that_save_off_holds() -> TestResult {
    let (folder, server, _) = started(&[]).await?;
    let world = void_world(&server, "vault", Dimension::OVERWORLD)?;
    let other = void_world(&server, "other", Dimension::OVERWORLD)?;
    load_here(&world).await;
    let chest = chest_at(&world, AT);
    chest.set_stack(0, diamonds(5));
    server.save_all().await?;
    server.set_saving_off(true);
    chest.set_stack(0, diamonds(7));
    chest.mark_dirty();
    let refused = server.unload_world("other").await;
    let listed = server.worlds.load().iter().any(|w| Arc::ptr_eq(w, &other));
    let in_vault = async || {
        crashed(&folder, async |server: Arc<Server>, _: Arc<World>| {
            let vault = void_world(&server, "vault", Dimension::OVERWORLD)?;
            Ok(in_terrain(&vault).await)
        })
        .await
    };
    let held = in_vault().await?;
    server.set_saving_off(false);
    let unloaded = server.unload_world("other").await;
    let saved = in_vault().await?;
    server.shutdown().await;
    assert!(refused.is_err_and(|err| err.contains("/save-off")));
    assert!(listed);
    unloaded?;
    assert_eq!((held, saved), (5, 7));
    Ok(())
}

#[derive(Default)]
struct UnloadsTarget(Mutex<Option<Result<(), String>>>);

impl EventRwHandler<PlayerChangeWorldEvent> for UnloadsTarget {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _event: &'a mut PlayerChangeWorldEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            let result = server.unload_world("vault").await;
            *self.0.lock().unwrap() = Some(result);
        })
    }
}

/// A world unloads while the events of a teleport into it run, or before the teleport: the player
/// stays where it is with all that it holds. A player that is on its way in keeps the world open.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_player_never_enters_a_world_that_left_the_server() -> TestResult {
    for unloads_before in [false, true] {
        let (_folder, server, world) = started(&[HERE]).await?;
        let vault = void_world(&server, "vault", Dimension::OVERWORLD)?;
        load_here(&vault).await;
        let arrival = vault.admit().ok_or("the world lets nobody in")?;
        let refused = server.unload_world("vault").await;
        drop(arrival);
        assert!(refused.is_err_and(|err| err.contains("1 players")));
        assert!(vault.admit().is_some());
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Traveller")?;
        player.inventory().set_stack(0, diamonds(5));
        let boat = board_boat(&world, &player).get_entity().entity_uuid;
        let unloads = Arc::new(UnloadsTarget::default());
        if unloads_before {
            server.unload_world("vault").await?;
        } else {
            server
                .plugin_manager
                .register_blocking::<PlayerChangeWorldEvent, _>(
                    unloads.clone(),
                    EventPriority::Normal,
                    None,
                );
        }
        let teleport = player.teleport_world(vault.clone(), POS, None, None);
        let ended = tokio::time::timeout(Duration::from_secs(20), teleport).await;
        let inside = Arc::ptr_eq(&player.world(), &vault);
        let in_list = |world: &Arc<World>| {
            let players = world.players.load();
            players.iter().any(|other| Arc::ptr_eq(other, &player))
        };
        let lists = (in_list(&world), in_list(&vault));
        let listed = server.worlds.load().iter().any(|w| Arc::ptr_eq(w, &vault));
        let boats = live_copies(&world, boat) + live_copies(&vault, boat);
        let carried = in_inventory(player.inventory().as_ref());
        let unload = unloads.0.lock().unwrap().take();
        server.shutdown().await;
        assert!(ended.is_ok(), "the teleport did not end");
        assert_eq!((listed, inside), (false, false));
        assert_eq!(lists, (true, false));
        assert_eq!((boats, carried), (1, 5));
        assert!(unloads_before || unload.is_some_and(|unload| unload.is_ok()));
        assert!(vault.admit().is_none());
    }
    Ok(())
}

struct Redirects(Arc<World>);

impl EventRwHandler<PlayerChangeWorldEvent> for Redirects {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut PlayerChangeWorldEvent,
    ) -> BoxFuture<'a, ()> {
        event.new_world = self.0.clone();
        Box::pin(async {})
    }
}

/// A plugin sends a respawn to a world that left the server: the player respawns where it is.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_respawn_never_enters_a_world_that_left_the_server() -> TestResult {
    let (_folder, server, _) = started(&[]).await?;
    let nether = void_world(&server, "pit", Dimension::THE_NETHER)?;
    let vault = void_world(&server, "vault", Dimension::OVERWORLD)?;
    server.unload_world("vault").await?;
    server
        .plugin_manager
        .register_blocking::<PlayerChangeWorldEvent, _>(
            Arc::new(Redirects(vault.clone())),
            EventPriority::Normal,
            None,
        );
    let (player, mut peer) = test_support::java_sound_recipient(&server, &nether, "Phoenix")?;
    tokio::spawn(async move { tokio::io::copy(&mut peer, &mut tokio::io::sink()).await });
    player.living_entity.health.store(1.0);
    // No client answers, so the end of the respawn is cut off.
    let respawn = nether.respawn_player(&player, false);
    let _ = tokio::time::timeout(Duration::from_secs(20), respawn).await;
    let lists = [&nether, &vault].map(|world| world.players.load().len());
    let inside = Arc::ptr_eq(&player.world(), &nether);
    let health = player.living_entity.health.load();
    server.shutdown().await;
    assert_eq!((inside, lists), (true, [1, 0]));
    assert!(health > 1.0, "the player did not respawn");
    Ok(())
}

/// A plugin world with the region folder of the layout before 26.1 opens in that folder: the start
/// checks of the main world do not run for it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_plugin_world_of_the_old_layout_opens_in_its_old_folder() -> TestResult {
    let (_folder, server, _) = started(&[]).await?;
    let world = server.try_create_world_with_seed("old".into(), Dimension::OVERWORLD, None)?;
    let root = world.level.level_folder.root_folder.clone();
    drop(world);
    server.unload_world("old").await?;
    std::fs::remove_dir_all(&root)?;
    std::fs::create_dir_all(root.join("region"))?;
    let world = server.try_create_world_with_seed("old".into(), Dimension::OVERWORLD, None)?;
    let opened = world.level.level_folder.dim_folder.clone();
    drop(world);
    server.shutdown().await;
    let beside = root.join("dimensions/minecraft/overworld");
    assert_eq!((opened, beside.exists()), (root, false));
    Ok(())
}

/// A chunk unloads and loads again while its copy waits for the disk. The reader gets the newest
/// state. The disk gets the state of the snapshot, and the newest one with the next save.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chunk_that_loads_while_its_copy_waits_has_its_newest_state() -> TestResult {
    let mut seen = Vec::new();
    for changes in [false, true] {
        let (folder, server, _) = started(&[]).await?;
        let world = void_world(&server, "vault", Dimension::OVERWORLD)?;
        load_here(&world).await;
        let chest = chest_at(&world, AT);
        chest.set_stack(0, diamonds(3));
        server.save_all().await?;
        chest.set_stack(0, diamonds(5));
        chest.mark_dirty();
        let held = server.saves.hold_writes().await;
        let save = {
            let server = server.clone();
            tokio::spawn(async move { server.save_all().await })
        };
        wait_until("the snapshot is taken", || {
            server.saves.queued_writes() == 1
        })
        .await;
        if changes {
            chest.set_stack(0, diamonds(7));
            chest.mark_dirty();
        }
        drop(chest);
        force(&world, false);
        wait_until("the chunk unloads", || {
            world.level.should_unload.store(true, SeqCst);
            world.level.level_channel.notify();
            !world.level.is_chunk_loaded(&HERE)
        })
        .await;
        load_here(&world).await;
        let live = world.get_block_entity(&AT).ok_or("no chest")?;
        let live = in_inventory(live.get_inventory().ok_or("no inventory")?.as_ref());
        drop(held);
        save.await??;
        let mut on_disk = Vec::new();
        for saves in [false, true] {
            if saves {
                server.save_all().await?;
            }
            let (_image, after, _) = after_a_crash(&folder).await?;
            on_disk.push(in_terrain(&void_world(&after, "vault", Dimension::OVERWORLD)?).await);
            after.shutdown().await;
        }
        server.shutdown().await;
        seen.push((live, on_disk));
    }
    assert_eq!(
        seen,
        [(5, vec![5, 5]), (7, vec![5, 7])],
        "(live after the reload, on the disk after this save and after the next one)"
    );
    Ok(())
}

/// `/save-off` holds the server, so a world that a plugin creates later starts no autosave either.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_world_created_under_save_off_starts_no_autosave_of_the_players() -> TestResult {
    let (folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    load_here(&world).await;
    let chest = chest_at(&world, AT);
    chest.set_stack(0, diamonds(5));
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Builder")?;
    server.save_all().await?;
    server.set_saving_off(true);
    void_world(&server, "later", Dimension::OVERWORLD)?;
    player.inventory().set_stack(0, chest.remove_stack(0));
    chest.mark_dirty();
    server.run_autosave().await;
    let held = file_and_vault(&folder, &player).await?;
    server.set_saving_off(false);
    server.run_autosave().await;
    let saved = file_and_vault(&folder, &player).await?;
    server.shutdown().await;
    assert_eq!([held, saved], [(0, 5), (5, 0)], "(player file, chest)");
    Ok(())
}

/// Panics once in the read of a snapshot.
struct PanicsOnce(Entity, Arc<Server>, AtomicBool);

impl EntityBase for PanicsOnce {
    fn get_entity(&self) -> &Entity {
        let panics = self.1.saves.is_inside() && self.2.swap(false, SeqCst);
        assert!(!panics, "the entity is broken");
        &self.0
    }
    fn get_living_entity(&self) -> Option<&crate::entity::living::LivingEntity> {
        None
    }
    fn cast_any(&self) -> &dyn std::any::Any {
        self
    }
}

/// The last snapshot of the server panics as a whole and is taken again, or the code of a mod panics
/// for one entity. The stop writes everything else.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_stop_writes_the_rest_after_a_panic() -> TestResult {
    for whole in [true, false] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
        player.inventory().set_stack(0, diamonds(5));
        let chest = chest_at(&world, AT);
        let cow = entity(&world, &EntityType::COW);
        assert!(world.spawn_entity(cow.clone()));
        let inner = Entity::new(world.clone(), POS, &EntityType::MARKER);
        let once = PanicsOnce(inner, server.clone(), AtomicBool::new(false));
        let once = Arc::new(once);
        assert!(world.spawn_entity(once.clone()));
        server.save_all().await?;
        chest.set_stack(0, player.inventory().remove_stack(0));
        chest.mark_dirty();
        if whole {
            once.2.store(true, SeqCst);
        } else {
            break_entity(Some(cow.get_entity().entity_uuid));
        }
        server.shutdown().await;
        let panicked = !whole || !once.2.load(SeqCst);
        break_entity(None);
        let id = player.gameprofile.id;
        let copies = crashed(&folder, async |server: Arc<Server>, world: Arc<World>| {
            Ok((in_file(&server, id)?, in_terrain(&world).await))
        })
        .await?;
        assert!(panicked);
        assert_eq!(copies, (0, 5), "(player file, chest), whole: {whole}");
    }
    Ok(())
}

/// The unload of a world finds a player and stops. The entities that come in meanwhile are not lost:
/// a stack that a player throws, or the ride of a player that joins.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_world_that_does_not_close_refuses_no_entity() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Stays")?;
    go_away(&player);
    let spawns = tokio::task::spawn_blocking({
        let (server, world) = (server.clone(), world.clone());
        move || {
            let _runtime = server.runtime.enter();
            (0..2000).all(|_| world.spawn_entity(entity(&world, &EntityType::COW)))
        }
    });
    let mut tries = 0;
    while !spawns.is_finished() {
        assert!(server.saves.close_world(&server, &world).await.is_err());
        tries += 1;
    }
    let have_entered = spawns.await?;
    server.shutdown().await;
    assert!(have_entered, "an entity is lost, {tries} tries to close");
    Ok(())
}
