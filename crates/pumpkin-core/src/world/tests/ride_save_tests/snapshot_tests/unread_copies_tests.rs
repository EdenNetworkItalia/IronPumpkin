//! Counts the copies of a passenger that waits for its mod, after each step of its vehicle: on the
//! disk, as a crash at this point leaves it.

use super::fault_tests::{break_entity, on_write};
use super::*;
use crate::entity::mob::conversion::{ConversionParams, convert_to};
use crate::entity::r#type::load_entity_from_nbt;
use crate::plugin::api::events::entity::entity_mount::EntityMountEvent;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_world::chunk::entity_record_uuids;
use std::sync::atomic::{AtomicBool, Ordering::SeqCst};

const BEYOND: Vector3<f64> = Vector3::new(24.5, 64.0, 8.5);
/// The copies `[player file, chunk HERE, chunk THERE]`.
const IN_FILE: [usize; 3] = [1, 0, 0];
const IN_HERE: [usize; 3] = [0, 1, 0];
const IN_THERE: [usize; 3] = [0, 0, 1];

fn record(kind: &str, uuid: Uuid) -> NbtCompound {
    let mut record = NbtCompound::new();
    record.put_string("id", kind.to_owned());
    record.put_uuid("UUID", uuid);
    record.put_list("Pos", [8.5, 64.0, 8.5].map(NbtTag::Double).to_vec());
    record
}

/// The record of a boat with one passenger.
fn boat_record(passenger: NbtCompound) -> NbtCompound {
    let mut boat = record("minecraft:oak_boat", Uuid::new_v4());
    boat.put_list("Passengers", vec![NbtTag::Compound(passenger)]);
    boat
}

/// A live boat whose passenger waits for its mod, and the UUID of the passenger.
fn boat_with_absent_rider(world: &Arc<World>) -> (Arc<dyn EntityBase>, Uuid) {
    let rider = Uuid::new_v4();
    let nbt = boat_record(record("gone:rider", rider));
    let boat = load_entity_from_nbt(&nbt, POS, world).unwrap();
    assert!(world.spawn_entity(boat.clone()));
    (boat, rider)
}

async fn on_disk(
    folder: &tempfile::TempDir,
    player: Uuid,
    uuid: Uuid,
) -> Result<[usize; 3], Box<dyn std::error::Error>> {
    let (_image, server, world) = after_a_crash(folder).await?;
    let count = |records: &[NbtCompound]| {
        let mut uuids = Vec::new();
        for record in records {
            entity_record_uuids(record, &mut uuids);
        }
        uuids.iter().filter(|other| **other == uuid).count()
    };
    let file = server.player_data_storage.load_data(&player)?;
    let ride = file.as_ref().and_then(saved_ride);
    let mut copies = [
        ride.map_or(0, |ride| count(std::slice::from_ref(ride))),
        0,
        0,
    ];
    for (copies, chunk) in copies[1..].iter_mut().zip([HERE, THERE]) {
        *copies = count(
            &world
                .level
                .get_entity_chunk(chunk)
                .await
                .data
                .lock()
                .unwrap(),
        );
    }
    server.shutdown().await;
    Ok(copies)
}

async fn unload(server: &Arc<Server>, world: &Arc<World>) {
    let chunks = [HERE, THERE].into_iter().collect();
    server.saves.unload(world, chunks).await;
}

/// Reads the ride `ride` as the data of `player` and joins with it.
async fn join_with(
    server: &Arc<Server>,
    world: &Arc<World>,
    player: &Arc<Player>,
    ride: NbtCompound,
) {
    let mut root_vehicle = NbtCompound::new();
    root_vehicle.put_uuid("Attach", ride.get_uuid("UUID").unwrap());
    root_vehicle.put_compound("Entity", ride);
    let mut data = NbtCompound::new();
    NBTStorage::write_nbt(player.as_ref(), &mut data);
    data.put_compound("RootVehicle", root_vehicle);
    NBTStorage::read_nbt_non_mut(player.as_ref(), &data);
    world.announce_player_join(player, server).await;
}

/// The same player after a leave, with the data of its file.
async fn rejoin(
    server: &Arc<Server>,
    world: &Arc<World>,
    player: &Arc<Player>,
) -> Result<Arc<Player>, Box<dyn std::error::Error>> {
    let profile = player.gameprofile.clone();
    let data = server.player_data_storage.load_data(&profile.id)?;
    let next = Arc::new(Player::new(
        player.client.clone(),
        profile,
        crate::net::PlayerConfig::default(),
        world,
        pumpkin_util::GameMode::Survival,
    ));
    NBTStorage::read_nbt_non_mut(next.as_ref(), &data.ok_or("no player file")?);
    next.get_entity().set_pos(POS);
    world.add_player(&next)?;
    world.announce_player_join(&next, server).await;
    Ok(next)
}

/// Cancels the spawn of a type as long as it is on.
struct NoSpawn(u16, AtomicBool);

impl EventRwHandler<EntitySpawnEvent> for NoSpawn {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntitySpawnEvent,
    ) -> BoxFuture<'a, ()> {
        event.cancelled |= self.1.load(SeqCst) && event.entity_type == self.0.to_string();
        Box::pin(async {})
    }
}

fn cancel_spawns(server: &Arc<Server>, kind: &EntityType) -> Arc<NoSpawn> {
    let handler = Arc::new(NoSpawn(kind.id, AtomicBool::new(true)));
    server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(handler.clone(), EventPriority::Normal, None);
    handler
}

/// Two saves, another chunk, an unload, a load, another world and back, the death of the vehicle and
/// one more unload.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_inactive_passenger_has_one_copy_at_each_step_of_its_vehicle() -> TestResult {
    let (folder, server, world) = started(&[HERE, THERE]).await?;
    let (boat, rider) = boat_with_absent_rider(&world);
    let vehicle = boat.get_entity().entity_uuid;
    let nobody = Uuid::nil();
    let mut seen = Vec::new();
    for _ in 0..2 {
        server.save_all().await?;
        seen.push(on_disk(&folder, nobody, rider).await?);
    }
    boat.get_entity().set_pos(BEYOND);
    server.save_all().await?;
    seen.push(on_disk(&folder, nobody, rider).await?);
    unload(&server, &world).await;
    server.save_all().await?;
    seen.push(on_disk(&folder, nobody, rider).await?);
    assert_eq!(live_copies(&world, vehicle), 0);
    let chunk = world.level.get_entity_chunk(THERE).await;
    world.activate_entity_chunk(&chunk);
    let boat = live_entity(&world, vehicle).ok_or("the boat did not load")?;
    server.save_all().await?;
    seen.push(on_disk(&folder, nobody, rider).await?);
    assert_eq!(seen, [IN_HERE, IN_HERE, IN_THERE, IN_THERE, IN_THERE]);

    let other = server.create_world("arena".to_owned(), Dimension::OVERWORLD);
    load_test_chunks(&other, &[HERE, THERE]);
    other.level.wait_for_tasks().await;
    boat.teleport(BEYOND, None, None, other.clone());
    server.save_all().await?;
    let away = on_disk(&folder, nobody, rider).await?;
    let boat = live_entity(&other, vehicle).ok_or("the boat is not in the arena")?;
    boat.teleport(POS, None, None, world.clone());
    server.save_all().await?;
    let back = on_disk(&folder, nobody, rider).await?;
    let boat = live_entity(&world, vehicle).ok_or("the boat did not come back")?;
    world.remove_entity(boat.as_ref());
    let mut dead = Vec::new();
    for _ in 0..2 {
        server.save_all().await?;
        dead.push(on_disk(&folder, nobody, rider).await?);
    }
    unload(&server, &world).await;
    server.save_all().await?;
    dead.push(on_disk(&folder, nobody, rider).await?);
    server.shutdown().await;
    assert_eq!((away, back), ([0; 3], IN_HERE), "in the arena, back");
    assert_eq!(
        dead, [IN_HERE; 3],
        "the boat is dead, saved again, unloaded"
    );
    Ok(())
}

/// The type is known again after a restart. The passenger is on its boat, or has its own record.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passenger_whose_mod_returns_goes_live_once() -> TestResult {
    fn rename(records: &mut [NbtCompound], uuid: Uuid) {
        for record in records {
            if record.get_uuid("UUID") == Some(uuid) {
                record.put_string("id", "minecraft:cow".to_owned());
            }
            if let Some(NbtTag::List(passengers)) = record.child_tags.get_mut("Passengers") {
                for passenger in passengers {
                    if let NbtTag::Compound(passenger) = passenger {
                        rename(std::slice::from_mut(passenger), uuid);
                    }
                }
            }
        }
    }
    for alone in [false, true] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (boat, rider) = boat_with_absent_rider(&world);
        if alone {
            world.remove_entity(boat.as_ref());
        }
        server.save_all().await?;
        server.shutdown().await;

        let (folder, server, world) = after_a_crash(&folder).await?;
        // Before the chunk loads: that makes its entities live.
        let chunk = world.level.get_entity_chunk(HERE).await;
        rename(&mut chunk.data.lock().unwrap(), rider);
        load_test_chunks(&world, &[HERE]);
        world.activate_entity_chunk(&chunk);
        let mut seen = Vec::new();
        for _ in 0..2 {
            server.save_all().await?;
            let live = live_copies(&world, rider);
            seen.push((live, on_disk(&folder, Uuid::nil(), rider).await?));
        }
        unload(&server, &world).await;
        server.save_all().await?;
        let live = live_copies(&world, rider);
        seen.push((live, on_disk(&folder, Uuid::nil(), rider).await?));
        server.shutdown().await;
        assert_eq!(
            seen,
            [(1, IN_HERE), (1, IN_HERE), (0, IN_HERE)],
            "alone: {alone}"
        );
    }
    Ok(())
}

/// The boat of a player dies, and the player file that holds it cannot be written. The passenger
/// stays in this file only, also after the player left, until the file is written.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passenger_has_one_copy_while_the_player_file_cannot_be_written() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    for leaves in [false, true] {
        let (folder, server, world) = started(&[HERE]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
        player.get_entity().set_pos(POS);
        let id = player.gameprofile.id;
        let (boat, rider) = boat_with_absent_rider(&world);
        assert!(
            boat.get_entity()
                .add_passenger(boat.clone(), player.clone())
        );
        save_players(&server).await?;
        let mut seen = vec![on_disk(&folder, id, rider).await?];
        world.remove_entity(boat.as_ref());
        let path = server.player_data_storage.data_path().to_path_buf();
        let mode = std::fs::metadata(&path)?.permissions();
        std::fs::set_permissions(&path, std::fs::Permissions::from_mode(0o555))?;
        if std::fs::write(path.join("probe"), b"").is_ok() {
            // No mode stops root.
            return Ok(());
        }
        save_players(&server).await?;
        seen.push(on_disk(&folder, id, rider).await?);
        let _ = server.save_all().await;
        seen.push(on_disk(&folder, id, rider).await?);
        if leaves {
            leave(&server, &player).await;
        }
        std::fs::set_permissions(&path, mode)?;
        let _ = server.save_all().await;
        seen.push(on_disk(&folder, id, rider).await?);
        assert_eq!(seen[..3], [IN_FILE; 3], "leaves: {leaves}");
        if !leaves {
            assert_eq!(seen[3], IN_HERE);
            server.shutdown().await;
            continue;
        }
        // The file is the last state of the player: the boat comes back with its passenger.
        assert_eq!(seen[3], IN_FILE);
        let player = rejoin(&server, &world, &player).await?;
        assert!(player.get_entity().has_vehicle());
        server.save_all().await?;
        assert_eq!(on_disk(&folder, id, rider).await?, IN_FILE, "rides again");
        player.get_entity().stop_riding();
        server.save_all().await?;
        assert_eq!(on_disk(&folder, id, rider).await?, IN_HERE, "dismounted");
        server.shutdown().await;
    }
    Ok(())
}

/// A mod cannot write the vehicle: its last record stays, with the passenger.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passenger_of_a_vehicle_that_a_mod_cannot_write_has_one_copy() -> TestResult {
    let (folder, server, world) = started(&[HERE, THERE]).await?;
    let (boat, rider) = boat_with_absent_rider(&world);
    let mut seen = Vec::new();
    let mut step = async || -> TestResult {
        world.save_live_entities().await?;
        seen.push(on_disk(&folder, Uuid::nil(), rider).await?);
        Ok(())
    };
    step().await?;
    break_entity(Some(boat.get_entity().entity_uuid));
    step().await?;
    boat.get_entity().set_pos(BEYOND);
    step().await?;
    unload(&server, &world).await;
    step().await?;
    break_entity(None);
    step().await?;
    step().await?;
    world.remove_entity(boat.as_ref());
    step().await?;
    server.shutdown().await;
    assert_eq!(
        seen,
        [
            IN_HERE, IN_HERE, IN_THERE, IN_THERE, IN_THERE, IN_THERE, IN_THERE
        ],
        "works, broken, in the next chunk, unloaded, repaired twice, dead"
    );
    Ok(())
}

/// A plugin keeps the cow in the boat of a joining player out of the world. The cow stays with the
/// boat, and in the chunk when the boat dies.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passenger_whose_spawn_is_cancelled_has_one_copy() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    player.get_entity().set_pos(POS);
    let id = player.gameprofile.id;
    cancel_spawns(&server, &EntityType::COW);
    let cow = Uuid::new_v4();
    let ride = boat_record(record("minecraft:cow", cow));
    let boat = ride.get_uuid("UUID").ok_or("no UUID")?;
    join_with(&server, &world, &player, ride).await;
    let boat = live_entity(&world, boat).ok_or("no boat")?;
    let mut seen = Vec::new();
    server.save_all().await?;
    save_players(&server).await?;
    seen.push(on_disk(&folder, id, cow).await?);
    world.remove_entity(boat.as_ref());
    for _ in 0..3 {
        server.save_all().await?;
        save_players(&server).await?;
        seen.push(on_disk(&folder, id, cow).await?);
    }
    unload(&server, &world).await;
    server.save_all().await?;
    seen.push(on_disk(&folder, id, cow).await?);
    let live = live_copies(&world, cow);
    server.shutdown().await;
    assert_eq!(seen, [IN_FILE, IN_HERE, IN_HERE, IN_HERE, IN_HERE]);
    assert_eq!(live, 0);
    Ok(())
}

/// A plugin cancels the boat of a chunk that loads. Its inactive passenger stays in the chunk.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passenger_of_a_cancelled_saved_boat_has_one_copy() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (boat, rider) = boat_with_absent_rider(&world);
    let boat = boat.get_entity().entity_uuid;
    server.save_all().await?;
    server.shutdown().await;
    let (folder, server, world) = after_a_crash(&folder).await?;
    cancel_spawns(&server, &EntityType::OAK_BOAT);
    load_test_chunks(&world, &[HERE]);
    let chunk = world.level.get_entity_chunk(HERE).await;
    world.activate_entity_chunk(&chunk);
    let mut seen = Vec::new();
    for _ in 0..2 {
        server.save_all().await?;
        seen.push(on_disk(&folder, Uuid::nil(), rider).await?);
    }
    let live = live_copies(&world, boat);
    server.shutdown().await;
    assert_eq!((live, seen), (0, vec![IN_HERE; 2]));
    Ok(())
}

/// The boat waits in the player file while a plugin cancels it, and joins once after that.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_cancelled_boat_joins_once_when_the_plugin_lets_it() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    player.get_entity().set_pos(POS);
    let id = player.gameprofile.id;
    let handler = cancel_spawns(&server, &EntityType::OAK_BOAT);
    let rider = Uuid::new_v4();
    let ride = boat_record(record("gone:rider", rider));
    let boat = ride.get_uuid("UUID").ok_or("no UUID")?;
    join_with(&server, &world, &player, ride).await;
    let waits = live_copies(&world, boat);
    leave(&server, &player).await;
    server.save_all().await?;
    let mut seen = Vec::new();
    for uuid in [boat, rider] {
        seen.push(on_disk(&folder, id, uuid).await?);
    }
    handler.1.store(false, SeqCst);
    let player = rejoin(&server, &world, &player).await?;
    let joined = live_copies(&world, boat);
    player.get_entity().stop_riding();
    server.save_all().await?;
    for uuid in [boat, rider] {
        seen.push(on_disk(&folder, id, uuid).await?);
    }
    server.shutdown().await;
    assert_eq!((waits, joined), (0, 1), "live boats");
    assert_eq!(seen, [IN_FILE, IN_FILE, IN_HERE, IN_HERE], "waits, joined");
    Ok(())
}

struct NoSeat;

impl EventRwHandler<EntityMountEvent> for NoSeat {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntityMountEvent,
    ) -> BoxFuture<'a, ()> {
        event.cancelled = true;
        Box::pin(async {})
    }
}

/// A plugin cancels the seat of the joining player: the boat is in the world, and not in the file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_boat_whose_seat_is_cancelled_has_one_copy() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    player.get_entity().set_pos(POS);
    let id = player.gameprofile.id;
    server
        .plugin_manager
        .register_blocking::<EntityMountEvent, _>(Arc::new(NoSeat), EventPriority::Normal, None);
    let rider = Uuid::new_v4();
    let ride = boat_record(record("gone:rider", rider));
    let boat = ride.get_uuid("UUID").ok_or("no UUID")?;
    join_with(&server, &world, &player, ride).await;
    let seated = player.get_entity().has_vehicle();
    let mut seen = Vec::new();
    for _ in 0..2 {
        server.save_all().await?;
        save_players(&server).await?;
        for uuid in [boat, rider] {
            seen.push(on_disk(&folder, id, uuid).await?);
        }
    }
    let live = live_copies(&world, boat);
    leave(&server, &player).await;
    server.save_all().await?;
    seen.push(on_disk(&folder, id, rider).await?);
    server.shutdown().await;
    assert!(!seated, "the seat is not cancelled");
    assert_eq!((live, seen), (1, vec![IN_HERE; 5]));
    Ok(())
}

/// A pig with an inactive passenger becomes another mob, whose spawn a plugin cancels or not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passenger_of_a_converted_mob_has_one_copy() -> TestResult {
    for cancelled in [false, true] {
        let (folder, server, world) = started(&[HERE]).await?;
        let rider = Uuid::new_v4();
        let pig = entity(&world, &EntityType::PIG);
        pig.get_entity()
            .keep_unread_passenger(record("gone:rider", rider));
        assert!(world.spawn_entity(pig.clone()));
        server.save_all().await?;
        if cancelled {
            cancel_spawns(&server, &EntityType::ZOMBIFIED_PIGLIN);
        }
        let mob = pig.get_mob().ok_or("no mob")?;
        let params = ConversionParams::single(false, true);
        convert_to(mob, &EntityType::ZOMBIFIED_PIGLIN, params, |_| {});
        let mut seen = Vec::new();
        for _ in 0..2 {
            server.save_all().await?;
            seen.push(on_disk(&folder, Uuid::nil(), rider).await?);
        }
        server.shutdown().await;
        assert_eq!(seen, [IN_HERE; 2], "cancelled: {cancelled}");
    }
    Ok(())
}

/// Something removes an entity in each try of an unload, so all stay live. Then the boat dies after
/// its record is written: this record still holds the passenger.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_passenger_of_a_boat_that_dies_in_an_unload_has_one_copy() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (boat, rider) = boat_with_absent_rider(&world);
    let mut victims = Vec::new();
    for _ in 0..3 {
        let cow = entity(&world, &EntityType::COW);
        assert!(world.spawn_entity(cow.clone()));
        victims.push(cow);
    }
    victims.push(boat);
    // The last entity of the list, so the records of the others are written.
    let last = entity(&world, &EntityType::PIG);
    assert!(world.spawn_entity(last.clone()));
    let last = last.get_entity().entity_uuid;
    let (mut victims, there) = (victims.into_iter(), world.clone());
    on_write(Some(Box::new(move |entity| {
        if entity.entity_uuid == last
            && let Some(victim) = victims.next()
        {
            assert!(there.discard_entity(victim.as_ref()));
        }
    })));
    let unloaded = server.saves.unload(&world, std::iter::once(HERE).collect());
    let unloaded = unloaded.await;
    on_write(None);
    let mut seen = vec![on_disk(&folder, Uuid::nil(), rider).await?];
    for _ in 0..2 {
        server.save_all().await?;
        seen.push(on_disk(&folder, Uuid::nil(), rider).await?);
    }
    let live = world.entities.load().len();
    server.shutdown().await;
    assert!(unloaded.is_empty());
    assert_eq!(live, 1, "the pig stays");
    assert_eq!(seen, [IN_HERE; 3], "unload, save, save");
    Ok(())
}

mod below_dimension;
mod review;
