//! Tests of the review of the saved player and entity data.

use super::*;
use crate::block::entities::{BlockEntity, mob_spawner::MobSpawnerBlockEntity};
use pumpkin_util::math::position::BlockPos;

const FAR: Vector2<i32> = Vector2::new(62, 62);
const FAR_POS: Vector3<f64> = Vector3::new(1000.5, 64.0, 1000.5);

/// As `Server::add_player`: the data of the file, at the position of the file.
async fn join_from_file(
    server: &Arc<Server>,
    world: &Arc<World>,
    old: &Arc<Player>,
) -> Result<(Arc<Player>, Vector3<f64>), Box<dyn std::error::Error>> {
    let profile = old.gameprofile.clone();
    let data = server.player_data_storage.load_data(&profile.id)?;
    let next = Arc::new(Player::new(
        old.client.clone(),
        profile,
        crate::net::PlayerConfig::default(),
        world,
        pumpkin_util::GameMode::Survival,
    ));
    NBTStorage::read_nbt_non_mut(next.as_ref(), &data.ok_or("no player file")?);
    let saved = next.get_entity().pos.load();
    world.add_player(&next)?;
    world.announce_player_join(&next, server).await;
    Ok((next, saved))
}

/// The ride waited while its player walked away, or went to another world. The mod is back.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn review_a_ride_that_waited_joins_where_its_player_is() -> TestResult {
    let mut seen = Vec::new();
    for other_world in [false, true] {
        let (_folder, server, world) = started(&[HERE, FAR]).await?;
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
        player.get_entity().set_pos(POS);
        let handler = cancel_spawns(&server, &EntityType::OAK_BOAT);
        let ride = boat_record(record("gone:rider", Uuid::new_v4()));
        let boat = ride.get_uuid("UUID").ok_or("no UUID")?;
        join_with(&server, &world, &player, ride).await;
        assert_eq!(live_copies(&world, boat), 0);
        player.get_entity().set_pos(FAR_POS);
        leave(&server, &player).await;
        handler.1.store(false, SeqCst);
        let target = if other_world {
            let other = server.create_world("arena".to_owned(), Dimension::OVERWORLD);
            load_test_chunks(&other, &[HERE, FAR]);
            other.level.wait_for_tasks().await;
            other
        } else {
            world.clone()
        };
        let (player, saved) = join_from_file(&server, &target, &player).await?;
        assert_eq!(saved, FAR_POS, "the file has the last position");
        let now = player.get_entity().pos.load();
        let boat = live_entity(&target, boat).ok_or("no boat")?;
        seen.push((other_world, now, boat.get_entity().pos.load()));
        server.shutdown().await;
    }
    for (other_world, now, boat) in &seen {
        assert!(
            now.squared_distance_to_vec(&FAR_POS) < 25.0,
            "other world {other_world}: the player is at {now:?}, the boat at {boat:?}, all: {seen:?}"
        );
    }
    Ok(())
}

/// While its saved ride waits, the player takes another boat and leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn review_a_waiting_ride_and_a_new_boat_have_one_copy_each() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    player.get_entity().set_pos(POS);
    let id = player.gameprofile.id;
    let mut ride = boat_record(record("gone:rider", Uuid::new_v4()));
    let waiting = ride.get_uuid("UUID").ok_or("no UUID")?;
    ride.put_string("id", "gone:boat".to_owned());
    join_with(&server, &world, &player, ride).await;
    let new = entity(&world, &EntityType::OAK_BOAT);
    assert!(world.spawn_entity(new.clone()));
    assert!(new.get_entity().add_passenger(new.clone(), player.clone()));
    let new = new.get_entity().entity_uuid;
    let mut seen = Vec::new();
    for step in 0..3 {
        match step {
            0 => server.save_all().await?,
            1 => save_players(&server).await?,
            _ => {
                leave(&server, &player).await;
                server.save_all().await?;
            }
        }
        seen.push([
            on_disk(&folder, id, waiting).await?,
            on_disk(&folder, id, new).await?,
        ]);
    }
    server.shutdown().await;
    assert_eq!(seen, [[IN_FILE, IN_HERE]; 3]);
    Ok(())
}

/// A cancelled passenger outlives its boat, goes live after a reload, and dies.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn review_a_cancelled_passenger_that_dies_later_stays_dead() -> TestResult {
    let (folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    player.get_entity().set_pos(POS);
    let id = player.gameprofile.id;
    let handler = cancel_spawns(&server, &EntityType::COW);
    let cow = Uuid::new_v4();
    let ride = boat_record(record("minecraft:cow", cow));
    let boat = ride.get_uuid("UUID").ok_or("no UUID")?;
    join_with(&server, &world, &player, ride).await;
    let boat = live_entity(&world, boat).ok_or("no boat")?;
    world.remove_entity(boat.as_ref());
    server.save_all().await?;
    save_players(&server).await?;
    handler.1.store(false, SeqCst);
    let mut seen = Vec::new();
    unload(&server, &world).await;
    let chunk = world.level.get_entity_chunk(HERE).await;
    world.activate_entity_chunk(&chunk);
    for _ in 0..2 {
        server.save_all().await?;
        seen.push((live_copies(&world, cow), on_disk(&folder, id, cow).await?));
    }
    let live = live_entity(&world, cow).ok_or("the cow did not load")?;
    world.remove_entity(live.as_ref());
    server.save_all().await?;
    seen.push((live_copies(&world, cow), on_disk(&folder, id, cow).await?));
    unload(&server, &world).await;
    let chunk = world.level.get_entity_chunk(HERE).await;
    world.activate_entity_chunk(&chunk);
    server.save_all().await?;
    seen.push((live_copies(&world, cow), on_disk(&folder, id, cow).await?));
    server.shutdown().await;
    assert_eq!(seen, [(1, IN_HERE), (1, IN_HERE), (0, [0; 3]), (0, [0; 3])]);
    Ok(())
}

/// The target world has an entity with the UUID of the boat, so the change of the world fails.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn review_a_failed_world_change_keeps_one_passenger() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let other = server.create_world("arena".to_owned(), Dimension::OVERWORLD);
    load_test_chunks(&other, &[HERE]);
    other.level.wait_for_tasks().await;
    let (boat, rider) = boat_with_absent_rider(&world);
    let twin = from_type(
        &EntityType::OAK_BOAT,
        POS,
        &other,
        boat.get_entity().entity_uuid,
    );
    assert!(other.spawn_entity(twin));
    boat.teleport(POS, None, None, other.clone());
    let mut seen = Vec::new();
    for _ in 0..2 {
        server.save_all().await?;
        let mut copies = [0; 2];
        for (copies, world) in copies.iter_mut().zip([&world, &other]) {
            let chunk = world.level.get_entity_chunk(HERE).await;
            let mut uuids = Vec::new();
            for record in chunk.data.lock().unwrap().iter() {
                entity_record_uuids(record, &mut uuids);
            }
            *copies = uuids.iter().filter(|uuid| **uuid == rider).count();
        }
        seen.push(copies);
    }
    server.shutdown().await;
    assert_eq!(seen, [[1, 0]; 2]);
    Ok(())
}

/// Vanilla `EntityType.loadEntityRecursive` skips a passenger of an unknown type. Each mob of a
/// spawner is new, so nothing of the save is lost with it.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn review_a_spawner_leaves_no_inactive_record_per_mob() -> TestResult {
    const MOBS: usize = 5;
    let (_folder, server, world) = started(&[HERE]).await?;
    let _player = server
        .spawn_simulated_player(
            &world,
            "SpawnerTest",
            Vector3::new(3.5, 64.0, 8.5),
            pumpkin_util::GameMode::Survival,
        )
        .await?;
    let mut rider = NbtCompound::new();
    rider.put_string("id", "gone:rider".to_owned());
    let mut slime = NbtCompound::new();
    slime.put_string("id", "minecraft:slime".to_owned());
    slime.put_int("Size", 2);
    slime.put_list("Pos", vec![10.5.into(), 64.0.into(), 8.5.into()]);
    slime.put_list("Passengers", vec![NbtTag::Compound(rider)]);
    let mut data = NbtCompound::new();
    data.put_compound("entity", slime);
    let mut tag = NbtCompound::new();
    tag.put_compound("SpawnData", data);
    tag.put_short("Delay", 0);
    tag.put_short("SpawnCount", 1);
    let mut spawned = 0;
    for _ in 0..MOBS {
        MobSpawnerBlockEntity::from_nbt(&tag, BlockPos::new(8, 64, 8)).tick(&world);
        let mobs: Vec<_> = world.entities.load().iter().cloned().collect();
        for mob in mobs.iter().filter(|mob| mob.get_mob().is_some()) {
            spawned += 1;
            world.remove_entity(mob.as_ref());
        }
    }
    server.save_all().await?;
    let chunk = world.level.get_entity_chunk(HERE).await;
    let records = chunk.data.lock().unwrap().clone();
    let left = records
        .iter()
        .filter(|record| record.get_string("id") == Some("gone:rider"))
        .count();
    server.shutdown().await;
    assert_eq!((spawned, left), (MOBS, 0), "(mobs, inactive records)");
    Ok(())
}

/// A save of an older version has the overworld in its root folder, where the shared file is.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_a_new_dimension_does_not_take_the_live_data_of_the_overworld() -> TestResult {
    let folder = tempfile::tempdir()?;
    std::fs::create_dir(folder.path().join("region"))?;
    let world =
        |dimension: &Dimension| test_support::world_in_dimension(&folder, dimension.clone());
    let overworld = world(&Dimension::OVERWORLD);
    assert_eq!(overworld.level.level_folder.dim_folder, folder.path());
    overworld.set_custom_data("plugin", "overworld_only", NbtTag::Int(1));
    overworld.save().await?;
    let nether = world(&Dimension::THE_NETHER);
    assert_eq!(nether.get_custom_data("plugin", "overworld_only"), None);
    Ok(())
}

/// A plugin cancels the ride at three joins. The file never stores another place than the one where
/// the player left.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_ride_that_waits_for_several_joins_stores_no_other_place() -> TestResult {
    let (_folder, server, world) = started(&[HERE, THERE, FAR]).await?;
    let (mut player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    player.get_entity().set_pos(POS);
    let id = player.gameprofile.id;
    let handler = cancel_spawns(&server, &EntityType::OAK_BOAT);
    let ride = boat_record(record("gone:rider", Uuid::new_v4()));
    let boat = ride.get_uuid("UUID").ok_or("no UUID")?;
    join_with(&server, &world, &player, ride).await;
    for (leaves_at, cancels) in [(FAR_POS, true), (BEYOND, true), (FAR_POS, false)] {
        player.get_entity().set_pos(leaves_at);
        leave(&server, &player).await;
        let file = server
            .player_data_storage
            .load_data(&id)?
            .ok_or("no file")?;
        let ride = saved_ride(&file).ok_or("the file lost the ride")?;
        assert_eq!(ride.get("Pos"), file.get("Pos"), "left at {leaves_at:?}");
        handler.1.store(cancels, SeqCst);
        player = join_from_file(&server, &world, &player).await?.0;
        assert_eq!(player.get_entity().has_vehicle(), !cancels);
        let now = player.get_entity().pos.load();
        assert!(
            now.squared_distance_to_vec(&leaves_at) < 25.0,
            "left at {leaves_at:?}, joined at {now:?}"
        );
    }
    let boat = live_entity(&world, boat).ok_or("no boat")?;
    let boat = boat.get_entity().pos.load();
    assert!(boat.squared_distance_to_vec(&FAR_POS) < 25.0, "{boat:?}");
    server.shutdown().await;
    Ok(())
}

/// Only saved data keeps a passenger of an absent type. Data that each use copies does not.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn only_a_saved_entity_keeps_its_inactive_passengers() -> TestResult {
    use crate::entity::r#type::{load_entity, load_template_entity};

    let (_folder, server, world) = started(&[HERE]).await?;
    let nested = boat_record(boat_record(record("gone:rider", Uuid::new_v4())));
    let kept = |root: &Arc<dyn EntityBase>| {
        crate::entity::r#type::self_and_passengers(root)
            .iter()
            .filter(|entity| entity.get_entity().has_unread_passengers())
            .count()
    };
    let saved = load_entity_from_nbt(&nested, POS, &world).ok_or("no boat")?;
    let structure = load_template_entity(&nested, POS, &world).ok_or("no boat")?;
    let command = load_entity(&EntityType::OAK_BOAT, POS, &nested, &world);
    assert_eq!([&saved, &structure, &command].map(kept), [1, 0, 0]);
    server.shutdown().await;
    Ok(())
}

/// A save reads the file of an online player for the ride that a mod cannot write, and the disk
/// gives an error. The next save works.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_disk_error_in_a_save_does_not_stop_the_next_one() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Rower")?;
    player.get_entity().set_pos(POS);
    let id = player.gameprofile.id;
    let boat = entity(&world, &EntityType::OAK_BOAT);
    assert!(world.spawn_entity(boat.clone()));
    assert!(
        boat.get_entity()
            .add_passenger(boat.clone(), player.clone())
    );
    save_players(&server).await?;

    let folder = server.player_data_storage.data_path().to_path_buf();
    let path = folder.join(format!("{id}.dat"));
    let aside = folder.join("aside");
    std::fs::rename(&path, &aside)?;
    std::fs::create_dir(&path)?;
    break_entity(Some(boat.get_entity().entity_uuid));
    let _ = save_players(&server).await;
    break_entity(None);
    assert!(path.is_dir());
    std::fs::remove_dir(&path)?;
    std::fs::rename(&aside, &path)?;

    player.get_entity().stop_riding();
    player.get_entity().set_pos(BEYOND);
    save_players(&server).await?;
    let file = server
        .player_data_storage
        .load_data(&id)?
        .ok_or("no file")?;
    let expected = [BEYOND.x, BEYOND.y, BEYOND.z].map(NbtTag::Double);
    assert_eq!(file.get_list("Pos"), Some(&expected[..]));
    server.shutdown().await;
    Ok(())
}
