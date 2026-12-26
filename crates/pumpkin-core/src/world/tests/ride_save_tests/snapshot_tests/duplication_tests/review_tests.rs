//! The review of the saves of players and chunks: each test crashes the server after one save and
//! counts what the player files and the region files hold.

use super::*;
use crate::plugin::api::events::entity::entity_spawn::EntitySpawnEvent;
use crate::plugin::api::events::level::entity::EntityLeaveLevelEvent;
use crate::world::snapshot::key;
use pumpkin_util::Hand;
use pumpkin_util::text::TextComponent;

/// Out of the reach of a player at `POS`.
const FAR: Vector2<i32> = Vector2::new(5, 0);
const AWAY: Vector3<f64> = Vector3::new(88.5, 65.0, 8.5);
const FAR_AT: BlockPos = BlockPos::new(88, 64, 8);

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
    let records = chunk.data.lock().unwrap().iter().cloned().collect();
    records
}

async fn entities_at(world: &Arc<World>, pos: Vector2<i32>, id: &str) -> i32 {
    let records = records_at(world, pos).await;
    records.iter().map(|record| items(record, id)).sum()
}

/// The diamonds in the block entities that the region file holds for the chunk.
async fn chests_at(world: &Arc<World>, pos: Vector2<i32>) -> i32 {
    let level = &world.level;
    let (sender, mut chunks) = tokio::sync::mpsc::channel(1);
    level
        .chunk_saver
        .fetch_chunks(&level.level_folder, &[pos], sender)
        .await;
    match chunks.recv().await {
        Some(LoadedData::Loaded(chunk)) => {
            let pending = chunk.pending_block_entities.lock().unwrap();
            pending.values().map(in_nbt).sum()
        }
        _ => 0,
    }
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

    fn run(self, world: &Arc<World>, player: &Arc<Player>) {
        match self {
            Self::Throws => player.throw_item(player.inventory().remove_stack(0)),
            Self::PicksUp => touch_entities(world, player),
        }
    }
}

/// A player boards a boat, rides it to another one and leaves. The save writes the chunk where the
/// ride is, as a fallback, with the stacks that the other player threw or without the ones that it
/// picked up there.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_rider_that_leaves_takes_the_players_of_the_chunk_along() -> TestResult {
    let mut counts = Vec::new();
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
        rider.touch_entity(boat.as_ref());
        assert!(boat.get_entity().add_passenger(boat.clone(), rider.clone()));
        boat.get_entity().set_pos(POS);
        rider.get_entity().set_pos(POS);
        trade.run(&world, &other);
        leave(&server, &rider).await;

        let (_image, after, vault) = after_a_crash(&folder).await?;
        counts.push((
            in_file(&after, other.gameprofile.id)?,
            in_entities(&vault).await,
        ));
        after.shutdown().await;
        server.shutdown().await;
    }
    let totals: Vec<_> = counts.iter().map(|(file, chunk)| file + chunk).collect();
    assert_eq!(
        totals,
        [5, 5],
        "(player file, chunk) thrown, picked up: {counts:?}"
    );
    Ok(())
}

/// A cow walks out of a chunk that a leaving player used, to the chunk of another player.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cow_that_adds_a_chunk_to_a_save_brings_its_players() -> TestResult {
    let mut counts = Vec::new();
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
        // Any click.
        leaver.touch_reach();
        leave(&server, &leaver).await;

        let (_image, after, vault) = after_a_crash(&folder).await?;
        counts.push((
            in_file(&after, other.gameprofile.id)?,
            in_entities(&vault).await,
        ));
        after.shutdown().await;
        server.shutdown().await;
    }
    let totals: Vec<_> = counts.iter().map(|(file, chunk)| file + chunk).collect();
    assert_eq!(
        totals,
        [5, 5],
        "(player file, chunk) thrown, picked up: {counts:?}"
    );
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
    let mut counts = Vec::new();
    for everything in [true, false] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Traveller")?;
        // As a join does: the server keeps the player while it is in no world.
        server.initialize_scoreboard(&player);
        let in_server = server.has_scoreboard_recipient(&player);
        player.get_entity().set_pos(POS);
        player.inventory().set_stack(0, diamonds(5));
        let chest = chest_at(&world, AT);
        server.save_all().await?;
        player.touch_reach();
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
        if everything {
            server.save_everything(false).await.result()?;
        } else {
            let request = Request::of_chunks(&server, vec![(key(&world), HERE)]);
            server.saves.save(request).await.result()?;
        }
        let _ = release_tx.send(());
        assert!(detach.await?);

        let (_image, after, vault) = after_a_crash(&folder).await?;
        counts.push((
            in_file(&after, player.gameprofile.id)?,
            in_terrain(&vault).await,
            player.touched_chunks().is_empty(),
            in_server,
        ));
        after.shutdown().await;
        server.shutdown().await;
    }
    let totals: Vec<_> = counts.iter().map(|count| count.0 + count.1).collect();
    assert_eq!(
        totals,
        [5, 5],
        "(player file, chest, no marks, in the server) autosave, eager save: {counts:?}"
    );
    Ok(())
}

/// The menu of a chest boat that another player rides stays open over a save, which clears the marks.
/// The click after it notes the chunks in reach, and the boat is in the file of its rider.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_click_in_the_menu_of_a_ridden_boat_takes_the_rider_along() -> TestResult {
    let mut counts = Vec::new();
    // The first one is the control.
    for save_between in [false, true] {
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
        // As the interaction that opens the menu.
        guest.touch_entity(boat.as_ref());
        if save_between {
            server.save_all().await?;
        }
        // As `Player::on_slot_click`.
        guest.touch_reach();
        guest.inventory().set_stack(0, chest.remove_stack(0));
        leave(&server, &guest).await;

        let (_image, after, _) = after_a_crash(&folder).await?;
        counts.push((
            in_file(&after, guest.gameprofile.id)?,
            in_file(&after, rider.gameprofile.id)?,
        ));
        after.shutdown().await;
        server.shutdown().await;
    }
    assert_eq!(
        counts,
        [(5, 0), (5, 0)],
        "(file of the guest, boat in the file of the rider) control, save between"
    );
    Ok(())
}

/// Prints how long the tick waits for players that leave together, on foot and in a boat each.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn measure_the_tick_when_riders_leave_together() -> TestResult {
    const PLAYERS: usize = 50;
    for rides in [false, true] {
        let (_folder, server, world) = started(&[HERE]).await?;
        for _ in 0..2000 {
            assert!(world.spawn_entity(entity(&world, &EntityType::COW)));
        }
        let (mut players, mut peers) = (Vec::new(), Vec::new());
        for index in 0..PLAYERS {
            let name = format!("Player{index}");
            let (player, peer) = test_support::java_sound_recipient(&server, &world, &name)?;
            player.get_entity().set_pos(POS);
            if rides {
                board_boat(&world, &player);
            }
            players.push(player);
            peers.push(peer);
        }
        let serves = server.saves.start_serving(server.simulation_pool.clone());
        let leaves: Vec<_> = players
            .iter()
            .map(|player| {
                let (server, player) = (server.clone(), player.clone());
                tokio::spawn(async move { leave(&server, &player).await })
            })
            .collect();
        let mut longest = Duration::ZERO;
        while leaves.iter().any(|leave| !leave.is_finished()) {
            tokio::time::sleep(Duration::from_millis(400)).await;
            let start = Instant::now();
            server.simulation_pool.install(|| server.saves.serve());
            longest = longest.max(start.elapsed());
        }
        println!("MEASURED rides={rides}: the longest wait of one tick is {longest:?}");
        drop(serves);
        server.shutdown().await;
    }
    Ok(())
}

const TRIDENT: &str = "minecraft:trident";

/// Throws the trident of the player, which lands in the chunk `FAR`.
fn throw_trident(server: &Arc<Server>, world: &Arc<World>, player: &Arc<Player>) {
    player.touch_reach();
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

/// A trident lands out of the reach of its thrower, which leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leave_writes_the_chunk_where_the_thrown_trident_is() -> TestResult {
    let (folder, server, world) = started(&[HERE, FAR]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Thrower")?;
    player.get_entity().set_pos(POS);
    let trident = ItemStack::new(1, &Item::TRIDENT);
    player.inventory().set_held_item(trident);
    server.save_all().await?;
    let before = items(&file_of(&server, &player)?, TRIDENT);
    throw_trident(&server, &world, &player);
    leave(&server, &player).await;

    let (_image, after, vault) = after_a_crash(&folder).await?;
    let counts = (
        items(&file_of(&after, &player)?, TRIDENT),
        entities_at(&vault, FAR, TRIDENT).await,
    );
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!(before, 1);
    assert_eq!(counts, (0, 1), "(player file, chunk of the trident)");
    Ok(())
}

/// The chunk where the trident, or a stack that drifted there, is unloads. The file of the player
/// still has it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn the_unload_of_a_far_throw_takes_its_player_along() -> TestResult {
    let mut counts = Vec::new();
    // The last one is the control: the player also reached the chunk.
    for (trident, reached) in [(true, false), (false, false), (false, true)] {
        let (_folder, server, world) = started(&[HERE, FAR]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Thrower")?;
        player.get_entity().set_pos(POS);
        let id = if trident {
            TRIDENT
        } else {
            "minecraft:diamond"
        };
        let stack = if trident {
            ItemStack::new(1, &Item::TRIDENT)
        } else {
            diamonds(1)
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
        if reached {
            player.get_entity().set_pos(AWAY);
            player.touch_reach();
            player.get_entity().set_pos(POS);
        }
        let ticker = Ticker::start(&server);
        let chunks = std::iter::once(FAR).collect();
        let unloaded = server.saves.unload(&world, chunks).await.len();
        let start = Instant::now();
        // The search for such players runs each second.
        while items(&file_of(&server, &player)?, id) != 0 && start.elapsed().as_secs() < 5 {
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        ticker.stop();
        counts.push((
            unloaded,
            items(&file_of(&server, &player)?, id),
            entities_at(&world, FAR, id).await,
        ));
        server.shutdown().await;
    }
    assert_eq!(
        counts,
        [(1, 0, 1); 3],
        "(unloaded, player file, chunk) trident, drifted stack, control"
    );
    Ok(())
}

/// The stacks of a dead player float away before it leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_leave_writes_the_chunk_where_the_stacks_of_a_death_are() -> TestResult {
    let (folder, server, world) = started(&[HERE, FAR]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Dead")?;
    player.get_entity().set_pos(POS);
    player.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    player.handle_killed(&TextComponent::text("died"), || unreachable!());
    let mut dropped = 0;
    for entity in world.entities.load().iter() {
        if entity.get_item_entity().is_some() {
            entity.get_entity().set_pos(AWAY);
            dropped += 1;
        }
    }
    leave(&server, &player).await;

    let (_image, after, vault) = after_a_crash(&folder).await?;
    let counts = (
        in_file(&after, player.gameprofile.id)?,
        entities_at(&vault, FAR, "minecraft:diamond").await,
    );
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!(dropped, 1);
    assert_eq!(counts, (0, 5), "(player file, chunk of the stack)");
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

        let (_image, after, vault) = after_a_crash(&folder).await?;
        let records = records_at(&vault, HERE).await;
        counts.push((
            copies(&file_of(&after, &player)?, uuid),
            records.iter().map(|record| copies(record, uuid)).sum(),
        ));
        after.shutdown().await;
        server.shutdown().await;
    }
    assert_eq!(
        counts,
        [(0, 1), (1, 0)],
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

    let (_image, after, _) = after_a_crash(&folder).await?;
    let counts = (
        in_file(&after, thrower.gameprofile.id)?,
        in_file(&after, finder.gameprofile.id)?,
    );
    after.shutdown().await;
    server.shutdown().await;
    assert!(merged, "the stacks did not join");
    assert_eq!(counts, (0, 15), "(thrower, finder)");
    Ok(())
}

/// A thrown stack drifts to a hopper out of the reach of its player, and the eager save writes the
/// hopper.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_eager_save_of_a_hopper_that_took_a_thrown_stack_makes_no_copy() -> TestResult {
    let (folder, server, world) = started(&[HERE, FAR]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Thrower")?;
    player.get_entity().set_pos(POS);
    player.inventory().set_stack(0, diamonds(5));
    let hopper = chest_at(&world, FAR_AT);
    server.save_all().await?;
    let stack = player.inventory().remove_stack(0);
    let item = player.spawn_dropped_item(stack, true).ok_or("no item")?;
    item.get_entity().set_pos(AWAY);
    // As `HopperBlockEntity` with an item above it.
    item.get_entity().remove();
    hopper.set_stack(0, diamonds(5));
    hopper.mark_dirty();
    let request = Request::of_chunks(&server, vec![(key(&world), FAR)]);
    server.saves.save(request).await.result()?;

    let (_image, after, vault) = after_a_crash(&folder).await?;
    let counts = (
        in_file(&after, player.gameprofile.id)?,
        chests_at(&vault, FAR).await,
    );
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!(counts.0 + counts.1, 5, "(player file, hopper): {counts:?}");
    Ok(())
}

/// The file of a player does not write once. The marks must stay, so that the next save of the chest
/// has this player too.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_failed_file_keeps_the_marks_of_its_player() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (first, _peer) = test_support::java_sound_recipient(&server, &world, "First")?;
    let (second, _peer) = test_support::java_sound_recipient(&server, &world, "Second")?;
    let chest = chest_at(&world, AT);
    first.get_entity().set_pos(POS);
    second.get_entity().set_pos(POS);
    first.inventory().set_stack(0, diamonds(5));
    server.save_all().await?;
    first.touch_reach();
    chest.set_stack(0, first.inventory().remove_stack(0));
    chest.mark_dirty();
    let data = server.player_data_storage.data_path().to_path_buf();
    let id = first.gameprofile.id;
    let (file, aside) = (data.join(format!("{id}.dat")), data.join("aside"));
    let old = data.join(format!("{id}.dat_old"));
    let old_aside = data.join("old_aside");
    // A full folder in the place of the file and of its older copy.
    for (path, aside) in [(&file, &aside), (&old, &old_aside)] {
        let _ = std::fs::rename(path, aside);
        std::fs::create_dir_all(path.join("blocked"))?;
    }
    let failed = {
        let request = Request::of_players(&server, vec![first.clone()]);
        server.saves.save(request).await.result().is_err()
    };
    for (path, aside) in [(&file, &aside), (&old, &old_aside)] {
        std::fs::remove_dir_all(path)?;
        let _ = std::fs::rename(aside, path);
    }
    second.touch_reach();
    leave(&server, &second).await;

    let (_image, after, vault) = after_a_crash(&folder).await?;
    let counts = (in_file(&after, id)?, in_terrain(&vault).await);
    after.shutdown().await;
    server.shutdown().await;
    assert!(failed);
    assert_eq!(counts, (0, 5), "(player file, chest)");
    Ok(())
}

/// A leave closes the screen on the thread of the connection, beside a pass for another player. What
/// the player drops between the read and the clear of its marks must stay marked.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_drop_during_a_pass_stays_marked() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Leaver")?;
    player.get_entity().set_pos(POS);
    server.save_all().await?;
    player.touch_reach();
    // The two ends of a pass that reads the world before the drop.
    let read = player.touched();
    player.drop_item(diamonds(5));
    player.forget_touched(&read);
    leave(&server, &player).await;

    let (_image, after, vault) = after_a_crash(&folder).await?;
    let counts = (
        in_file(&after, player.gameprofile.id)?,
        in_entities(&vault).await,
    );
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!(counts, (0, 5), "(player file, chunk)");
    Ok(())
}

/// A stack on the cursor is in no file, as in vanilla. A save that another player starts writes the
/// chest without it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_stack_on_the_cursor_survives_the_leave_of_another_player() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (holder, _peer) = test_support::java_sound_recipient(&server, &world, "Holder")?;
    let (leaver, _peer) = test_support::java_sound_recipient(&server, &world, "Leaver")?;
    let chest = chest_at(&world, AT);
    chest.set_stack(0, diamonds(5));
    holder.get_entity().set_pos(POS);
    leaver.get_entity().set_pos(POS);
    server.save_all().await?;
    holder.touch_reach();
    {
        let screen = holder.player_screen_handler.lock().unwrap();
        *screen.get_behaviour().cursor_stack.lock().unwrap() = chest.remove_stack(0);
    };
    chest.mark_dirty();
    leaver.touch_reach();
    leave(&server, &leaver).await;

    let (_image, after, vault) = after_a_crash(&folder).await?;
    let counts = (
        in_file(&after, holder.gameprofile.id)?,
        in_terrain(&vault).await,
    );
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!(counts.0 + counts.1, 5, "(player file, chest): {counts:?}");
    Ok(())
}

/// How many passes the players of one tick take: with a ride each, and without a ticker, as in the
/// stop of the server.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn riders_and_a_stop_share_one_pass() -> TestResult {
    const PLAYERS: usize = 8;
    let mut passes = Vec::new();
    for rides in [true, false] {
        let (_folder, server, world) = started(&[HERE]).await?;
        let (mut players, mut peers) = (Vec::new(), Vec::new());
        for index in 0..PLAYERS {
            let name = format!("Player{index}");
            let (player, peer) = test_support::java_sound_recipient(&server, &world, &name)?;
            player.get_entity().set_pos(POS);
            if rides {
                board_boat(&world, &player);
            }
            players.push(player);
            peers.push(peer);
        }
        let serves = rides.then(|| server.saves.start_serving(server.simulation_pool.clone()));
        let writes = server.saves.hold_writes().await;
        let leaves: Vec<_> = players
            .iter()
            .map(|player| {
                let (server, player) = (server.clone(), player.clone());
                tokio::spawn(async move { leave(&server, &player).await })
            })
            .collect();
        tokio::time::sleep(Duration::from_secs(2)).await;
        if rides {
            server.simulation_pool.install(|| server.saves.serve());
        }
        passes.push(server.saves.queued_writes());
        drop(serves);
        drop(writes);
        for leave in leaves {
            leave.await?;
        }
        server.shutdown().await;
    }
    assert_eq!(passes, [1, 1], "each player in a boat, no ticker");
    Ok(())
}

// Attacks on the design that found no fault.

/// The first and the second player share a chest, the second and the third one another chest in
/// another world. The leave of the first one writes all.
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
    first.touch_reach();
    first.inventory().set_stack(0, diamonds(3));
    second.touch_reach();
    near.set_stack(0, diamonds(1));
    // The second one goes to the other world and puts 6 into its chest.
    second.get_entity().set_world(other.clone());
    second.touch_reach();
    far.set_stack(0, diamonds(6));
    third.touch_reach();
    far.set_stack(0, diamonds(2));
    third.inventory().set_stack(0, diamonds(4));
    second.get_entity().set_world(world.clone());
    leave(&server, &first).await;

    let (_image, after, vault) = after_a_crash(&folder).await?;
    let arena = after.create_world("arena".to_owned(), Dimension::OVERWORLD);
    let counts = [
        in_file(&after, first.gameprofile.id)?,
        in_file(&after, second.gameprofile.id)?,
        in_file(&after, third.gameprofile.id)?,
        in_terrain(&vault).await,
        in_terrain(&arena).await,
    ];
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!(counts, [3, 0, 4, 1, 2]);
    Ok(())
}

/// A click between the copy and the write is marked again, and two saves of one player in one tick
/// end with the newer state.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_change_during_the_write_goes_with_the_next_save() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
    player.get_entity().set_pos(POS);
    let chest = chest_at(&world, AT);
    chest.set_stack(0, diamonds(5));
    server.save_all().await?;
    let take = |count: u8, left: u8| {
        player.touch_reach();
        player.inventory().set_stack(0, diamonds(count));
        chest.set_stack(0, diamonds(left));
        chest.mark_dirty();
    };
    let writes = server.saves.hold_writes().await;
    take(1, 4);
    let mut saves = Vec::new();
    for round in 0..3_u8 {
        let request = Request::of_players(&server, vec![player.clone()]);
        let saver = server.saves.clone();
        saves.push(tokio::spawn(async move { saver.save(request).await }));
        wait_until("the copy", || {
            server.saves.queued_writes() == usize::from(round) + 1
        })
        .await;
        take(round + 2, 3 - round);
    }
    drop(writes);
    for save in saves {
        save.await?.result()?;
    }
    let (_image, after, vault) = after_a_crash(&folder).await?;
    let during = (
        in_file(&after, player.gameprofile.id)?,
        in_terrain(&vault).await,
    );
    after.shutdown().await;
    let id = player.gameprofile.id;
    let (one, two) = (
        leave(&server, &player),
        server
            .saves
            .save(Request::of_players(&server, vec![player.clone()])),
    );
    let ((), other) = tokio::join!(one, two);
    other.result()?;
    let (_image, after, vault) = after_a_crash(&folder).await?;
    let last = (in_file(&after, id)?, in_terrain(&vault).await);
    after.shutdown().await;
    server.shutdown().await;
    assert_eq!((during, last), ((3, 2), (4, 1)), "(player file, chest)");
    Ok(())
}

struct SavesPlayers(Mutex<Vec<Arc<Player>>>);

impl EventRwHandler<EntitySpawnEvent> for SavesPlayers {
    fn handle<'a>(
        &'a self,
        server: &'a Arc<Server>,
        _event: &'a mut EntitySpawnEvent,
    ) -> BoxFuture<'a, ()> {
        let players = std::mem::take(&mut *self.0.lock().unwrap());
        Box::pin(async move {
            if !players.is_empty() {
                let request = Request::of_players(server, players);
                assert!(server.saves.save(request).await.result().is_ok());
            }
        })
    }
}

/// A plugin saves the player in an event of the action itself, here `EntitySpawnEvent` of a drop.
/// The marks come before the event and the stack is in the world after it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_save_in_an_event_of_a_drop_keeps_the_marks() -> TestResult {
    let mut counts = Vec::new();
    // The first one is the control.
    for saves in [false, true] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Dropper")?;
        player.get_entity().set_pos(POS);
        player.inventory().set_stack(0, diamonds(5));
        server.save_all().await?;
        let players = if saves {
            vec![player.clone()]
        } else {
            Vec::new()
        };
        server
            .plugin_manager
            .register_blocking::<EntitySpawnEvent, _>(
                Arc::new(SavesPlayers(Mutex::new(players))),
                EventPriority::Normal,
                None,
            );
        player.drop_item(player.inventory().remove_stack(0));
        leave(&server, &player).await;

        let (_image, after, vault) = after_a_crash(&folder).await?;
        counts.push((
            in_file(&after, player.gameprofile.id)?,
            in_entities(&vault).await,
        ));
        after.shutdown().await;
        server.shutdown().await;
    }
    assert_eq!(
        counts,
        [(0, 5), (0, 5)],
        "(player file, chunk) control, save"
    );
    Ok(())
}

/// A crash after the unload of a chunk and before the player file. In the first case the player
/// filled a chest there and the search for its player has not run. In the second one the save of
/// the player waits for the writer, and the unload replaces the copy that this save holds back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unload_is_not_on_the_disk_before_its_players() -> TestResult {
    let mut counts = Vec::new();
    for save_waits in [false, true] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Owner")?;
        player.get_entity().set_pos(POS);
        player.inventory().set_stack(0, diamonds(5));
        let chest = chest_at(&world, AT);
        server.save_all().await?;
        player.touch_reach();
        chest.set_stack(0, player.inventory().remove_stack(0));
        chest.mark_dirty();
        let writes = server.saves.hold_writes().await;
        let save = save_waits.then(|| {
            let request = Request::of_players(&server, vec![player.clone()]);
            let saves = server.saves.clone();
            tokio::spawn(async move { saves.save(request).await })
        });
        if save_waits {
            wait_until("the copy", || server.saves.queued_writes() == 1).await;
        }
        // As the scheduler for a chunk that unloads.
        let chunk = world.level.loaded_chunks.get(&HERE).unwrap().clone();
        world.before_chunk_save(&chunk, false);
        chunk.mark_dirty(true);
        world.level.write_chunks(vec![(HERE, chunk)]).await;
        world.level.flush_due_regions().await;

        let (_image, after, vault) = after_a_crash(&folder).await?;
        counts.push((
            in_file(&after, player.gameprofile.id)?,
            in_terrain(&vault).await,
        ));
        after.shutdown().await;
        drop(writes);
        if let Some(save) = save {
            save.await?.result()?;
        }
        server.shutdown().await;
    }
    let totals: Vec<_> = counts.iter().map(|count| count.0 + count.1).collect();
    assert_eq!(
        totals,
        [5, 5],
        "(player file, chest) before the search, save waits: {counts:?}"
    );
    Ok(())
}
