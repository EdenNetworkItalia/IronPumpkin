//! The review of the saves of players and chunks: each test crashes the server before and after a
//! save, and counts what the player files and the region files hold.

use super::*;
use crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent;
use crate::plugin::api::events::level::entity::EntityLeaveLevelEvent;
use pumpkin_util::Hand;
use pumpkin_util::text::TextComponent;

/// Out of the chunks around a player at `POS`.
const FAR: Vector2<i32> = Vector2::new(5, 0);
const AWAY: Vector3<f64> = Vector3::new(88.5, 65.0, 8.5);

/// How many items with this id `nbt` holds at any depth.
fn items(nbt: &NbtCompound, id: &str) -> i32 {
    let own = if nbt.get_string("id") == Some(id) {
        nbt.get_int("count").unwrap_or(0)
    } else {
        0
    };
    own + children(nbt).iter().map(|nbt| items(nbt, id)).sum::<i32>()
}

/// How many entities with this UUID `nbt` holds at any depth.
fn copies(nbt: &NbtCompound, uuid: Uuid) -> usize {
    let own = usize::from(nbt.get_uuid("UUID") == Some(uuid));
    own + children(nbt)
        .iter()
        .map(|nbt| copies(nbt, uuid))
        .sum::<usize>()
}

fn children(nbt: &NbtCompound) -> Vec<&NbtCompound> {
    fn of_tag<'a>(tag: &'a NbtTag, found: &mut Vec<&'a NbtCompound>) {
        match tag {
            NbtTag::Compound(compound) => found.push(compound),
            NbtTag::List(list) => list.iter().for_each(|tag| of_tag(tag, found)),
            _ => {}
        }
    }
    let mut found = Vec::new();
    for tag in nbt.child_tags.values() {
        of_tag(tag, &mut found);
    }
    found
}

async fn records_at(world: &Arc<World>, pos: Vector2<i32>) -> Vec<NbtCompound> {
    let chunk = world.level.get_entity_chunk(pos).await;
    chunk.data.lock().unwrap().iter().cloned().collect()
}

async fn entities_at(world: &Arc<World>, pos: Vector2<i32>, id: &str) -> i32 {
    let records = records_at(world, pos).await;
    records.iter().map(|record| items(record, id)).sum()
}

fn file_of(server: &Arc<Server>, player: &Arc<Player>) -> Result<NbtCompound, String> {
    let data = server
        .player_data_storage
        .load_data(&player.gameprofile.id)
        .map_err(|err| err.to_string())?;
    Ok(data.unwrap_or_default())
}

fn no_gravity(item: &Arc<ItemEntity>) {
    item.get_entity()
        .has_no_gravity
        .store(true, Ordering::Relaxed);
}

#[derive(Clone, Copy, Debug)]
enum Trade {
    Throws,
    PicksUp,
}

impl Trade {
    /// The player has 5 diamonds, or they lie in the chunk `HERE`.
    fn prepare(self, world: &Arc<World>, player: &Arc<Player>) {
        player.get_entity().set_pos(Vector3::new(8.5, 65.0, 8.5));
        match self {
            Self::Throws => player.inventory().set_stack(0, diamonds(5)),
            Self::PicksUp => drop(item_at(world, diamonds(5))),
        }
    }

    /// (player file, chunk) before and after the save that follows [`Self::run`].
    const fn copies(self) -> [(i32, i32); 2] {
        match self {
            Self::Throws => [(5, 0), (0, 5)],
            Self::PicksUp => [(0, 5), (5, 0)],
        }
    }

    fn run(self, world: &Arc<World>, player: &Arc<Player>) {
        match self {
            Self::Throws => player.throw_item(player.inventory().remove_stack(0)),
            Self::PicksUp => touch_entities(world, player),
        }
    }
}

/// A player boards a boat, rides it to another one and leaves. The other player threw a stack there,
/// or picked one up.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rider_that_leaves_takes_the_players_of_the_chunk_along() -> TestResult {
    for trade in [Trade::Throws, Trade::PicksUp] {
        let (folder, server, world) = started(&[HERE, FAR]).await?;
        let (rider, _peer) = test_support::java_sound_recipient(&server, &world, "Rider")?;
        let (other, _peer) = test_support::java_sound_recipient(&server, &world, "Other")?;
        let boat = entity(&world, &EntityType::OAK_BOAT);
        boat.get_entity().set_pos(AWAY);
        assert!(world.spawn_entity(boat.clone()));
        rider.get_entity().set_pos(AWAY);
        trade.prepare(&world, &other);
        server.save_all().await?;
        assert!(boat.get_entity().add_passenger(boat.clone(), rider.clone()));
        boat.get_entity().set_pos(POS);
        rider.get_entity().set_pos(POS);
        trade.run(&world, &other);
        leave(&server, &rider).await;
        let copies = file_and_ground(&folder, &server, &other).await?;
        server.shutdown().await;
        assert_eq!(copies, trade.copies(), "{trade:?}");
    }
    Ok(())
}

/// A cow walks from a player that leaves to the chunk of another player.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cow_that_adds_a_chunk_to_a_save_brings_its_players() -> TestResult {
    for trade in [Trade::Throws, Trade::PicksUp] {
        let (folder, server, world) = started(&[HERE, FAR]).await?;
        let (leaver, _peer) = test_support::java_sound_recipient(&server, &world, "Leaver")?;
        let (other, _peer) = test_support::java_sound_recipient(&server, &world, "Other")?;
        let cow = entity(&world, &EntityType::COW);
        cow.get_entity().set_pos(AWAY);
        assert!(world.spawn_entity(cow.clone()));
        leaver.get_entity().set_pos(AWAY);
        trade.prepare(&world, &other);
        server.save_all().await?;
        cow.get_entity().set_pos(POS);
        trade.run(&world, &other);
        leave(&server, &leaver).await;
        let copies = file_and_ground(&folder, &server, &other).await?;
        server.shutdown().await;
        assert_eq!(copies, trade.copies(), "{trade:?}");
    }
    Ok(())
}

struct HeldDetach {
    entered: Mutex<Option<oneshot::Sender<()>>>,
    release: Mutex<Option<oneshot::Receiver<()>>>,
}

impl EventRwHandler<EntityLeaveLevelEvent> for HeldDetach {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        _event: &'a mut EntityLeaveLevelEvent,
    ) -> BoxFuture<'a, ()> {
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

/// `Player::teleport_world_with_vehicle` takes the player out of the old world, fires
/// `EntityLeaveLevelEvent` and then adds it to the new one. A save in between has the chest that the
/// player filled, so it needs the file of the player too. Vanilla `ServerPlayer.teleport` is one step
/// of the server thread.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_during_a_change_of_the_world_has_the_file_of_the_player() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Traveller")?;
    player.inventory().set_stack(0, diamonds(5));
    let chest = chest_at(&world, AT);
    server.save_all().await?;
    chest.set_stack(0, player.inventory().remove_stack(0));
    chest.mark_dirty();

    let (entered_tx, entered_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    server
        .plugin_manager
        .register_blocking::<EntityLeaveLevelEvent, _>(
            Arc::new(HeldDetach {
                entered: Mutex::new(Some(entered_tx)),
                release: Mutex::new(Some(release_rx)),
            }),
            EventPriority::Normal,
            None,
        );
    let detach = tokio::spawn({
        let (world, player) = (world.clone(), player.clone());
        async move { world.remove_player(&player, false).await.is_some() }
    });
    entered_rx.await?;
    let copies = file_and_chest(&folder, &server, &player).await?;
    let _ = release_tx.send(());
    assert!(detach.await?);
    server.shutdown().await;
    assert_eq!(copies, [(5, 0), (0, 5)], "(player file, chest)");
    Ok(())
}

/// The menu of a chest boat that another player rides stays open over a save. The boat is in the file
/// of its rider, and the guest takes a stack out of it and leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_click_in_the_menu_of_a_ridden_boat_takes_the_rider_along() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (rider, _peer) = test_support::java_sound_recipient(&server, &world, "Rider")?;
    let (guest, _peer) = test_support::java_sound_recipient(&server, &world, "Guest")?;
    let boat = entity(&world, &EntityType::OAK_CHEST_BOAT);
    assert!(world.spawn_entity(boat.clone()));
    let chest = boat.get_container_inventory().ok_or("no chest")?;
    chest.set_stack(0, diamonds(5));
    rider.get_entity().set_pos(POS);
    guest.get_entity().set_pos(POS);
    assert!(boat.get_entity().add_passenger(boat.clone(), rider.clone()));
    server.save_all().await?;
    guest.inventory().set_stack(0, chest.remove_stack(0));
    leave(&server, &guest).await;
    let ids = [&guest, &rider].map(|player| player.gameprofile.id);
    let count = async |server: Arc<Server>, _: Arc<World>| {
        Ok((in_file(&server, ids[0])?, in_file(&server, ids[1])?))
    };
    let copies = around_a_save(&folder, &server, count).await?;
    server.shutdown().await;
    assert_eq!(
        copies,
        [(0, 5), (5, 0)],
        "(file of the guest, boat in the file of the rider)"
    );
    Ok(())
}

const TRIDENT: &str = "minecraft:trident";

/// Throws the trident of the player, which lands in the chunk `FAR`.
fn throw_trident(server: &Arc<Server>, world: &Arc<World>, player: &Arc<Player>) {
    let stack = player.inventory().get_stack_in_hand(Hand::Right);
    player
        .living_entity
        .set_active_hand(Hand::Right, stack.clone(), 72_000);
    player
        .living_entity
        .item_use_time
        .store(0, Ordering::Relaxed);
    server.item_registry.on_stopped_using(&stack, player);
    let entities = world.entities.load();
    let trident = entities
        .iter()
        .find(|entity| entity.get_entity().entity_type == &EntityType::TRIDENT)
        .expect("no trident");
    trident.get_entity().set_pos(AWAY);
}

/// How many items with this id are in the player file and in the chunk `FAR`, before and after a save.
async fn file_and_far(
    folder: &tempfile::TempDir,
    server: &Arc<Server>,
    player: &Arc<Player>,
    id: &str,
) -> Counted<[(i32, i32); 2]> {
    around_a_save(
        folder,
        server,
        async |server: Arc<Server>, world: Arc<World>| {
            let in_file = items(&file_of(&server, player)?, id);
            Ok((in_file, entities_at(&world, FAR, id).await))
        },
    )
    .await
}

/// A trident lands far from its thrower, which leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_trident_far_from_its_thrower_has_one_copy_after_a_leave() -> TestResult {
    let (folder, server, world) = started(&[HERE, FAR]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Thrower")?;
    player.get_entity().set_pos(POS);
    let trident = ItemStack::new(1, &Item::TRIDENT);
    player.inventory().set_held_item(trident);
    server.save_all().await?;
    throw_trident(&server, &world, &player);
    leave(&server, &player).await;
    let copies = file_and_far(&folder, &server, &player, TRIDENT).await?;
    server.shutdown().await;
    assert_eq!(copies, [(1, 0), (0, 1)], "(player file, chunk)");
    Ok(())
}

/// The chunk where the trident, or a stack that drifted there, is unloads. The file of the player
/// has it until the save that writes the chunk.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_unload_of_a_far_throw_waits_for_the_save_with_its_player() -> TestResult {
    for trident in [true, false] {
        let (folder, server, world) = started(&[HERE, FAR]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Thrower")?;
        player.get_entity().set_pos(POS);
        let (id, stack) = if trident {
            (TRIDENT, ItemStack::new(1, &Item::TRIDENT))
        } else {
            ("minecraft:diamond", diamonds(1))
        };
        player.inventory().set_held_item(stack);
        server.save_all().await?;
        if trident {
            throw_trident(&server, &world, &player);
        } else {
            let stack = player.inventory().remove_stack(0);
            let item = player.spawn_dropped_item(stack, true).ok_or("no item")?;
            item.get_entity().set_pos(AWAY);
        }
        let chunks = std::iter::once(FAR).collect();
        let unloaded = server.saves.unload(&world, chunks).await.len();
        let copies = file_and_far(&folder, &server, &player, id).await?;
        server.shutdown().await;
        assert_eq!(unloaded, 1);
        assert_eq!(copies, [(1, 0), (0, 1)], "(player file, chunk) of {id}");
    }
    Ok(())
}

/// The stacks of a dead player float away before it leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_stacks_of_a_death_have_one_copy_after_a_leave() -> TestResult {
    let (folder, server, world) = started(&[HERE, FAR]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Dead")?;
    player.get_entity().set_pos(POS);
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    player.handle_killed(&TextComponent::text("died"), || {
        crate::plugin::api::events::living::DamageSource {
            damage_type: pumpkin_data::damage::DamageType::PLAYER_ATTACK,
            direct_entity: None,
            causing_entity: None,
            source_position: None,
        }
    });
    let mut dropped = 0;
    for entity in world.entities.load().iter() {
        if entity.get_item_entity().is_some() {
            entity.get_entity().set_pos(AWAY);
            dropped += 1;
        }
    }
    leave(&server, &player).await;
    let copies = file_and_far(&folder, &server, &player, "minecraft:diamond").await?;
    server.shutdown().await;
    assert_eq!(dropped, 1);
    assert_eq!(copies, [(5, 0), (0, 5)], "(player file, chunk)");
    Ok(())
}

/// A parrot leaves the shoulder of its player, or lands on it, and the player leaves the server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_parrot_of_a_shoulder_has_one_copy_after_a_leave() -> TestResult {
    let mut counts = Vec::new();
    for lands in [false, true] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
        player.get_entity().set_pos(POS);
        player.get_entity().on_ground.store(true, Ordering::Relaxed);
        let parrot = entity(&world, &EntityType::PARROT);
        let uuid = parrot.get_entity().entity_uuid;
        let mut record = NbtCompound::new();
        EntityBase::save_nbt_alone(parrot.as_ref(), &mut record);
        record.put_string("id", "minecraft:parrot".to_owned());
        if lands {
            assert!(world.spawn_entity(parrot.clone()));
            server.save_all().await?;
            // As `LandOnShoulderGoal`.
            assert!(player.accept_shoulder_parrot(record));
            parrot.get_entity().remove();
        } else {
            assert!(player.accept_shoulder_parrot(record));
            server.save_all().await?;
            world.level_time.lock().unwrap().world_age += 100;
            player.release_shoulders();
            assert_eq!(live_copies(&world, uuid), 1);
        }
        leave(&server, &player).await;

        let count = async |server: Arc<Server>, world: Arc<World>| {
            let records = records_at(&world, HERE).await;
            let in_chunk: usize = records.iter().map(|record| copies(record, uuid)).sum();
            Ok((copies(&file_of(&server, &player)?, uuid), in_chunk))
        };
        counts.push(around_a_save(&folder, &server, count).await?);
        server.shutdown().await;
    }
    assert_eq!(
        counts,
        [[(1, 0), (0, 1)], [(0, 1), (1, 0)]],
        "(player file, chunk) released, landed"
    );
    Ok(())
}

/// A thrown stack drifts away and goes into a larger one that no player threw. Another player picks
/// that one up and leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_thrown_stack_that_joined_another_one_has_one_copy() -> TestResult {
    let (folder, server, world) = started(&[HERE, FAR]).await?;
    let (thrower, _peer) = test_support::java_sound_recipient(&server, &world, "Thrower")?;
    let (finder, _peer) = test_support::java_sound_recipient(&server, &world, "Finder")?;
    thrower.get_entity().set_pos(POS);
    thrower.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    let stack = thrower.inventory().remove_stack(0);
    let thrown = thrower.spawn_dropped_item(stack, false).ok_or("no item")?;
    let large = item_at(&world, diamonds(10));
    for item in [&thrown, &large] {
        no_gravity(item);
        item.get_entity().velocity.store(Vector3::default());
        item.get_entity().set_pos(AWAY);
        item.set_pickup_delay(0);
    }
    for _ in 0..100 {
        EntityBase::tick(large.as_ref(), large.as_ref(), &server);
    }
    let merged = thrown.get_entity().is_removed();
    finder.get_entity().set_pos(large.get_entity().pos.load());
    touch_entities(&world, &finder);
    leave(&server, &finder).await;

    let ids = [&thrower, &finder].map(|player| player.gameprofile.id);
    let count = async |server: Arc<Server>, _: Arc<World>| {
        Ok((in_file(&server, ids[0])?, in_file(&server, ids[1])?))
    };
    let counts = around_a_save(&folder, &server, count).await?;
    server.shutdown().await;
    assert!(merged, "the stacks did not join");
    assert_eq!(counts, [(5, 0), (0, 15)], "(thrower, finder)");
    Ok(())
}

/// A thrown stack drifts to a hopper far from its player, and the chunk of the hopper unloads.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_hopper_that_took_a_thrown_stack_makes_no_copy() -> TestResult {
    let (folder, server, _) = started(&[]).await?;
    let world = empty_world(&server)?;
    load_here(&world).await;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Thrower")?;
    go_away(&player);
    player.inventory().set_stack(0, diamonds(5));
    let hopper = chest_at(&world, AT);
    server.save_all().await?;
    let stack = player.inventory().remove_stack(0);
    let item = player.spawn_dropped_item(stack, true).ok_or("no item")?;
    item.get_entity().set_pos(POS);
    // As `HopperBlockEntity` with an item above it.
    item.get_entity().remove();
    hopper.set_stack(0, diamonds(5));
    hopper.mark_dirty();
    unload_here(&world).await;
    let unloaded = file_and_vault(&folder, &player).await?;
    asked_save(&server).await;
    let saved = file_and_vault(&folder, &player).await?;
    server.shutdown().await;
    assert_eq!([unloaded, saved], [(5, 0), (0, 5)], "(player file, hopper)");
    Ok(())
}

/// The file of a player does not write once. Its state goes to the second place, and the rest of the
/// save is written. When the second place does not write either, the save changes no file. The next
/// save, which another player starts, writes everything in both cases.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_file_goes_into_the_next_save() -> TestResult {
    for has_second_place in [true, false] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (first, _peer) = test_support::java_sound_recipient(&server, &world, "First")?;
        let (second, _peer) = test_support::java_sound_recipient(&server, &world, "Second")?;
        let chest = chest_at(&world, AT);
        first.inventory().set_stack(0, diamonds(5));
        server.save_all().await?;
        chest.set_stack(0, first.inventory().remove_stack(0));
        chest.mark_dirty();
        let id = first.gameprofile.id;
        let count = async |server: Arc<Server>, world: Arc<World>| {
            Ok((in_file(&server, id)?, in_terrain(&world).await))
        };
        let unblock = full_snapshot_tests::block_file(&server, id)?;
        // A file where the folder has to be.
        let folder_of_second = server.player_data_storage.data_path().join("unwritten");
        if !has_second_place {
            std::fs::write(&folder_of_second, b"")?;
        }
        let failed = server.save_all().await;
        unblock()?;
        if !has_second_place {
            std::fs::remove_file(&folder_of_second)?;
        }
        let after_failure = crashed(&folder, count).await?;
        leave(&server, &second).await;
        asked_save(&server).await;
        let after_next = crashed(&folder, count).await?;
        let second_files = std::fs::read_dir(&folder_of_second).map_or(0, Iterator::count);
        server.shutdown().await;
        assert!(failed.is_err());
        let one_moment = if has_second_place { (0, 5) } else { (5, 0) };
        assert_eq!(
            [after_failure, after_next],
            [one_moment, (0, 5)],
            "(player file, chest), second place: {has_second_place}"
        );
        assert_eq!(second_files, 0, "the own file is newer now");
    }
    Ok(())
}

struct HeldSpawn {
    entered: Mutex<Option<oneshot::Sender<()>>>,
    release: Mutex<Option<oneshot::Receiver<()>>>,
}

impl EventRwHandler<EntitySpawnEvent> for HeldSpawn {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        _event: &'a mut EntitySpawnEvent,
    ) -> BoxFuture<'a, ()> {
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

/// A leave closes the screen on the thread of the connection, beside the ticks. While the event of
/// the drop runs, the stack of the cursor is in no place that a save reads, so the save waits.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_waits_for_the_drop_of_a_leave() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Leaver")?;
    player.get_entity().set_pos(POS);
    for slot in 0..36 {
        let dirt = ItemStack::new(64, &Item::DIRT);
        player.inventory().set_stack(slot, dirt);
    }
    let chest = chest_at(&world, AT);
    chest.set_stack(0, diamonds(5));
    server.save_all().await?;
    {
        let screen = player.player_screen_handler.lock().unwrap();
        *screen.get_behaviour().cursor_stack.lock().unwrap() = chest.remove_stack(0);
    };
    chest.mark_dirty();
    let (entered_tx, entered_rx) = oneshot::channel();
    let (release_tx, release_rx) = oneshot::channel();
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(
            Arc::new(HeldSpawn {
                entered: Mutex::new(Some(entered_tx)),
                release: Mutex::new(Some(release_rx)),
            }),
            EventPriority::Normal,
            None,
        );
    let ticker = Ticker::start(&server);
    let leaving = tokio::spawn({
        let (server, player) = (server.clone(), player.clone());
        async move { leave(&server, &player).await }
    });
    entered_rx.await?;
    let save = start_save(&server);
    tokio::time::sleep(PAUSE).await;
    let waits = !save.is_finished() && server.saves.queued_writes() == 0;
    let _ = release_tx.send(());
    leaving.await?;
    save.await??;
    ticker.stop();
    server.end_autosave().await;
    let id = player.gameprofile.id;
    let counts = crashed(&folder, async |server: Arc<Server>, world: Arc<World>| {
        let in_files = (in_file(&server, id)?, in_terrain(&world).await);
        Ok((in_files, in_entities(&world).await))
    })
    .await?;
    server.shutdown().await;
    assert!(waits, "the save did not wait for the drop");
    assert_eq!(counts, ((0, 0), 5), "((player file, chest), chunk)");
    Ok(())
}

/// A stack on the cursor is in no file, as in vanilla. A leave of another player writes nothing, so
/// the chest of the last save still has it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stack_on_the_cursor_survives_the_leave_of_another_player() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (holder, _peer) = test_support::java_sound_recipient(&server, &world, "Holder")?;
    let (leaver, _peer) = test_support::java_sound_recipient(&server, &world, "Leaver")?;
    let chest = chest_at(&world, AT);
    chest.set_stack(0, diamonds(5));
    server.save_all().await?;
    {
        let screen = holder.player_screen_handler.lock().unwrap();
        *screen.get_behaviour().cursor_stack.lock().unwrap() = chest.remove_stack(0);
    };
    chest.mark_dirty();
    leave(&server, &leaver).await;
    let id = holder.gameprofile.id;
    let counts = crashed(&folder, async |server: Arc<Server>, world: Arc<World>| {
        Ok((in_file(&server, id)?, in_terrain(&world).await))
    })
    .await?;
    server.shutdown().await;
    assert_eq!(counts, (0, 5), "(player file, chest)");
    Ok(())
}

/// Players that leave together write nothing, in a boat each and on foot. The stop writes all of them.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn riders_and_a_stop_share_one_save() -> TestResult {
    const PLAYERS: u8 = 8;
    for rides in [true, false] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (mut players, mut peers, mut boats) = (Vec::new(), Vec::new(), Vec::new());
        for index in 0..PLAYERS {
            let name = format!("Player{index}");
            let (player, peer) = test_support::java_sound_recipient(&server, &world, &name)?;
            player.get_entity().set_pos(POS);
            player.inventory().set_stack(0, diamonds(index + 1));
            if rides {
                boats.push(board_boat(&world, &player).get_entity().entity_uuid);
            }
            players.push(player);
            peers.push(peer);
        }
        server.set_saving_off(true);
        // The rides leave at the end of a tick.
        let ticker = rides.then(|| Ticker::start(&server));
        let leaves: Vec<_> = players
            .iter()
            .map(|player| {
                let (server, player) = (server.clone(), player.clone());
                tokio::spawn(async move { leave(&server, &player).await })
            })
            .collect();
        for leave in leaves {
            leave.await?;
        }
        if let Some(ticker) = ticker {
            ticker.stop();
        }
        let count = async |server: Arc<Server>, _: Arc<World>| {
            let (mut diamonds, mut in_files) = (Vec::new(), 0);
            for player in &players {
                let file = file_of(&server, player)?;
                diamonds.push(in_nbt(&file));
                in_files += boats.iter().map(|boat| copies(&file, *boat)).sum::<usize>();
            }
            Ok((diamonds, in_files))
        };
        let before = crashed(&folder, count).await?;
        server.shutdown().await;
        let after = crashed(&folder, count).await?;
        let all: Vec<_> = (1..=i32::from(PLAYERS)).collect();
        assert_eq!(before, (vec![0; PLAYERS.into()], 0), "(diamonds, boats)");
        assert_eq!(after, (all, boats.len()), "(diamonds, boats)");
    }
    Ok(())
}

// Attacks on the design that found no fault.

/// The first and the second player share a chest, the second and the third one another chest in
/// another world. The save after the leave of the first one has all.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_chain_of_shared_chests_over_two_worlds_is_one_save() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let other = server.create_world("arena".to_owned(), Dimension::OVERWORLD);
    load_test_chunks(&other, &[HERE]);
    other.level.wait_for_tasks().await;
    let (first, _peer) = test_support::java_sound_recipient(&server, &world, "First")?;
    let (second, _peer) = test_support::java_sound_recipient(&server, &world, "Second")?;
    let (third, _peer) = test_support::java_sound_recipient(&server, &other, "Third")?;
    let near = chest_at(&world, AT);
    let far = chest_at(&other, AT);
    near.set_stack(0, diamonds(10));
    for player in [&first, &second, &third] {
        player.get_entity().set_pos(POS);
    }
    server.save_all().await?;
    first.inventory().set_stack(0, diamonds(3));
    near.set_stack(0, diamonds(1));
    // The second one goes to the other world and puts 6 into its chest.
    second.get_entity().set_world(other.clone());
    far.set_stack(0, diamonds(6));
    far.set_stack(0, diamonds(2));
    third.inventory().set_stack(0, diamonds(4));
    second.get_entity().set_world(world.clone());
    leave(&server, &first).await;

    let ids = [&first, &second, &third].map(|player| player.gameprofile.id);
    let count = async |server: Arc<Server>, world: Arc<World>| {
        let arena = server.create_world("arena".to_owned(), Dimension::OVERWORLD);
        Ok([
            in_file(&server, ids[0])?,
            in_file(&server, ids[1])?,
            in_file(&server, ids[2])?,
            in_terrain(&world).await,
            in_terrain(&arena).await,
        ])
    };
    let counts = around_a_save(&folder, &server, count).await?;
    server.shutdown().await;
    assert_eq!(counts, [[0, 0, 0, 10, 0], [3, 0, 4, 1, 2]]);
    Ok(())
}

/// A click between the copy and the write goes with the next save, and a leave beside a save is in it
/// or in the next one.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_during_the_write_goes_with_the_next_save() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
    player.get_entity().set_pos(POS);
    let chest = chest_at(&world, AT);
    chest.set_stack(0, diamonds(5));
    server.save_all().await?;
    let take = |count: u8, left: u8| {
        player.inventory().set_stack(0, diamonds(count));
        chest.set_stack(0, diamonds(left));
        chest.mark_dirty();
    };
    let writes = server.saves.hold_writes().await;
    take(1, 4);
    let mut saves = Vec::new();
    for round in 0..3u8 {
        saves.push(start_save(&server));
        wait_until("the copy", || {
            server.saves.queued_writes() == usize::from(round) + 1
        })
        .await;
        take(round + 2, 3 - round);
    }
    drop(writes);
    for save in saves {
        save.await??;
    }
    let id = player.gameprofile.id;
    let count = async |server: Arc<Server>, world: Arc<World>| {
        Ok((in_file(&server, id)?, in_terrain(&world).await))
    };
    let during = crashed(&folder, count).await?;
    let ((), saved) = tokio::join!(leave(&server, &player), server.save_all());
    saved?;
    let [beside, last] = around_a_save(&folder, &server, count).await?;
    server.shutdown().await;
    assert_eq!((during, last), ((3, 2), (4, 1)), "(player file, chest)");
    assert_eq!(beside.0 + beside.1, 5, "(player file, chest): {beside:?}");
    Ok(())
}

struct SavesOnce(Mutex<Option<oneshot::Sender<Result<(), String>>>>);

impl EventRwHandler<EntitySpawnEvent> for SavesOnce {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _event: &'a mut EntitySpawnEvent,
    ) -> BoxFuture<'a, ()> {
        let done = self.0.lock().unwrap().take();
        Box::pin(async move {
            if let Some(done) = done {
                let _ = done.send(server.save_all().await);
            }
        })
    }
}

/// A plugin saves in an event of the action itself, here `EntitySpawnEvent` of a drop, where the
/// stack is in no place that a save reads. The save runs at the end of the tick.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_in_an_event_of_a_drop_has_the_stack_once() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Dropper")?;
    player.get_entity().set_pos(POS);
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    let (done_tx, done_rx) = oneshot::channel();
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(
            Arc::new(SavesOnce(Mutex::new(Some(done_tx)))),
            EventPriority::Normal,
            None,
        );
    let ticker = Ticker::start(&server);
    let drop_stack = {
        let (server, player) = (server.clone(), player.clone());
        move || {
            let _runtime = server.runtime.enter();
            // As a packet of the player.
            server.run_alone_blocking(|| {
                player.drop_item(player.inventory().remove_stack(0));
            });
        }
    };
    tokio::task::spawn_blocking(drop_stack).await?;
    let saved = done_rx.await?;
    wait_until("the snapshot of the handler", || {
        !server.saves.has_waiting_job()
    })
    .await;
    ticker.stop();
    wait_until("the write", || server.saves.queued_writes() == 0).await;
    drop(server.saves.hold_writes().await);
    let copies = file_and_ground(&folder, &server, &player).await?;
    server.shutdown().await;
    assert!(
        saved.is_err(),
        "the save of the handler ran inside the drop"
    );
    assert_eq!(copies, [(0, 5); 2], "(player file, chunk)");
    Ok(())
}

/// A crash after the unload of a chunk and before the save that writes the player: the player filled
/// a chest there. In the second case a save waits for the writer, and the unloaded chunk is newer
/// than the copy that this save writes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unload_is_not_on_the_disk_before_its_players() -> TestResult {
    for save_waits in [false, true] {
        let (folder, server, _) = started(&[]).await?;
        let world = empty_world(&server)?;
        load_here(&world).await;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
        go_away(&player);
        player.inventory().set_stack(0, diamonds(5));
        let chest = chest_at(&world, AT);
        server.save_all().await?;
        let writes = server.saves.hold_writes().await;
        player.inventory().set_stack(0, diamonds(2));
        chest.set_stack(0, diamonds(3));
        chest.mark_dirty();
        let save = save_waits.then(|| start_save(&server));
        if save_waits {
            wait_until("the copy", || server.saves.queued_writes() == 1).await;
        }
        let _rest = player.inventory().remove_stack(0);
        chest.set_stack(0, diamonds(5));
        chest.mark_dirty();
        unload_here(&world).await;
        world.level.flush_due_regions().await;

        let unloaded = file_and_vault(&folder, &player).await?;
        drop(writes);
        if let Some(save) = save {
            save.await??;
        }
        let first = file_and_vault(&folder, &player).await?;
        asked_save(&server).await;
        let second = file_and_vault(&folder, &player).await?;
        server.shutdown().await;
        let expected = if save_waits { (2, 3) } else { (5, 0) };
        assert_eq!(
            [unloaded, first, second],
            [(5, 0), expected, (0, 5)],
            "(player file, chest) after the unload, after the waiting save, after the next one"
        );
    }
    Ok(())
}
