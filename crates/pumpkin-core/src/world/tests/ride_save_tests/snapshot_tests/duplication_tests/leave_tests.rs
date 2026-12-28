//! Leaves and unloads, and the paths on which an item reaches a player without a use of its chunk.

use super::*;
use crate::entity::experience_orb::ExperienceOrbEntity;
use crate::plugin::api::events::entity::{
    entity_death::PlayerDeathEvent, entity_mount::EntityMountEvent,
};
use crate::plugin::api::events::living::LivingDropsEvent;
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

/// A `/kill` of another player while the killed one, with `held` and 30 levels, leaves.
struct Kill {
    /// How long a handler holds the death at most, until the leave keeps the state of the player or
    /// has returned.
    hold: Duration,
    held: ItemStack,
    /// A listener of `LivingDropsEvent` makes the death hold its drops back.
    listens: bool,
    keeps_inventory: bool,
    /// A mod cannot write the player at its leave.
    is_broken: bool,
}

struct Killed {
    /// The diamonds of the player file and of the ground.
    copies: [(i32, i32); 2],
    /// The health and the levels in the player file.
    health: f32,
    levels: i32,
    /// The experience of the orbs. The handler sets 33.
    orbs: u32,
}

struct HoldsDeath {
    limit: Duration,
    keeps_inventory: bool,
    started: Mutex<Option<oneshot::Sender<()>>>,
    has_left: Arc<AtomicBool>,
}

impl EventRwHandler<PlayerDeathEvent> for HoldsDeath {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        event: &'a mut PlayerDeathEvent,
    ) -> BoxFuture<'a, ()> {
        event.keep_inventory |= self.keeps_inventory;
        event.dropped_exp = 33;
        if let Some(started) = self.started.lock().unwrap().take() {
            let _ = started.send(());
        }
        Box::pin(async move {
            let start = Instant::now();
            while start.elapsed() < self.limit
                && !self.has_left.load(Ordering::SeqCst)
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

struct Listens;

impl EventRwHandler<LivingDropsEvent> for Listens {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        _event: &'a mut LivingDropsEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

impl Kill {
    fn held_for(hold: Duration) -> Self {
        Self {
            hold,
            held: diamonds(5),
            listens: false,
            keeps_inventory: false,
            is_broken: false,
        }
    }

    async fn beside_its_leave(self) -> Counted<Killed> {
        let (folder, server, world) = started(&[HERE]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Killed")?;
        player.get_entity().set_pos(POS);
        player.inventory().set_stack(0, self.held);
        player.set_experience(30, 0.0, 0);
        server.save_all().await?;
        let (started, has_started) = oneshot::channel();
        let has_left = Arc::new(AtomicBool::new(false));
        let handler = HoldsDeath {
            limit: self.hold,
            keeps_inventory: self.keeps_inventory,
            started: Mutex::new(Some(started)),
            has_left: has_left.clone(),
        };
        let plugins = &server.plugin_manager;
        plugins.register_blocking::<PlayerDeathEvent, _>(
            Arc::new(handler),
            EventPriority::Normal,
            None,
        );
        if self.listens {
            plugins.register_blocking::<LivingDropsEvent, _>(
                Arc::new(Listens),
                EventPriority::Normal,
                None,
            );
        }
        let kill = tokio::task::spawn_blocking({
            let (server, player) = (server.clone(), player.clone());
            move || {
                let _runtime = server.runtime.enter();
                server.run_alone_blocking(|| player.kill());
            }
        });
        has_started.await?;
        fault_tests::break_entity(self.is_broken.then_some(player.get_entity().entity_uuid));
        leave(&server, &player).await;
        has_left.store(true, Ordering::SeqCst);
        kill.await?;
        fault_tests::break_entity(None);
        let copies = file_and_ground(&folder, &server, &player).await?;
        let data = server
            .player_data_storage
            .load_data(&player.gameprofile.id)?
            .ok_or("no player file")?;
        let orbs = world
            .entities
            .load()
            .iter()
            .filter_map(|entity| entity.cast_any().downcast_ref::<ExperienceOrbEntity>())
            .map(ExperienceOrbEntity::experience_amount)
            .sum();
        server.shutdown().await;
        Ok(Killed {
            copies,
            health: data.get_float("Health").ok_or("no health")?,
            levels: data.get_int("XpLevel").ok_or("no level")?,
            orbs,
        })
    }
}

/// In vanilla the server thread runs the command first and then the disconnect. A crash before the
/// next save finds the items of the save before the hit.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_death_ends_before_the_leave() -> TestResult {
    for listens in [false, true] {
        let mut kill = Kill::held_for(Duration::from_secs(1));
        kill.listens = listens;
        let killed = kill.beside_its_leave().await?;
        assert_eq!(killed.copies, [(5, 0), (0, 5)], "(file, chunk) {listens}");
        assert!(killed.health <= 0.0, "{}", killed.health);
        assert_eq!(killed.orbs, 33, "{listens}");
    }
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_death_that_keeps_the_inventory_leaves_one_copy() -> TestResult {
    for listens in [false, true] {
        let mut kill = Kill::held_for(Duration::from_secs(1));
        kill.listens = listens;
        kill.keeps_inventory = true;
        let killed = kill.beside_its_leave().await?;
        assert_eq!(killed.copies, [(5, 0); 2], "(file, chunk) {listens}");
        assert!(killed.health <= 0.0, "{}", killed.health);
        assert_eq!((killed.levels, killed.orbs), (30, 0), "{listens}");
    }
    Ok(())
}

/// A handler holds the death longer than a leave waits. A respawn clears the inventory and the
/// experience of a dead player, so the player that kept them is not dead.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_death_that_does_not_end_before_the_leave_takes_nothing() -> TestResult {
    for listens in [false, true] {
        let mut kill = Kill::held_for(DEADLINE);
        kill.listens = listens;
        let killed = kill.beside_its_leave().await?;
        assert_eq!(killed.copies, [(5, 0); 2], "(file, chunk) {listens}");
        assert!(killed.health > 0.0, "{}", killed.health);
        assert_eq!((killed.levels, killed.orbs), (30, 0), "{listens}");
    }
    Ok(())
}

/// The same for a player that has only experience.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_death_that_does_not_end_before_the_leave_keeps_the_experience() -> TestResult {
    let mut kill = Kill::held_for(DEADLINE);
    kill.held = ItemStack::EMPTY.clone();
    let killed = kill.beside_its_leave().await?;
    assert!(killed.health > 0.0, "{}", killed.health);
    assert_eq!((killed.levels, killed.orbs), (30, 0));
    Ok(())
}

/// The same, and a mod breaks the first copy of the player. The death has ended when the next save
/// makes another one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_death_beside_a_leave_that_a_mod_breaks_takes_nothing() -> TestResult {
    let mut kill = Kill::held_for(DEADLINE);
    kill.is_broken = true;
    let killed = kill.beside_its_leave().await?;
    assert_eq!(killed.copies, [(5, 0); 2], "(player file, chunk)");
    assert!(killed.health > 0.0, "{}", killed.health);
    assert_eq!((killed.levels, killed.orbs), (30, 0));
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

/// The players leave after the last tick of a stop, while the tasks of the plugins still run.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leave_without_a_ticker_waits_for_the_call_between_two_ticks() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Mover")?;
    let chest = chest_at(&world, AT);
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    let (copied, is_copied) = oneshot::channel();
    let moved = tokio::task::spawn_blocking({
        let (server, player) = (server.clone(), player.clone());
        move || {
            let _runtime = server.runtime.enter();
            server.run_between_ticks_blocking(|| {
                chest.set_stack(0, player.inventory().get_stack(0));
                chest.mark_dirty();
                let _ = copied.send(());
                std::thread::sleep(Duration::from_millis(500));
                player.inventory().remove_stack(0);
            })
        }
    });
    is_copied.await?;
    leave(&server, &player).await;
    let copies = file_and_chest(&folder, &server, &player).await?;
    moved.await??;
    server.shutdown().await;
    assert_eq!(copies, [(5, 0), (0, 5)], "(player file, chest)");
    Ok(())
}

/// What can be taken out of a session: the stacks of its inventory and of its ender chest, and the
/// parrots that it put into the world.
fn taken_out_of(world: &Arc<World>, player: &Arc<Player>) -> (u8, u8, usize) {
    let stack = player.inventory().remove_stack(0).item_count;
    let stored = player.ender_chest_inventory().remove_stack(0).item_count;
    world.level_time.lock().unwrap().world_age += 100;
    player.release_shoulders();
    let entities = world.entities.load();
    let parrots = entities
        .iter()
        .filter(|entity| entity.get_entity().entity_type == &EntityType::PARROT);
    (stack, stored, parrots.count())
}

/// A mod breaks the leave of a player, so a login is refused. What the last session holds stays
/// closed, also after the next one has its own copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_refused_login_opens_nothing_of_the_last_session() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Leaver")?;
    player.get_entity().set_pos(POS);
    player.get_entity().on_ground.store(true, Ordering::Relaxed);
    player.inventory().set_stack(0, diamonds(5));
    player.ender_chest_inventory().set_stack(0, diamonds(3));
    let mut parrot = NbtCompound::new();
    parrot.put_string("id", "minecraft:parrot".to_string());
    assert!(player.accept_shoulder_parrot(parrot));
    let (client, profile) = (player.client.clone(), player.gameprofile.clone());

    fault_tests::break_entity(Some(player.get_entity().entity_uuid));
    leave(&server, &player).await;
    let after_the_leave = taken_out_of(&world, &player);
    let refused = server.disconnect_all_players_with_profile(profile.id).await;
    let after_the_login = taken_out_of(&world, &player);
    fault_tests::break_entity(None);
    let accepted = server.disconnect_all_players_with_profile(profile.id).await;
    let (joined, _, online) = server
        .add_player(client, profile, None)
        .ok_or("the player did not join")?;
    let after_the_join = taken_out_of(&world, &player);
    let of_the_next = taken_out_of(&world, &joined);
    drop(online);
    server.shutdown().await;
    assert!(refused.is_some() && accepted.is_none());
    assert_eq!(
        [after_the_leave, after_the_login, after_the_join],
        [(0, 0, 0); 3],
        "(stack, ender chest, parrots) of the last session"
    );
    assert_eq!(of_the_next, (5, 3, 1));
    Ok(())
}

/// Takes the first stack out of the vehicle that the player enters.
struct TakesOnMount(Arc<World>, Mutex<Option<u8>>);

impl EventRwHandler<EntityMountEvent> for TakesOnMount {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntityMountEvent,
    ) -> BoxFuture<'a, ()> {
        let vehicle = self.0.get_entity_by_id(event.mount_id);
        let chest = vehicle.and_then(|vehicle| vehicle.get_container_inventory());
        *self.1.lock().unwrap() = chest.map(|chest| chest.remove_stack(0).item_count);
        Box::pin(async {})
    }
}

/// A live boat, and its chest with 5 diamonds.
fn chest_boat(world: &Arc<World>) -> Option<(Arc<dyn EntityBase>, Arc<dyn Inventory>)> {
    let boat = entity(world, &EntityType::OAK_CHEST_BOAT);
    assert!(world.spawn_entity(boat.clone()));
    let chest = boat.get_container_inventory()?;
    chest.set_stack(0, diamonds(5));
    Some((boat, chest))
}

/// A mod can hold the chest of a boat. The chest is closed while the data of the rider have its
/// items: from the leave until the join has ended. The boat of a player that a mod cannot write stays
/// in the world, with an open chest.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_chest_of_a_ride_is_closed_while_the_player_data_have_it() -> TestResult {
    for is_broken in [false, true] {
        let (_folder, server, world) = started(&[HERE]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
        player.get_entity().set_pos(POS);
        let (boat, chest) = chest_boat(&world).ok_or("no chest")?;
        assert!(
            boat.get_entity()
                .add_passenger(boat.clone(), player.clone())
        );
        let uuid = boat.get_entity().entity_uuid;
        fault_tests::break_entity(is_broken.then_some(player.get_entity().entity_uuid));
        leave(&server, &player).await;
        fault_tests::break_entity(None);
        let taken = chest.remove_stack(0).item_count;
        let live = live_copies(&world, uuid);
        if is_broken {
            server.shutdown().await;
            assert_eq!(
                (taken, live),
                (5, 1),
                "(taken, live boats), the mod is broken"
            );
            continue;
        }

        let handler = Arc::new(TakesOnMount(world.clone(), Mutex::new(None)));
        server
            .plugin_manager
            .register_blocking::<EntityMountEvent, _>(handler.clone(), EventPriority::Normal, None);
        let (client, profile) = (player.client.clone(), player.gameprofile.clone());
        let (joined, _, online) = server
            .add_player(client, profile, None)
            .ok_or("the player did not join")?;
        world.announce_player_join(&joined, &server).await;
        let in_the_join = *handler.1.lock().unwrap();
        let boat = joined.get_entity().get_vehicle().ok_or("no boat")?;
        let chest = boat.get_container_inventory().ok_or("no chest")?;
        let after_the_join = chest.remove_stack(0).item_count;
        drop(online);
        server.shutdown().await;
        assert_eq!((taken, live), (0, 0), "(taken, live boats)");
        assert_eq!((in_the_join, after_the_join), (Some(0), 5));
    }
    Ok(())
}

/// The same for a boat that unloads with its chunk. It stays when a mod cannot write it, and when
/// something removes another entity in each try.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_chest_of_an_unloaded_boat_is_closed() -> TestResult {
    for (is_broken, is_disturbed) in [(false, false), (true, false), (false, true)] {
        let (_folder, server, world) = started(&[HERE]).await?;
        let (boat, chest) = chest_boat(&world).ok_or("no chest")?;
        fault_tests::break_entity(is_broken.then_some(boat.get_entity().entity_uuid));
        if is_disturbed {
            let cows: Vec<_> = (0..3).map(|_| entity(&world, &EntityType::COW)).collect();
            // The last entity of the list, so the records of the others are written.
            let last = entity(&world, &EntityType::PIG);
            for entity in cows.iter().chain([&last]) {
                assert!(world.spawn_entity(entity.clone()));
            }
            let last = last.get_entity().entity_uuid;
            let (mut cows, there) = (cows.into_iter(), world.clone());
            fault_tests::on_write(Some(Box::new(move |entity| {
                if entity.entity_uuid == last
                    && let Some(cow) = cows.next()
                {
                    assert!(there.discard_entity(cow.as_ref()));
                }
            })));
        }
        let chunks = std::iter::once(HERE).collect();
        server.saves.unload(&world, chunks).await;
        fault_tests::break_entity(None);
        fault_tests::on_write(None);
        let taken = chest.remove_stack(0).item_count;
        let live = live_copies(&world, boat.get_entity().entity_uuid);
        server.shutdown().await;
        let stays = is_broken || is_disturbed;
        assert_eq!(
            (taken, live),
            if stays { (5, 1) } else { (0, 0) },
            "(taken, live boats), broken: {is_broken}, disturbed: {is_disturbed}"
        );
    }
    Ok(())
}
