//! The states that wait in memory for the next save: a player that left and a chunk that unloaded. A
//! join and a load take them from there, and the files stay as the last save wrote them.

use super::*;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::potion::Effect;
use pumpkin_world::chunk_system::ChunkLoading;

/// The diamonds that the player carries and in its ender chest, its column, and the level of its speed.
fn state_of(player: &Arc<Player>) -> (i32, i32, [f64; 2], Option<u8>) {
    let effects = player.living_entity.active_effects.lock().unwrap();
    let speed = effects.get(&StatusEffect::SPEED);
    let speed = speed.map(|effect| effect.amplifier);
    // The seat of the vehicle gives the height.
    let pos = player.get_entity().pos.load();
    (
        in_inventory(player.inventory().as_ref()),
        in_inventory(player.ender_chest_inventory().as_ref()),
        [pos.x, pos.z],
        speed,
    )
}

/// A player leaves and comes back before the next save, two times. It has the state of its leave and
/// one boat each time, and the files have the state of the last save.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_join_before_the_save_takes_the_state_of_the_leave() -> TestResult {
    for held in [false, true] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (first, _peer) = test_support::java_sound_recipient(&server, &world, "Returner")?;
        first.get_entity().set_pos(POS);
        first.inventory().set_stack(0, diamonds(1));
        server.save_all().await?;
        server.set_saving_off(held);
        let id = first.gameprofile.id;
        let boat = board_boat(&world, &first).get_entity().entity_uuid;
        let count = async |server: Arc<Server>, world: Arc<World>| {
            let file = server.player_data_storage.load_data(&id)?;
            let ride = file.as_ref().and_then(saved_ride);
            let boats = (
                ride.is_some_and(|ride| holds(ride, boat)),
                records_on_disk(&world, HERE, boat).await,
            );
            Ok((file.as_ref().map_or(0, in_nbt), boats))
        };

        let mut player = first;
        let mut session = None;
        for round in 1..=2u8 {
            player.inventory().set_stack(0, diamonds(10 * round));
            player.ender_chest_inventory().set_stack(3, diamonds(round));
            player.living_entity.add_effect(Effect {
                effect_type: &StatusEffect::SPEED,
                duration: 10_000,
                amplifier: round,
                ambient: false,
                show_particles: true,
                show_icon: true,
                blend: false,
            });
            let vehicle = player.get_entity().get_vehicle().ok_or("no boat")?;
            let place = POS.add_raw(f64::from(round), 0.0, 0.0);
            vehicle.get_entity().set_pos(place);
            player.get_entity().set_pos(place);
            let left = state_of(&player);
            leave(&server, &player).await;
            drop(session.take());
            assert_eq!(live_copies(&world, boat), 0, "round {round}");

            let (client, profile) = (player.client.clone(), player.gameprofile.clone());
            let join = || server.add_player(client.clone(), profile.clone(), None);
            let (joined, _, online) = join().ok_or("the player did not join")?;
            // Another session of the same account while this one is online.
            assert!(join().is_none());
            world.announce_player_join(&joined, &server).await;
            assert_eq!(state_of(&joined), left, "round {round}");
            assert_eq!(live_copies(&world, boat), 1, "round {round}");
            assert!(joined.get_entity().has_vehicle(), "round {round}");
            assert_eq!(
                crashed(&folder, count).await?,
                (1, (false, 0)),
                "the files changed, round {round}"
            );
            (player, session) = (joined, Some(online));
        }
        server.set_saving_off(false);
        asked_save(&server).await;
        let online = crashed(&folder, count).await?;
        leave(&server, &player).await;
        drop(session);
        let left = around_a_save(&folder, &server, count).await?;
        server.shutdown().await;
        // 20 in the inventory and 2 in the ender chest.
        let whole = (22, (true, 0));
        assert_eq!((online, left), (whole, [whole; 2]), "/save-off: {held}");
    }
    Ok(())
}

/// A chunk unloads with a changed chest and a cow that walked into it, and loads again, two times
/// before the next save. Memory has the newest state, and the disk has the one of the last save.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chunk_that_loads_before_the_save_has_its_newest_state() -> TestResult {
    // The generation of a nearer chunk would keep `HERE` loaded.
    const FAR: Vector2<i32> = Vector2::new(20, 0);
    for held in [false, true] {
        let (folder, server, _) = started(&[]).await?;
        let world = empty_world(&server)?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
        go_away(&player);
        player.inventory().set_stack(0, diamonds(5));
        world.set_chunk_forced_for_test(FAR, true);
        load_here(&world).await;
        let run_until = async |what: &str, done: &dyn Fn() -> bool| {
            server.delay_asked_saves();
            let ticker = Ticker::start(&server);
            wait_until(what, done).await;
            ticker.stop();
        };
        run_until("the entities load", &|| {
            [HERE, FAR]
                .iter()
                .all(|pos| world.level.are_entities_loaded(*pos))
        })
        .await;
        chest_at(&world, AT);
        let cow = entity(&world, &EntityType::COW);
        let uuid = cow.get_entity().entity_uuid;
        cow.get_entity().set_pos(Vector3::new(328.5, 64.0, 8.5));
        cow.get_entity()
            .has_no_gravity
            .store(true, Ordering::Relaxed);
        assert!(world.spawn_entity(cow));
        server.run_autosave().await;
        server.set_saving_off(held);
        let id = player.gameprofile.id;
        let count = async |server: Arc<Server>, _: Arc<World>| {
            let vault = empty_world(&server)?;
            Ok((
                in_file(&server, id)?,
                in_terrain(&vault).await,
                records_on_disk(&vault, HERE, uuid).await
                    + records_on_disk(&vault, FAR, uuid).await,
            ))
        };
        let saved = crashed(&folder, count).await?;

        for round in 1..=2u8 {
            let chest = world.get_block_entity(&AT).ok_or("no chest")?;
            let chest = chest.get_inventory().ok_or("no inventory")?;
            assert_eq!(in_inventory(chest.as_ref()), i32::from(round) - 1);
            chest.set_stack(0, diamonds(round));
            chest.mark_dirty();
            player.inventory().set_stack(0, diamonds(5 - round));
            let walker = live_entity(&world, uuid).ok_or("no cow")?;
            walker.get_entity().set_pos(POS);
            drop((chest, walker));

            unload_here(&world).await;
            run_until("the cow unloads", &|| live_copies(&world, uuid) == 0).await;
            assert_eq!(crashed(&folder, count).await?, saved, "round {round}");
            load_here(&world).await;
            run_until("the cow is live again", &|| live_copies(&world, uuid) == 1).await;
        }
        let loaded = crashed(&folder, count).await?;
        server.set_saving_off(false);
        server.run_autosave().await;
        let last = crashed(&folder, count).await?;
        server.shutdown().await;
        assert_eq!(saved, (5, 0, 1), "(player file, chest, cows)");
        assert_eq!(loaded, saved, "/save-off: {held}");
        assert_eq!(last, (3, 2, 1), "/save-off: {held}");
    }
    Ok(())
}

/// The stop writes a player that left and a chunk that unloaded, also under `/save-off`, as vanilla.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_stop_writes_the_waiting_leaves_and_unloads() -> TestResult {
    for held in [false, true] {
        let (folder, server, _) = started(&[]).await?;
        let world = empty_world(&server)?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
        go_away(&player);
        player.inventory().set_stack(0, diamonds(5));
        load_here(&world).await;
        let chest = chest_at(&world, AT);
        server.save_all().await?;
        server.set_saving_off(held);
        player.inventory().set_stack(0, diamonds(2));
        chest.set_stack(0, diamonds(3));
        chest.mark_dirty();
        unload_here(&world).await;
        leave(&server, &player).await;
        let before = file_and_vault(&folder, &player).await?;
        server.shutdown().await;
        let after = file_and_vault(&folder, &player).await?;
        assert_eq!([before, after], [(5, 0), (2, 3)], "/save-off: {held}");
    }
    Ok(())
}

/// Without an autosave, a leave and an unload still start a save. `/save-off` holds it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leave_and_an_unload_start_a_save_without_an_autosave() -> TestResult {
    for unloads in [false, true] {
        let folder = tempfile::tempdir()?;
        let server = test_support::server_with(&folder, |config| {
            config.world.autosave_ticks = 0;
        })
        .await?;
        let world = empty_world(&server)?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
        go_away(&player);
        player.inventory().set_stack(0, diamonds(5));
        load_here(&world).await;
        let chest = chest_at(&world, AT);
        server.save_all().await?;
        player.inventory().set_stack(0, diamonds(2));
        chest.set_stack(0, diamonds(3));
        chest.mark_dirty();
        if unloads {
            unload_here(&world).await;
        } else {
            leave(&server, &player).await;
        }
        server.set_saving_off(true);
        server.tick_saves();
        let under_save_off = server.saves.runs_background();
        server.set_saving_off(false);
        let before = file_and_vault(&folder, &player).await?;
        asked_save(&server).await;
        let after = file_and_vault(&folder, &player).await?;
        // The next one waits for 30 s.
        leave(&server, &player).await;
        server.tick_saves();
        let again = server.saves.runs_background();
        server.shutdown().await;
        assert_eq!((under_save_off, again), (false, false));
        assert_eq!([before, after], [(5, 0), (2, 3)], "unloads: {unloads}");
    }
    Ok(())
}

/// An error of the disk kept the plugin data of the world from loading, so no save writes it. It asks
/// for no save either.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn unreadable_plugin_data_starts_no_save() -> TestResult {
    let (folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    world.set_custom_data("bank", "slot", bank(5));
    server.save_all().await?;
    let file = world
        .level
        .level_folder
        .dim_folder
        .join("pumpkin_dimension_data.nbt");
    server.unload_world("vault").await?;
    drop(world);
    let good = std::fs::read(&file)?;
    std::fs::remove_file(&file)?;
    std::fs::create_dir(&file)?;
    let world = empty_world(&server)?;
    world.set_custom_data("bank", "slot", bank(3));
    let before = server.saves.is_asked();
    let saved = server.save_all().await;
    let after = server.saves.is_asked();
    server.shutdown().await;
    let kept = file.is_dir();
    std::fs::remove_dir(&file)?;
    std::fs::write(&file, good)?;
    let bank = crashed(&folder, async |server: Arc<Server>, _| {
        Ok(in_bank(&empty_world(&server)?))
    })
    .await?;
    assert_eq!((before, after), (false, false));
    assert!(saved.is_err_and(|err| err.contains("plugin data")));
    assert_eq!((kept, bank), (true, 5));
    Ok(())
}

/// The resident memory of this process in bytes.
fn resident() -> usize {
    let statm = std::fs::read_to_string("/proc/self/statm").unwrap_or_default();
    let pages = statm.split_whitespace().nth(1);
    pages.and_then(|pages| pages.parse().ok()).unwrap_or(0) * 4096
}

/// Prints how many unloaded chunks wait for a save, and their memory, while players fly in straight
/// lines over new terrain with an elytra and rockets. Run it alone in an optimized build.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, not a check"]
#[expect(clippy::print_stdout, reason = "the measurement is the output")]
async fn memory_of_the_waiting_chunks_of_a_flight() -> TestResult {
    const PLAYERS: i32 = 50;
    const VIEW: u8 = 10;
    const BLOCKS_PER_SECOND: f64 = 33.5;
    const MIB: usize = 1 << 20;
    let flight = Duration::from_secs(30);
    let level_of_view = ChunkLoading::get_level_from_view_distance(VIEW);
    for held in [false, true] {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        server.set_saving_off(held);
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let level = world.level.clone();
        let move_to = |old: Option<i32>, new: i32| {
            let mut loading = level.chunk_loading.lock().unwrap();
            for player in 0..PLAYERS {
                let row = player * (2 * i32::from(VIEW) + 6);
                loading.add_ticket(Vector2::new(new, row), level_of_view);
                if let Some(old) = old {
                    loading.remove_ticket(Vector2::new(old, row), level_of_view);
                }
            }
            loading.send_change();
        };
        let ticker = Ticker::start(&server);
        move_to(None, 0);
        let (start, mut at) = (Instant::now(), 0);
        let (mut most, mut last, mut starts) = ((0, 0, 0), 0, 0);
        while start.elapsed() < flight {
            let chunk = (start.elapsed().as_secs_f64() * BLOCKS_PER_SECOND / 16.0) as i32;
            if chunk > at {
                move_to(Some(at), chunk);
                level.should_unload.store(true, Ordering::Relaxed);
                level.level_channel.notify();
                at = chunk;
            }
            tokio::time::sleep(Duration::from_millis(20)).await;
            let waiting = level.waiting_chunks();
            starts += usize::from(waiting < last);
            last = waiting;
            most = most.max((waiting, level.loaded_chunks.len(), resident() / MIB));
        }
        let (waiting, loaded, memory) = most;
        println!(
            "/save-off: {held}. At most {waiting} chunks wait, with {loaded} loaded and {memory} MiB resident, {starts} saves in {flight:?}"
        );
        let real: Vec<_> = level
            .loaded_chunks
            .iter()
            .take(1000)
            .map(|chunk| chunk.value().clone())
            .collect();
        let before = resident();
        let copies: Vec<_> = real.iter().map(|chunk| chunk.copy_for_save()).collect();
        let memory = resident().saturating_sub(before) / copies.len().max(1);
        println!("  one copy of real terrain: {} KiB", memory / 1024);
        drop((copies, real));
        ticker.stop();
        let start = Instant::now();
        server.shutdown().await;
        println!("  the stop writes the rest in {:?}", start.elapsed());
    }
    Ok(())
}
