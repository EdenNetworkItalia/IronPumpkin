//! Leaves and unloads, and the paths on which an item reaches a player without a use of its chunk.

use super::*;
use crate::plugin::api::events::entity::entity_death::PlayerDeathEvent;
use pumpkin_inventory::Clearable;
use pumpkin_inventory::player::player_inventory::PlayerInventory;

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

/// Holds the death until the leave keeps the state of the player, at most for the time.
struct HoldsDeath(Duration, Mutex<Option<oneshot::Sender<()>>>);

impl EventRwHandler<PlayerDeathEvent> for HoldsDeath {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _event: &'a mut PlayerDeathEvent,
    ) -> BoxFuture<'a, ()> {
        if let Some(started) = self.1.lock().unwrap().take() {
            let _ = started.send(());
        }
        Box::pin(async move {
            let start = Instant::now();
            while start.elapsed() < self.0
                && server
                    .player_data_storage
                    .players_of_save(server)
                    .1
                    .is_empty()
            {
                tokio::time::sleep(Duration::from_millis(5)).await;
            }
        })
    }
}

/// `/kill` of another player while the killed one, with `held` and 30 levels, leaves. Returns the
/// diamonds of the file and of the ground, and the health and the levels in the file.
async fn killed_beside_its_leave(
    hold: Duration,
    held: ItemStack,
) -> Counted<([(i32, i32); 2], f32, i32)> {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Killed")?;
    player.get_entity().set_pos(POS);
    player.inventory().set_stack(0, held);
    player.set_experience(30, 0.0, 0);
    server.save_all().await?;
    let (started, has_started) = oneshot::channel();
    server
        .plugin_manager
        .register_blocking::<PlayerDeathEvent, _>(
            Arc::new(HoldsDeath(hold, Mutex::new(Some(started)))),
            EventPriority::Normal,
            None,
        );
    let kill = tokio::task::spawn_blocking({
        let (server, player) = (server.clone(), player.clone());
        move || {
            let _runtime = server.runtime.enter();
            server.run_alone_blocking(|| player.kill());
        }
    });
    has_started.await?;
    leave(&server, &player).await;
    kill.await?;
    let copies = file_and_ground(&folder, &server, &player).await?;
    let data = server
        .player_data_storage
        .load_data(&player.gameprofile.id)?
        .ok_or("no player file")?;
    server.shutdown().await;
    let health = data.get_float("Health").ok_or("no health")?;
    Ok((copies, health, data.get_int("XpLevel").ok_or("no level")?))
}

/// In vanilla the server thread runs the command first and then the disconnect. A crash before the
/// next save finds the items of the save before the hit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_death_ends_before_the_leave() -> TestResult {
    let (copies, health, _) = killed_beside_its_leave(Duration::from_secs(1), diamonds(5)).await?;
    assert_eq!(copies, [(5, 0), (0, 5)], "(player file, chunk)");
    assert!(health <= 0.0, "{health}");
    Ok(())
}

/// A handler holds the death longer than a leave waits. A respawn clears the inventory of a dead
/// player, so the player that kept its items is not dead.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_death_that_does_not_end_before_the_leave_takes_nothing() -> TestResult {
    let (copies, health, _) = killed_beside_its_leave(DEADLINE, diamonds(5)).await?;
    assert_eq!(copies, [(5, 0); 2], "(player file, chunk)");
    assert!(health > 0.0, "{health}");
    Ok(())
}

/// The respawn of a dead player clears its experience too, and the death gave none.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_death_that_does_not_end_before_the_leave_keeps_the_experience() -> TestResult {
    let nothing = ItemStack::EMPTY.clone();
    let (_, health, levels) = killed_beside_its_leave(DEADLINE, nothing).await?;
    assert!(health > 0.0, "{health}");
    assert_eq!(levels, 30);
    Ok(())
}

/// A command can hold a player that left. The save has its items already.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_inventory_of_a_player_that_left_does_not_change() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Left")?;
    let inventory = player.inventory();
    let off_hand = PlayerInventory::OFF_HAND_SLOT;
    inventory.set_stack(0, diamonds(5));
    inventory.set_stack(off_hand, diamonds(5));
    let ender_chest = player.ender_chest_inventory();
    ender_chest.set_stack(0, diamonds(5));
    leave(&server, &player).await;
    let taken = [
        ender_chest.remove_stack(0),
        ender_chest.remove_stack_specific(0, 1),
        inventory.remove_stack(0),
        inventory.remove_stack(off_hand),
        inventory.remove_stack_specific(0, 1),
        inventory.remove_stack_specific(off_hand, 1),
    ];
    let updated = [0, off_hand].map(|slot| {
        inventory.update_stack(slot, &mut |stack| {
            stack.decrement(1);
            true
        })
    });
    inventory.set_stack(1, diamonds(1));
    inventory.swap_item();
    inventory.clear();
    let mut given = diamonds(3);
    let is_given = inventory.insert_stack_anywhere(&mut given);
    ender_chest.set_stack(1, diamonds(1));
    ender_chest.clear();
    let live = in_inventory(&**inventory) + in_inventory(&**ender_chest);
    let copies = file_and_ground(&folder, &server, &player).await?;
    server.shutdown().await;
    assert_eq!(taken.map(|stack| stack.item_count), [0; 6]);
    assert_eq!(updated, [false; 2]);
    assert_eq!((is_given, given.item_count, live), (false, 3, 15));
    // The file has the off hand in two places, `equipment` and slot -106.
    assert_eq!(copies, [(0, 0), (20, 0)], "(player file, chunk)");
    Ok(())
}

/// A command that changes the game mode of a player releases its parrots. The save of a player that
/// left has them already.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_parrot_of_a_player_that_left_stays_in_its_file() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let (here, _peer) = test_support::java_sound_recipient(&server, &world, "Here")?;
    let (left, _peer) = test_support::java_sound_recipient(&server, &world, "Left")?;
    let mut parrot = NbtCompound::new();
    parrot.put_string("id", "minecraft:parrot".to_string());
    for player in [&here, &left] {
        player.get_entity().set_pos(POS);
        player.get_entity().on_ground.store(true, Ordering::Relaxed);
        assert!(player.accept_shoulder_parrot(parrot.clone()));
    }
    world.level_time.lock().unwrap().world_age += 100;
    leave(&server, &left).await;
    let released = [&left, &here].map(|player| {
        player.release_shoulders();
        world.entities.load().len()
    });
    let data = server
        .player_data_storage
        .load_data(&left.gameprofile.id)?
        .ok_or("no file")?;
    let is_taken = left.accept_shoulder_parrot(parrot);
    server.shutdown().await;
    assert_eq!((released, is_taken), ([0, 1], false));
    assert!(data.has("ShoulderEntityLeft"));
    Ok(())
}

/// The first save of a stop runs after the last tick, while the tasks of the plugins still run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_without_a_ticker_waits_for_the_call_between_two_ticks() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Mover")?;
    let chest = chest_at(&world, AT);
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    let (taken, is_taken) = oneshot::channel();
    let moved = tokio::task::spawn_blocking({
        let (server, player) = (server.clone(), player.clone());
        move || {
            let _runtime = server.runtime.enter();
            server.run_between_ticks_blocking(|| {
                let stack = player.inventory().remove_stack(0);
                let _ = taken.send(());
                std::thread::sleep(Duration::from_millis(500));
                chest.set_stack(0, stack);
                chest.mark_dirty();
            })
        }
    });
    is_taken.await?;
    server.save_all().await?;
    let copies = file_and_chest(&folder, &server, &player).await?;
    moved.await??;
    server.shutdown().await;
    assert_eq!(copies, [(0, 5); 2], "(player file, chest)");
    Ok(())
}
