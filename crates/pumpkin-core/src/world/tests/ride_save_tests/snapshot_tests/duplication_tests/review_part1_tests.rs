//! The review of the save snapshot: what joins, changes or fails between the request of a save, its
//! copy and its write.

use super::*;
use crate::plugin::api::events::player::player_change_world::PlayerChangeWorldEvent;
use std::sync::atomic::Ordering::SeqCst;

fn void_world(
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
            player.touch_reach();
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
        let marks = player.touched_chunks().len();

        let (_image, after, _) = after_a_crash(&folder).await?;
        let vault = void_world(&after, "vault", Dimension::OVERWORLD)?;
        let copies = (
            in_file(&after, player.gameprofile.id)?,
            in_terrain(&vault).await,
        );
        after.shutdown().await;
        server.shutdown().await;
        seen.push((puts, copies, marks));
    }
    assert!(
        seen.iter().all(|(_, copies, _)| copies.0 + copies.1 == 5),
        "(puts, (player file, chest), marks of touched chunks left): {seen:?}"
    );
    Ok(())
}

/// The arena of the dragon has a change, so its chunks are written with the fight. They must be the
/// ones of the snapshot: a player moved a stack into a chest there after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_dragon_arena_is_written_as_the_snapshot_has_it() -> TestResult {
    let mut seen = Vec::new();
    for revision in [0, 1] {
        let (folder, server, _) = started(&[]).await?;
        let end = void_world(&server, "vault", Dimension::THE_END)?;
        load_here(&end).await;
        let chest = chest_at(&end, AT);
        let (player, _peer) = test_support::java_sound_recipient(&server, &end, "Slayer")?;
        player.get_entity().set_pos(POS);
        player.inventory().set_stack(0, diamonds(5));
        server.save_all().await?;
        // As `ArenaUpdate::begin`.
        end.dragon_fight
            .as_ref()
            .ok_or("no fight")?
            .lock()
            .unwrap()
            .arena_revision = revision;

        let held = server.saves.hold_writes().await;
        let save = {
            let server = server.clone();
            tokio::spawn(async move { server.save_all().await })
        };
        wait_until("the snapshot is taken", || {
            server.saves.queued_writes() == 1
        })
        .await;
        player.touch_reach();
        chest.set_stack(0, player.inventory().remove_stack(0));
        chest.mark_dirty();
        drop(held);
        save.await??;

        let (_image, after, _) = after_a_crash(&folder).await?;
        let vault = void_world(&after, "vault", Dimension::THE_END)?;
        let copies = (
            in_file(&after, player.gameprofile.id)?,
            in_terrain(&vault).await,
        );
        after.shutdown().await;
        server.shutdown().await;
        seen.push((revision, copies));
    }
    assert!(
        seen.iter().all(|(_, copies)| copies.0 + copies.1 == 5),
        "(arena revision, (player file, chest)): {seen:?}"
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
    let listed = server.worlds.load().iter().any(|w| Arc::ptr_eq(w, &world));
    let closing = world.closing.load(SeqCst);
    server.shutdown().await;
    assert!(result.is_err());
    assert!(
        listed,
        "the unload failed with {result:?}, closing {closing}, and no list has the world"
    );
    Ok(())
}

/// `/save-off` holds the files of all worlds for a backup. The unload of another world leaves them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_unload_of_a_world_leaves_the_files_that_save_off_holds() -> TestResult {
    let (folder, server, _) = started(&[]).await?;
    let world = void_world(&server, "vault", Dimension::OVERWORLD)?;
    void_world(&server, "other", Dimension::OVERWORLD)?;
    load_here(&world).await;
    let chest = chest_at(&world, AT);
    chest.set_stack(0, diamonds(5));
    server.save_all().await?;
    for world in server.worlds.load().iter() {
        world.level.save_enabled.store(false, SeqCst);
    }
    chest.set_stack(0, diamonds(7));
    chest.mark_dirty();
    server.unload_world("other").await?;

    let (_image, after, _) = after_a_crash(&folder).await?;
    let on_disk = in_terrain(&void_world(&after, "vault", Dimension::OVERWORLD)?).await;
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!(on_disk, 5, "the unload wrote a region file under /save-off");
    Ok(())
}

struct UnloadsTarget;

impl EventRwHandler<PlayerChangeWorldEvent> for UnloadsTarget {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _event: &'a mut PlayerChangeWorldEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            server.unload_world("vault").await.unwrap();
        })
    }
}

/// A world that unloads while the events of a teleport into it run takes no player any more.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_player_never_enters_a_world_that_left_the_server() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let vault = void_world(&server, "vault", Dimension::OVERWORLD)?;
    load_here(&vault).await;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Traveller")?;
    server
        .plugin_manager
        .register_blocking::<PlayerChangeWorldEvent, _>(
            Arc::new(UnloadsTarget),
            EventPriority::Normal,
            None,
        );
    let teleport = player.teleport_world(vault.clone(), POS, None, None);
    let ended = tokio::time::timeout(Duration::from_secs(20), teleport).await;
    let inside = Arc::ptr_eq(&player.world(), &vault) || !vault.players.load().is_empty();
    let listed = server.worlds.load().iter().any(|w| Arc::ptr_eq(w, &vault));
    server.shutdown().await;
    assert_eq!(
        (listed, inside, ended.is_ok()),
        (false, false, true),
        "(the server has the world, the player is in it, the teleport ended)"
    );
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
/// state, and so does the disk at the end.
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
        let (_image, after, _) = after_a_crash(&folder).await?;
        let on_disk = in_terrain(&void_world(&after, "vault", Dimension::OVERWORLD)?).await;
        after.shutdown().await;
        server.shutdown().await;
        seen.push((live, on_disk));
    }
    assert_eq!(
        seen,
        [(5, 5), (7, 7)],
        "(live after the reload, on the disk)"
    );
    Ok(())
}

/// A world that a plugin creates under `/save-off` does not start the autosave of the player files
/// again, while the chests of the held worlds stay old.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_world_created_under_save_off_starts_no_autosave_of_the_players() -> TestResult {
    let mut seen = Vec::new();
    for creates in [false, true] {
        let (folder, server, _) = started(&[]).await?;
        let world = void_world(&server, "vault", Dimension::OVERWORLD)?;
        load_here(&world).await;
        let chest = chest_at(&world, AT);
        chest.set_stack(0, diamonds(5));
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Builder")?;
        player.get_entity().set_pos(POS);
        server.save_all().await?;
        for world in server.worlds.load().iter() {
            world.level.save_enabled.store(false, SeqCst);
        }
        if creates {
            void_world(&server, "later", Dimension::OVERWORLD)?;
        }
        player.touch_reach();
        player.inventory().set_stack(0, chest.remove_stack(0));
        chest.mark_dirty();
        server.run_autosave().await;

        let (_image, after, _) = after_a_crash(&folder).await?;
        let vault = void_world(&after, "vault", Dimension::OVERWORLD)?;
        let copies = (
            in_file(&after, player.gameprofile.id)?,
            in_terrain(&vault).await,
        );
        after.shutdown().await;
        server.shutdown().await;
        seen.push((creates, copies));
    }
    assert!(
        seen.iter().all(|(_, copies)| copies.0 + copies.1 == 5),
        "(created a world, (player file, chest)): {seen:?}"
    );
    Ok(())
}
