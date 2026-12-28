//! The states that wait in memory for the next save: a player that left and a chunk that unloaded. A
//! join and a load take them from there, and the files stay as the last save wrote them.

use super::*;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::potion::Effect;
use pumpkin_world::chunk_system::ChunkLoading;
use pumpkin_world::level::SyncChunk;
use rustc_hash::FxHashSet;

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

/// The bytes that one of `count` copies of these chunks takes.
fn memory_of_a_copy(chunks: &[SyncChunk], count: usize) -> usize {
    let copies = || -> Vec<_> {
        let chunks = chunks.iter().cycle().take(count);
        chunks.map(|chunk| chunk.copy_for_save()).collect()
    };
    // The first ones fill the free memory of the process.
    let first = copies();
    let before = resident();
    let second = copies();
    let bytes = resident().saturating_sub(before);
    drop((first, second));
    bytes / count
}

/// Prints the memory and the write of 4096 chunks of real terrain. Run it alone in an optimized build.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, not a check"]
#[expect(clippy::print_stdout, reason = "the measurement is the output")]
async fn memory_and_write_of_real_terrain() -> TestResult {
    const REAL: i32 = 4096;
    let (_folder, server, world) = started(&[]).await?;
    let mut terrain = Vec::new();
    for index in 0..16 {
        let pos = Vector2::new(index * 8, 0);
        terrain.push(world.level.get_or_fetch_chunk(pos, Clone::clone).await);
    }
    let bytes = memory_of_a_copy(&terrain, REAL as usize);
    let chunks: Vec<SyncChunk> = (0..REAL)
        .map(|index| {
            let mut chunk = terrain[index as usize % terrain.len()].copy_for_save();
            (chunk.x, chunk.z) = (1000 + index % 64, index / 64);
            chunk.mark_dirty(true);
            Arc::new(chunk)
        })
        .collect();
    let start = Instant::now();
    let queued = world.level.queue_terrain(&chunks, false);
    world.level.write_terrain(queued).await?;
    println!(
        "real terrain: {} KiB for a chunk, {REAL} chunks are written in {:?}",
        bytes / 1024,
        start.elapsed()
    );
    server.shutdown().await;
    Ok(())
}

/// Prints how many unloaded chunks wait for a save while players fly in straight lines with an elytra
/// and rockets. The world is empty: it loads as fast as they fly, which real terrain does not. As a
/// client, a player waits at the border of a chunk that is not loaded. Run it alone in an optimized
/// build.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
#[ignore = "a measurement, not a check"]
#[expect(clippy::print_stdout, reason = "the measurement is the output")]
async fn waiting_chunks_of_a_flight() -> TestResult {
    const PLAYERS: usize = 50;
    const VIEW: u8 = 10;
    const BLOCKS_PER_SECOND: f64 = 33.5;
    let flight = Duration::from_secs(20);
    let level_of_view = ChunkLoading::get_level_from_view_distance(VIEW);
    // The areas of two players do not touch.
    let place = |player: usize, chunk: i32| Vector2::new(chunk, player as i32 * 32);

    for held in [false, true] {
        let (_folder, server, _) = started(&[]).await?;
        server.set_saving_off(held);
        let world = empty_world(&server)?;
        let level = world.level.clone();
        let load = |changes: &[(usize, Option<i32>, i32)]| {
            let mut loading = level.chunk_loading.lock().unwrap();
            for (player, old, new) in changes {
                loading.add_ticket(place(*player, *new), level_of_view);
                if let Some(old) = old {
                    loading.remove_ticket(place(*player, *old), level_of_view);
                }
            }
            loading.send_change();
            drop(loading);
            level.should_unload.store(true, Ordering::Relaxed);
            level.level_channel.notify();
        };
        let ticker = Ticker::start(&server);
        load(&(0..PLAYERS).map(|p| (p, None, 0)).collect::<Vec<_>>());
        let is_loaded = |player, chunk| level.loaded_chunks.contains_key(&place(player, chunk));
        let area = PLAYERS * (2 * usize::from(VIEW) + 1).pow(2);
        wait_until("the players join", || level.loaded_chunks.len() >= area).await;

        let mut flown = [0.0; PLAYERS];
        let (start, mut last_step) = (Instant::now(), Instant::now());
        let (mut seen, mut most, mut last) = (FxHashSet::default(), 0, 0);
        let mut saves = Vec::new();
        while start.elapsed() < flight {
            tokio::time::sleep(Duration::from_millis(20)).await;
            let step = last_step.elapsed().as_secs_f64() * BLOCKS_PER_SECOND / 16.0;
            last_step = Instant::now();
            let mut changes = Vec::new();
            for (player, flown) in flown.iter_mut().enumerate() {
                let (old, new) = (*flown as i32, (*flown + step) as i32);
                if old == new || is_loaded(player, new) {
                    *flown += step;
                }
                if old != *flown as i32 {
                    changes.push((player, Some(old), new));
                }
            }
            if !changes.is_empty() {
                load(&changes);
            }
            seen.extend(level.loaded_chunks.iter().map(|chunk| *chunk.key()));
            let waiting = level.waiting_chunks();
            if waiting < last {
                saves.push((start.elapsed().as_millis(), last));
            }
            last = waiting;
            most = most.max(waiting);
        }
        let unloaded = seen.len() - level.loaded_chunks.len();
        flown.sort_unstable_by(f64::total_cmp);
        let blocks = [0, PLAYERS / 2, PLAYERS - 1].map(|i| (flown[i] * 16.0) as i32);
        println!(
            "/save-off: {held}. Flown blocks (least, median, most): {blocks:?} in {flight:?}, load {}",
            std::fs::read_to_string("/proc/loadavg")
                .unwrap_or_default()
                .trim()
        );
        println!(
            "  {} full chunks were loaded, {unloaded} of them unloaded",
            seen.len()
        );
        // The generation leaves unfinished chunks around the full ones, and they wait too.
        println!(
            "  at most {most} chunks wait, full and unfinished. Saves (ms, waiting chunks): {saves:?}"
        );
        ticker.stop();
        server.shutdown().await;
    }
    Ok(())
}
