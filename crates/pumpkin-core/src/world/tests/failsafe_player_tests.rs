//! Fail-safe data: what a save keeps of players and entities when a file, a mod, a data pack or a
//! dimension is missing or broken.

use super::{board_boat, force_test_chunk, live_copies, saved_ride};
use crate::entity::attributes::{Modifier, ModifierOperation};
use crate::entity::player::Player;
use crate::entity::{EntityBase, NBTStorage, ai::test_support, r#type::from_type};
use crate::plugin::{
    BoxFuture, EventRwHandler,
    api::events::{EventPriority, entity::entity_spawn::EntitySpawnEvent},
};
use crate::server::Server;
use crate::world::World;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::{
    dimension::Dimension, effect::StatusEffect, entity::EntityType, potion::Effect,
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};
use pumpkin_world::data::player_data::PlayerDataStorage;
use std::path::{Path, PathBuf};
use std::sync::{Arc, atomic::Ordering};
use tokio::io::{AsyncReadExt, DuplexStream};
use uuid::Uuid;

type TestResult = Result<(), Box<dyn std::error::Error>>;

const POS: Vector3<f64> = Vector3::new(8.5, 64.0, 8.5);
const GONE: Vector3<f64> = Vector3::new(1000.5, 70.0, -2000.5);

struct Fixture {
    _folder: tempfile::TempDir,
    server: Arc<Server>,
    world: Arc<World>,
    player: Arc<Player>,
    peer: DuplexStream,
}

async fn fixture() -> Result<Fixture, Box<dyn std::error::Error>> {
    let folder = tempfile::tempdir()?;
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    force_test_chunk(&world);
    world.update_active_chunks();
    world.level.wait_for_tasks().await;
    let (player, peer) = test_support::java_sound_recipient(&server, &world, "Keeper")?;
    player.get_entity().set_pos(POS);
    Ok(Fixture {
        _folder: folder,
        server,
        world,
        player,
        peer,
    })
}

/// Runs a part of the join or the respawn that ends with a wait for an answer of the client. No
/// client answers here, so the wait is cut off. What the tests check comes before it.
async fn without_answer<T>(step: impl Future<Output = T>) {
    let _ = tokio::time::timeout(std::time::Duration::from_secs(10), step).await;
}

/// Reads all that the server sends to the client, so that no packet waits.
fn drain(mut peer: DuplexStream) {
    tokio::spawn(async move { tokio::io::copy(&mut peer, &mut tokio::io::sink()).await });
}

impl Fixture {
    /// Generates the chunk of the world spawn, which can take longer than `without_answer` waits.
    async fn load_world_spawn(&self) {
        let level = self.server.level_info.load();
        let spawn = Vector2::new(level.spawn_x >> 4, level.spawn_z >> 4);
        self.world.level.get_or_fetch_chunk(spawn, |_| ()).await;
    }

    async fn save(&self) -> Result<NbtCompound, Box<dyn std::error::Error>> {
        self.server.save_all().await?;
        Ok(self
            .server
            .player_data_storage
            .load_data(&self.player.gameprofile.id)?
            .ok_or("no player file")?)
    }

    fn read(&self, data: &NbtCompound) {
        NBTStorage::read_nbt_non_mut(self.player.as_ref(), data);
    }

    /// The live data, as `/data get` shows it.
    fn view(&self) -> NbtCompound {
        let mut data = NbtCompound::new();
        EntityBase::write_nbt(self.player.as_ref(), &mut data);
        data
    }

    /// The saved records of the chunk of [`POS`].
    async fn records(&self) -> Result<Vec<NbtCompound>, Box<dyn std::error::Error>> {
        self.world.save().await?;
        let chunk = self.world.level.get_entity_chunk(Vector2::new(0, 0)).await;
        let records = chunk.data.lock().unwrap().clone();
        Ok(records)
    }
}

fn typed(id: &str) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", id.to_string());
    nbt
}

fn absent_entity(uuid: Uuid) -> NbtCompound {
    let mut rider = typed("gone:rider");
    rider.put_uuid("UUID", uuid);
    rider.put_list("Pos", [8.5, 65.0, 8.5].map(NbtTag::Double).to_vec());
    rider.put_int("Mana", 7);
    let mut cow = typed("minecraft:cow");
    cow.put_uuid("UUID", Uuid::new_v4());
    rider.put_list("Passengers", vec![NbtTag::Compound(cow)]);
    rider
}

fn ids(nbt: &NbtCompound, list: &str) -> Vec<String> {
    nbt.get_list(list)
        .unwrap_or_default()
        .iter()
        .filter_map(|entry| Some(entry.extract_compound()?.get_string("id")?.to_string()))
        .collect()
}

/// The copies of the entity `uuid` in `records`, as roots or as passengers.
fn copies<'a>(records: impl IntoIterator<Item = &'a NbtCompound>, uuid: Uuid) -> usize {
    records
        .into_iter()
        .map(|record| {
            usize::from(record.get_uuid("UUID") == Some(uuid))
                + copies(
                    record
                        .get_list("Passengers")
                        .unwrap_or_default()
                        .iter()
                        .filter_map(NbtTag::extract_compound),
                    uuid,
                )
        })
        .sum()
}

/// The own files of the players, without the folder of the second ones.
fn player_files(folder: &Path) -> Result<Vec<(PathBuf, Vec<u8>)>, std::io::Error> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(folder)? {
        let path = entry?.path();
        if path.ends_with("unwritten") {
            continue;
        }
        let bytes = std::fs::read(&path)?;
        files.push((path, bytes));
    }
    files.sort();
    Ok(files)
}

/// A player whose two files are both broken is refused, and none of the two changes at the refusal, at
/// an autosave or at the leave. The state of a player that is online goes to the second place.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_with_two_broken_files_is_refused_and_nothing_is_written() -> TestResult {
    let mut fixture = fixture().await?;
    let id = fixture.player.gameprofile.id;
    fixture.save().await?;
    fixture.save().await?;
    let folder = fixture.server.player_data_storage.data_path().to_path_buf();
    let file = folder.join(format!("{id}.dat"));
    let old = folder.join(format!("{id}.dat_old"));
    let good = std::fs::read(&file)?;
    assert!(old.exists());

    let damages: [fn(&mut Vec<u8>); 4] = [
        |bytes| bytes[0] = 0,
        |bytes| {
            let middle = bytes.len() / 2;
            bytes[middle..middle + 40].fill(0xFF);
        },
        |bytes| bytes.truncate(bytes.len() / 3),
        Vec::clear,
    ];
    for (case, damage) in damages.into_iter().enumerate() {
        let mut broken = good.clone();
        damage(&mut broken);
        std::fs::write(&file, &broken)?;
        std::fs::write(&old, &broken)?;
        let before = player_files(&folder)?;
        let joined = fixture.server.add_player(
            fixture.player.client.clone(),
            fixture.player.gameprofile.clone(),
            None,
        );
        assert!(joined.is_none(), "damage {case}: the player joined");
        // The same player is still in memory: a save does not replace them either.
        assert!(fixture.server.save_all().await.is_err());
        assert!(
            player_files(&folder)? == before,
            "damage {case}: a player file changed"
        );
        let (found, _) = PlayerDataStorage::new(&folder, true).load_player_data(&id)?;
        assert!(found, "damage {case}: the state is not in the second place");
    }
    let mut sent = vec![0; 65536];
    let read = fixture.peer.read(&mut sent).await?;
    let sent = String::from_utf8_lossy(&sent[..read]).into_owned();
    assert!(sent.contains("is damaged"), "sent: {sent}");

    // At its leave the state waits in memory until the file can be written.
    let before = player_files(&folder)?;
    let storage = &fixture.server.player_data_storage;
    storage
        .handle_player_leave(&fixture.server, &fixture.player)
        .await?;
    assert!(fixture.server.save_all().await.is_err());
    assert!(player_files(&folder)? == before, "a player file changed");
    assert!(storage.load_data(&id)?.is_some());

    // The administrator puts a good file back.
    std::fs::write(&file, &good)?;
    fixture.save().await?;
    Ok(())
}

/// An error of the disk refuses the join too, and does not use the older copy.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_file_with_a_disk_error_asks_to_try_again() -> TestResult {
    let mut fixture = fixture().await?;
    let id = fixture.player.gameprofile.id;
    fixture.save().await?;
    fixture.save().await?;
    let folder = fixture.server.player_data_storage.data_path().to_path_buf();
    let file = folder.join(format!("{id}.dat"));
    std::fs::remove_file(&file)?;
    // Reading a directory is an IO error for every user, also for root.
    std::fs::create_dir(&file)?;
    let joined = fixture.server.add_player(
        fixture.player.client.clone(),
        fixture.player.gameprofile.clone(),
        None,
    );
    assert!(joined.is_none());
    assert!(file.is_dir());
    let mut sent = vec![0; 65536];
    let read = fixture.peer.read(&mut sent).await?;
    let sent = String::from_utf8_lossy(&sent[..read]).into_owned();
    assert!(sent.contains("Try again"), "sent: {sent}");
    assert!(!sent.contains("damaged"));

    let storage = PlayerDataStorage::new(&folder, true);
    assert!(storage.load_player_data(&id).is_err());
    assert!(storage.save_player_data(&id, NbtCompound::new()).is_err());
    Ok(())
}

/// Root keys that this server does not model survive. A key that it models does not come back.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn unknown_root_keys_stay_and_known_ones_do_not_come_back() -> TestResult {
    let fixture = fixture().await?;
    let mut data = fixture.save().await?;
    let mut book = NbtCompound::new();
    book.put_bool("isGuiOpen", true);
    data.put_compound("recipeBook", book.clone());
    data.put_int("raid_omen_position_of_a_mod", 4);
    data.put("raid_omen_position", NbtTag::IntArray(vec![1, 2, 3]));
    let mut shoulder = typed("gone:owl");
    shoulder.put_int("Mana", 3);
    data.put_compound("ShoulderEntityLeft", shoulder.clone());
    fixture.read(&data);
    fixture.player.raid_omen_position.store(None);

    let view = fixture.view();
    assert!(!view.has("recipeBook") && !view.has("ShoulderEntityLeft"));
    let saved = fixture.save().await?;
    assert_eq!(saved.get_compound("recipeBook"), Some(&book));
    assert_eq!(saved.get_int("raid_omen_position_of_a_mod"), Some(4));
    assert_eq!(saved.get_compound("ShoulderEntityLeft"), Some(&shoulder));
    assert!(!saved.has("raid_omen_position"));
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn statistics_of_absent_content_stay_in_the_save() -> TestResult {
    let fixture = fixture().await?;
    let mut data = fixture.save().await?;
    let mut mined = NbtCompound::new();
    mined.put_int("minecraft:stone", 5);
    mined.put_int("gone:ore", 9);
    let mut brewed = NbtCompound::new();
    brewed.put_int("gone:potion", 2);
    let mut statistics = NbtCompound::new();
    statistics.put_compound("minecraft:mined", mined.clone());
    statistics.put_compound("gone:brewed", brewed.clone());
    data.put_compound("Statistics", statistics);
    fixture.read(&data);

    let view = fixture.view();
    let view = view.get_compound("Statistics").ok_or("no statistics")?;
    assert!(!view.has("gone:brewed"));
    let saved = fixture.save().await?;
    let saved = saved.get_compound("Statistics").ok_or("no statistics")?;
    assert_eq!(saved.get_compound("minecraft:mined"), Some(&mined));
    assert_eq!(saved.get_compound("gone:brewed"), Some(&brewed));
    Ok(())
}

fn with_absent_effect_and_attribute(data: &mut NbtCompound) {
    let mut shock = typed("gone:shock");
    shock.put_int("duration", 99);
    shock.put_compound("hidden_effect", NbtCompound::new());
    let mut speed = typed("minecraft:speed");
    speed.put_int("duration", 600);
    data.put_list(
        "active_effects",
        vec![NbtTag::Compound(shock), NbtTag::Compound(speed)],
    );
    let mut mana = typed("gone:max_mana");
    mana.put_double("base", 50.0);
    let mut modifier = typed("gone:ring");
    modifier.put_double("amount", 5.0);
    mana.put_list("modifiers", vec![NbtTag::Compound(modifier)]);
    let mut attributes = data.get_list("attributes").unwrap_or_default().to_vec();
    attributes.push(NbtTag::Compound(mana));
    data.put_list("attributes", attributes);
}

fn attribute<'a>(nbt: &'a NbtCompound, id: &str) -> Option<&'a NbtCompound> {
    nbt.get_list("attributes")?
        .iter()
        .filter_map(NbtTag::extract_compound)
        .find(|attribute| attribute.get_string("id") == Some(id))
}

/// Effects and attributes of an absent mod stay in the save, once, and out of the live data. What
/// clears all effects clears them, and a respawn keeps only the base value of the attribute.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn effects_and_attributes_of_an_absent_mod_stay_until_the_game_drops_them() -> TestResult {
    let fixture = fixture().await?;
    let mut data = fixture.save().await?;
    with_absent_effect_and_attribute(&mut data);
    fixture.read(&data);

    let view = fixture.view();
    assert_eq!(ids(&view, "active_effects"), ["minecraft:speed"]);
    assert!(attribute(&view, "gone:max_mana").is_none());

    fixture.save().await?;
    let saved = fixture.save().await?;
    assert_eq!(
        ids(&saved, "active_effects"),
        ["minecraft:speed", "gone:shock"]
    );
    assert_eq!(
        attribute(&saved, "gone:max_mana"),
        attribute(&data, "gone:max_mana")
    );

    // The end of one effect leaves the others.
    let living = &fixture.player.living_entity;
    living.remove_effect(&StatusEffect::SPEED);
    assert_eq!(
        ids(&fixture.save().await?, "active_effects"),
        ["gone:shock"]
    );
    // `/effect clear`, then milk.
    assert!(fixture.player.remove_all_effects());
    assert!(ids(&fixture.save().await?, "active_effects").is_empty());
    fixture.read(&data);
    living.reset_effects_and_attributes();
    assert!(ids(&fixture.save().await?, "active_effects").is_empty());

    // The respawn after a death.
    fixture.read(&data);
    living.reset_state();
    let saved = fixture.save().await?;
    assert!(ids(&saved, "active_effects").is_empty());
    let mana = attribute(&saved, "gone:max_mana").ok_or("the attribute is lost")?;
    assert_eq!(mana.get_double("base"), Some(50.0));
    assert!(!mana.has("modifiers"));
    Ok(())
}

/// The same for an entity in a chunk, also when `/data merge` writes it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_entity_keeps_effects_of_an_absent_mod() -> TestResult {
    use crate::command::commands::{DataAccessor, EntityDataAccessor};

    let fixture = fixture().await?;
    let cow = from_type(&EntityType::COW, POS, &fixture.world, Uuid::new_v4());
    let uuid = cow.get_entity().entity_uuid;
    let mut data = NbtCompound::new();
    EntityBase::write_nbt(cow.as_ref(), &mut data);
    with_absent_effect_and_attribute(&mut data);
    cow.read_nbt_non_mut(&data);
    assert!(fixture.world.spawn_entity(cow.clone()));

    let accessor = EntityDataAccessor::new(cow);
    let read = accessor.get_data().map_err(|_| "no data")?;
    let mut merged = read.clone();
    merged.put_bool("Silent", true);
    accessor
        .set_data(&merged, &read)
        .map_err(|_| "not merged")?;

    let records = fixture.records().await?;
    let record = records
        .iter()
        .find(|record| record.get_uuid("UUID") == Some(uuid))
        .ok_or("the cow is not saved")?;
    assert_eq!(record.get_bool("Silent"), Some(true));
    assert!(ids(record, "active_effects").contains(&"gone:shock".to_string()));
    assert_eq!(
        attribute(record, "gone:max_mana"),
        attribute(&data, "gone:max_mana")
    );
    Ok(())
}

/// A saved position and respawn point in an absent dimension stay until the game sets new ones.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_position_in_an_absent_dimension_waits_for_its_dimension() -> TestResult {
    let fixture = fixture().await?;
    let mut data = fixture.save().await?;
    data.put_string("Dimension", "gone:moon".to_string());
    let gone = [GONE.x, GONE.y, GONE.z].map(NbtTag::Double).to_vec();
    data.put_list("Pos", gone);
    let mut respawn = NbtCompound::new();
    respawn.put_string("dimension", "gone:moon".to_string());
    respawn.put("pos", NbtTag::IntArray(vec![4, 5, 6]));
    data.put_compound("respawn", respawn.clone());
    fixture.read(&data);
    // The join puts the player at the world spawn.
    fixture.player.get_entity().set_pos(POS);
    assert!(fixture.player.respawn_point.lock().unwrap().is_none());

    assert_eq!(
        fixture.view().get_string("Dimension"),
        Some("minecraft:overworld")
    );
    let saved = fixture.save().await?;
    for key in ["Dimension", "Pos", "Rotation", "respawn"] {
        assert_eq!(saved.get(key), data.get(key), "{key}");
    }

    // A ride of the world spawn waits with the player.
    let boat = board_boat(&fixture.world, &fixture.player);
    let saved = fixture.save().await?;
    let ride = saved_ride(&saved).ok_or("no ride")?;
    assert_eq!(ride.get_uuid("UUID"), Some(boat.get_entity().entity_uuid));
    assert_eq!(ride.get("Pos"), data.get("Pos"));

    assert!(fixture.player.set_respawn_point(
        Dimension::OVERWORLD,
        BlockPos::new(1, 64, 1),
        0.0,
        0.0,
        true,
    ));
    let saved = fixture.save().await?;
    let point = saved.get_compound("respawn").ok_or("no respawn point")?;
    assert_eq!(point.get_string("dimension"), Some("minecraft:overworld"));
    Ok(())
}

/// The join of a player whose dimension is absent: the world spawn of the overworld.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_join_from_an_absent_dimension_is_at_the_world_spawn() -> TestResult {
    let mut fixture = fixture().await?;
    drain(std::mem::replace(&mut fixture.peer, tokio::io::duplex(1).0));
    let mut data = fixture.save().await?;
    data.put_string("Dimension", "gone:moon".to_string());
    data.put_list("Pos", [GONE.x, GONE.y, GONE.z].map(NbtTag::Double).to_vec());
    let id = fixture.player.gameprofile.id;
    PlayerDataStorage::new(fixture.server.player_data_storage.data_path(), true)
        .save_player_data(&id, data.clone())?;
    let (joined, world, _profile) = fixture
        .server
        .add_player(
            fixture.player.client.clone(),
            fixture.player.gameprofile.clone(),
            None,
        )
        .ok_or("the player did not join")?;
    assert_eq!(world.dimension, Dimension::OVERWORLD);
    fixture.load_world_spawn().await;
    without_answer(world.spawn_java_player(&fixture.server.basic_config, &joined, &fixture.server))
        .await;
    let position = joined.get_entity().pos.load();
    let level = fixture.server.level_info.load();
    // The respawn radius is 10 blocks. The seed is random, and some seeds have a far world spawn.
    let is_near = |place: f64, spawn: i32| (place - f64::from(spawn)).abs() < 16.0;
    assert!(
        is_near(position.x, level.spawn_x) && is_near(position.z, level.spawn_z),
        "joined at {position:?}, the world spawn is {}, {}",
        level.spawn_x,
        level.spawn_z
    );
    fixture
        .server
        .player_data_storage
        .handle_player_leave(&fixture.server, &joined)
        .await?;
    let saved = fixture
        .server
        .player_data_storage
        .load_data(&id)?
        .ok_or("no player file")?;
    assert_eq!(saved.get_string("Dimension"), Some("gone:moon"));
    assert_eq!(saved.get("Pos"), data.get("Pos"));
    Ok(())
}

fn put_ride(data: &mut NbtCompound, ride: NbtCompound, attach: Uuid) {
    let mut root_vehicle = NbtCompound::new();
    root_vehicle.put_uuid("Attach", attach);
    root_vehicle.put_compound("Entity", ride);
    data.put_compound("RootVehicle", root_vehicle);
}

/// A mount of an absent type waits in the player file. Another vehicle that the player rides then
/// stays in the world when the player leaves.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_mount_of_an_absent_type_waits_in_the_player_file() -> TestResult {
    let fixture = fixture().await?;
    let mut data = fixture.save().await?;
    let uuid = Uuid::new_v4();
    let ride = absent_entity(uuid);
    put_ride(&mut data, ride.clone(), uuid);
    fixture.read(&data);
    fixture
        .world
        .announce_player_join(&fixture.player, &fixture.server)
        .await;
    // Only its place changes: it goes with its player.
    let assert_waits = |saved: &NbtCompound| {
        let Some([x, y, z]) = saved.get_list("Pos") else {
            panic!("the player has no position");
        };
        let [x, y, z] = [x, y, z].map(|part| part.extract_double().unwrap());
        let mut placed = ride.clone();
        crate::entity::unread::place_record(&mut placed, Vector3::new(x, y, z));
        assert_eq!(saved_ride(saved), Some(&placed));
    };
    assert_waits(&fixture.save().await?);

    let boat = board_boat(&fixture.world, &fixture.player);
    let boat = boat.get_entity().entity_uuid;
    assert_waits(&fixture.save().await?);
    fixture.player.remove(true).await;
    fixture.player.save_on_disconnect(&fixture.server).await;
    assert_eq!(live_copies(&fixture.world, boat), 1);
    let saved = fixture
        .server
        .player_data_storage
        .load_data(&fixture.player.gameprofile.id)?
        .ok_or("no player file")?;
    assert_waits(&saved);
    assert_eq!(copies(&fixture.records().await?, boat), 1);
    Ok(())
}

/// The ride of a player in an absent dimension keeps its place there with the player.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_waiting_ride_stays_in_the_absent_dimension_with_its_player() -> TestResult {
    let fixture = fixture().await?;
    let mut data = fixture.save().await?;
    let uuid = Uuid::new_v4();
    let mut ride = absent_entity(uuid);
    crate::entity::unread::place_record(&mut ride, GONE);
    put_ride(&mut data, ride.clone(), uuid);
    data.put_string("Dimension", "gone:moon".to_string());
    data.put_list("Pos", [GONE.x, GONE.y, GONE.z].map(NbtTag::Double).to_vec());
    fixture.read(&data);
    fixture.player.get_entity().set_pos(POS);
    fixture
        .world
        .announce_player_join(&fixture.player, &fixture.server)
        .await;
    let saved = fixture.save().await?;
    assert_eq!(saved_ride(&saved), Some(&ride));
    assert_eq!(saved.get("Pos"), data.get("Pos"));

    // The game gave the player another place, so the ride follows.
    fixture.player.forget_unread_position();
    let saved = fixture.save().await?;
    let ride = saved_ride(&saved).ok_or("no ride")?;
    assert_eq!(ride.get("Pos"), saved.get("Pos"));
    assert_ne!(ride.get("Pos"), data.get("Pos"));
    Ok(())
}

struct NoBoats;

impl EventRwHandler<EntitySpawnEvent> for NoBoats {
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntitySpawnEvent,
    ) -> BoxFuture<'a, ()> {
        event.cancelled = event.entity_type == EntityType::OAK_BOAT.id.to_string();
        Box::pin(async {})
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_cancelled_spawn_of_the_vehicle_keeps_it_in_the_player_file() -> TestResult {
    let fixture = fixture().await?;
    let boat = from_type(&EntityType::OAK_BOAT, POS, &fixture.world, Uuid::new_v4());
    let uuid = boat.get_entity().entity_uuid;
    let mut ride = NbtCompound::new();
    EntityBase::write_nbt(boat.as_ref(), &mut ride);
    let mut data = fixture.save().await?;
    put_ride(&mut data, ride.clone(), uuid);
    fixture.read(&data);
    fixture
        .server
        .plugin_manager
        .register_blocking::<EntitySpawnEvent, _>(Arc::new(NoBoats), EventPriority::Normal, None);
    fixture
        .world
        .announce_player_join(&fixture.player, &fixture.server)
        .await;
    assert_eq!(live_copies(&fixture.world, uuid), 0);
    assert_eq!(saved_ride(&fixture.save().await?), Some(&ride));
    Ok(())
}

/// Spawns a boat that carries a passenger of an absent type, and returns the boat and the UUID of
/// the passenger.
fn boat_with_absent_rider(fixture: &Fixture) -> (Arc<dyn EntityBase>, NbtCompound, Uuid) {
    let uuid = Uuid::new_v4();
    let rider = absent_entity(uuid);
    let boat = from_type(&EntityType::OAK_BOAT, POS, &fixture.world, Uuid::new_v4());
    let mut data = NbtCompound::new();
    EntityBase::write_nbt(boat.as_ref(), &mut data);
    data.put_list("Passengers", vec![NbtTag::Compound(rider.clone())]);
    let boat = crate::entity::r#type::load_entity_from_nbt(&data, POS, &fixture.world)
        .expect("a boat loads");
    assert!(fixture.world.spawn_entity(boat.clone()));
    (boat, rider, uuid)
}

/// A passenger of an absent type stays on its vehicle through saves and a chunk change, and gets
/// one record of its own where the vehicle is destroyed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_passenger_of_an_absent_type_stays_once() -> TestResult {
    let fixture = fixture().await?;
    let (boat, rider, uuid) = boat_with_absent_rider(&fixture);
    fixture.records().await?;
    let records = fixture.records().await?;
    assert_eq!(copies(&records, uuid), 1);
    let saved = records
        .iter()
        .find_map(|record| record.get_list("Passengers"))
        .ok_or("the boat has no passengers")?;
    assert_eq!(saved, [NbtTag::Compound(rider)]);
    let mut view = NbtCompound::new();
    EntityBase::write_nbt(boat.as_ref(), &mut view);
    assert!(!view.has("Passengers"));

    boat.get_entity().set_pos(Vector3::new(12.5, 64.0, 3.5));
    fixture.world.remove_entity(boat.as_ref());
    fixture.records().await?;
    let records = fixture.records().await?;
    assert_eq!(copies(&records, uuid), 1);
    let own = records
        .iter()
        .find(|record| record.get_uuid("UUID") == Some(uuid))
        .ok_or("the passenger has no record")?;
    assert_eq!(own.get_int("Mana"), Some(7));
    assert_eq!(
        own.get_list("Pos"),
        Some(&[12.5, 64.0, 3.5].map(NbtTag::Double)[..])
    );
    assert_eq!(own.get_list("Passengers").map(<[NbtTag]>::len), Some(1));

    // The unload of the chunk keeps it too.
    fixture
        .world
        .set_chunk_forced_for_test(Vector2::new(0, 0), false);
    fixture.world.update_active_chunks();
    fixture
        .world
        .remove_entities_in_chunks([Vector2::new(0, 0)])
        .await;
    assert_eq!(copies(&fixture.records().await?, uuid), 1);
    Ok(())
}

/// The passenger leaves with the vehicle in `RootVehicle.Entity`, and not in the chunk.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_passenger_of_an_absent_type_leaves_with_the_ride_of_a_player() -> TestResult {
    let fixture = fixture().await?;
    let (boat, _, uuid) = boat_with_absent_rider(&fixture);
    assert!(
        boat.get_entity()
            .add_passenger(boat.clone(), fixture.player.clone())
    );
    fixture.records().await?;
    fixture.player.remove(true).await;
    fixture.player.save_on_disconnect(&fixture.server).await;
    let saved = fixture
        .server
        .player_data_storage
        .load_data(&fixture.player.gameprofile.id)?
        .ok_or("no player file")?;
    assert_eq!(copies(saved_ride(&saved), uuid), 1);
    assert_eq!(copies(&fixture.records().await?, uuid), 0);

    // The next join puts both back into the world, once.
    let (player, _peer) =
        test_support::java_sound_recipient(&fixture.server, &fixture.world, "Again")?;
    NBTStorage::read_nbt_non_mut(player.as_ref(), &saved);
    fixture
        .world
        .announce_player_join(&player, &fixture.server)
        .await;
    assert!(player.get_entity().has_vehicle());
    player.get_entity().stop_riding();
    assert_eq!(copies(&fixture.records().await?, uuid), 1);
    Ok(())
}

/// A Bedrock player gets the same refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_bedrock_player_with_two_broken_files_is_refused() -> TestResult {
    let fixture = fixture().await?;
    let client = crate::net::bedrock::nethernet::test_client(&fixture.server).await?;
    let id = fixture.player.gameprofile.id;
    fixture.save().await?;
    let folder = fixture.server.player_data_storage.data_path().to_path_buf();
    for name in [format!("{id}.dat"), format!("{id}.dat_old")] {
        std::fs::write(folder.join(name), b"broken")?;
    }
    let before = player_files(&folder)?;
    let joined = fixture.server.add_player(
        Arc::new(crate::net::ClientPlatform::Bedrock(client.clone())),
        fixture.player.gameprofile.clone(),
        None,
    );
    assert!(joined.is_none());
    assert!(client.is_closed());
    assert!(player_files(&folder)? == before, "a player file changed");
    Ok(())
}

/// A key that the server writes and does not list as modelled would come back from the file after
/// the game removed it.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn every_key_of_a_player_save_is_modelled() -> TestResult {
    let fixture = fixture().await?;
    let entity = fixture.player.get_entity();
    entity.set_custom_name(pumpkin_util::text::TextComponent::text("Keeper"));
    *fixture.player.last_death_location.lock().unwrap() =
        Some(("minecraft:overworld".to_string(), BlockPos::new(1, 2, 3)));
    fixture
        .player
        .raid_omen_position
        .store(Some(BlockPos::new(1, 2, 3)));
    fixture.player.set_respawn_point(
        Dimension::OVERWORLD,
        BlockPos::new(1, 64, 1),
        0.0,
        0.0,
        true,
    );
    board_boat(&fixture.world, &fixture.player);
    let saved = fixture.save().await?;
    let unknown: Vec<_> = saved
        .child_tags
        .keys()
        .map(ToString::to_string)
        .filter(|key| !crate::entity::player::is_modelled_key(key))
        .collect();
    assert!(unknown.is_empty(), "{unknown:?}");
    for key in [
        "CustomName",
        "LastDeathLocation",
        "raid_omen_position",
        "respawn",
        "RootVehicle",
    ] {
        assert!(saved.has(key), "{key} is not in the save");
    }
    Ok(())
}

/// The way back from the End is no death: the player keeps the inactive effects.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_return_from_the_end_keeps_inactive_data_and_a_death_drops_it() -> TestResult {
    let mut fixture = fixture().await?;
    drain(std::mem::replace(&mut fixture.peer, tokio::io::duplex(1).0));
    let mut data = fixture.save().await?;
    with_absent_effect_and_attribute(&mut data);
    fixture.read(&data);
    fixture.load_world_spawn().await;
    without_answer(fixture.world.respawn_player(&fixture.player, true)).await;
    let saved = fixture.save().await?;
    assert!(ids(&saved, "active_effects").contains(&"gone:shock".to_string()));
    assert_eq!(
        attribute(&saved, "gone:max_mana"),
        attribute(&data, "gone:max_mana")
    );
    without_answer(fixture.world.respawn_player(&fixture.player, false)).await;
    let saved = fixture.save().await?;
    assert!(ids(&saved, "active_effects").is_empty());
    let mana = attribute(&saved, "gone:max_mana").ok_or("the attribute is lost")?;
    assert!(!mana.has("modifiers"));
    Ok(())
}

/// Vanilla `ServerPlayer#restoreFrom` with `restoreAll` keeps the health, the food and the
/// effects. A death resets them.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_return_from_the_end_keeps_the_health_the_food_and_the_effects() -> TestResult {
    let mut fixture = fixture().await?;
    drain(std::mem::replace(&mut fixture.peer, tokio::io::duplex(1).0));
    fixture.load_world_spawn().await;
    let player = &fixture.player;
    let living = &player.living_entity;
    living.add_effect(Effect::new(&StatusEffect::SPEED, 6000, 1));
    living.set_health(7.0);
    player.hunger_manager.level.store(9);
    let state = || {
        (
            living.health.load(),
            player.hunger_manager.level.load(),
            living.has_effect(&StatusEffect::SPEED),
            living.get_attribute_value(&Attributes::MOVEMENT_SPEED),
        )
    };
    let before = state();
    let (_, _, has_speed, fast) = before;
    assert!(has_speed);

    without_answer(fixture.world.respawn_player(player, true)).await;
    assert_eq!(state(), before);

    without_answer(fixture.world.respawn_player(player, false)).await;
    let (health, food, has_speed, slow) = state();
    assert_eq!((health, food, has_speed), (20.0, 20, false));
    assert!(slow < fast, "{slow} {fast}");
    Ok(())
}

/// Vanilla `ServerPlayer#restoreFrom`: the new player takes the base values, and the permanent
/// modifiers only when it did not die.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_respawn_restores_the_attributes_as_vanilla() -> TestResult {
    let mut fixture = fixture().await?;
    drain(std::mem::replace(&mut fixture.peer, tokio::io::duplex(1).0));
    fixture.load_world_spawn().await;
    let living = &fixture.player.living_entity;
    let modifier = |id: &str| Modifier {
        id: id.to_owned(),
        amount: 2.0,
        operation: ModifierOperation::Add,
    };
    let state = || {
        (
            living.get_attribute_base(&Attributes::MAX_HEALTH),
            living.get_attribute_value(&Attributes::MAX_HEALTH),
            living.get_attribute_value(&Attributes::ARMOR),
        )
    };
    living.set_attribute_base(&Attributes::MAX_HEALTH, 30.0);
    living.update_attribute(&Attributes::MAX_HEALTH, |instance| {
        instance.add_or_replace_permanent_modifier(modifier("test:permanent"));
    });
    living.update_attribute(&Attributes::ARMOR, |instance| {
        instance.add_or_replace_modifier(modifier("test:transient"));
    });
    assert_eq!(state(), (30.0, 32.0, 2.0));

    without_answer(fixture.world.respawn_player(&fixture.player, true)).await;
    assert_eq!(state(), (30.0, 32.0, 0.0));
    without_answer(fixture.world.respawn_player(&fixture.player, false)).await;
    assert_eq!(state(), (30.0, 30.0, 0.0));
    assert_eq!(living.health.load(), 30.0);
    Ok(())
}

/// The inactive passenger goes with its vehicle to another world, once.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_passenger_of_an_absent_type_changes_the_world_with_its_vehicle() -> TestResult {
    let fixture = fixture().await?;
    let other = fixture
        .server
        .create_world("arena".to_owned(), Dimension::OVERWORLD);
    assert!(!Arc::ptr_eq(&other, &fixture.world));
    force_test_chunk(&other);
    other.update_active_chunks();
    other.level.wait_for_tasks().await;
    let (boat, _, uuid) = boat_with_absent_rider(&fixture);
    assert_eq!(copies(&fixture.records().await?, uuid), 1);
    boat.teleport(POS, None, None, other.clone());
    let here = fixture.records().await?;
    let there = other.level.get_entity_chunk(Vector2::new(0, 0)).await;
    let there = there.data.lock().unwrap().clone();
    assert_eq!(
        (copies(&here, uuid), copies(&there, uuid)),
        (0, 1),
        "left behind: {here:?}"
    );
    Ok(())
}

/// The vehicle of a player is destroyed: the player save alone moves the inactive passenger from
/// the player file to the chunk.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_player_save_moves_the_passenger_of_a_destroyed_ride_to_its_chunk() -> TestResult {
    let fixture = fixture().await?;
    let (boat, _, uuid) = boat_with_absent_rider(&fixture);
    assert!(
        boat.get_entity()
            .add_passenger(boat.clone(), fixture.player.clone())
    );
    assert_eq!(copies(saved_ride(&fixture.save().await?), uuid), 1);
    fixture.world.remove_entity(boat.as_ref());
    let saved = fixture.save().await?;
    assert_eq!(copies(saved_ride(&saved), uuid), 0);
    let chunk = fixture
        .world
        .level
        .get_entity_chunk(Vector2::new(0, 0))
        .await;
    let records = chunk.data.lock().unwrap().clone();
    assert_eq!(copies(&records, uuid), 1);
    Ok(())
}

/// A save writes no file for a player whose join is not done, and its ride stays in the chunk.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_save_during_a_join_writes_no_player_file() -> TestResult {
    let fixture = fixture().await?;
    let boat = board_boat(&fixture.world, &fixture.player);
    let uuid = boat.get_entity().entity_uuid;
    let id = fixture.player.gameprofile.id;
    let client = fixture.player.client.java().ok_or("no Java client")?;
    let storage = &fixture.server.player_data_storage;

    client.spawn_pending.store(true, Ordering::Release);
    fixture.server.save_all().await?;
    assert!(storage.load_data(&id)?.is_none());
    assert_eq!(copies(&fixture.records().await?, uuid), 1);

    client.spawn_pending.store(false, Ordering::Release);
    let saved = fixture.save().await?;
    assert_eq!(copies(saved_ride(&saved), uuid), 1);
    assert_eq!(copies(&fixture.records().await?, uuid), 0);
    Ok(())
}

/// The stored entities of the chunk do not load: the record of the inactive passenger waits.
#[cfg(unix)]
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_record_of_an_absent_type_waits_until_its_chunk_loads() -> TestResult {
    use std::os::unix::fs::PermissionsExt;
    let folder = tempfile::tempdir()?;
    let beyond = Vector3::new(24.5, 64.0, 8.5);
    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let cow = from_type(&EntityType::COW, beyond, &world, Uuid::new_v4());
    assert!(world.spawn_entity(cow));
    world.save().await?;
    server.shutdown().await;

    let server = test_support::server(&folder).await?;
    let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
    let region = world.level.level_folder.entities_folder.join("r.0.0.mca");
    let mode = std::fs::metadata(&region)?.permissions();
    std::fs::set_permissions(&region, std::fs::Permissions::from_mode(0o000))?;
    if std::fs::read(&region).is_ok() {
        // No mode stops root.
        return Ok(());
    }
    let uuid = Uuid::new_v4();
    let boat = from_type(&EntityType::OAK_BOAT, beyond, &world, Uuid::new_v4());
    boat.get_entity().keep_unread_passenger(absent_entity(uuid));
    assert!(world.spawn_entity(boat.clone()));
    world.remove_entity(boat.as_ref());
    let _ = world.save().await;
    std::fs::set_permissions(&region, mode)?;
    world.save().await?;
    let chunk = world.level.get_entity_chunk(Vector2::new(1, 0)).await;
    let records = chunk.data.lock().unwrap().clone();
    assert_eq!((copies(&records, uuid), records.len()), (1, 2));
    server.shutdown().await;
    Ok(())
}

/// The plugin data of a world comes back after a restart, for each dimension its own.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn plugin_world_data_survives_a_restart_and_a_broken_file() -> TestResult {
    let folder = tempfile::tempdir()?;
    let dimensions = [Dimension::OVERWORLD, Dimension::THE_NETHER];
    let world =
        |dimension: &Dimension| test_support::world_in_dimension(&folder, dimension.clone());
    let get = |world: &World| world.get_custom_data("plugin", "value");
    for (value, dimension) in (1..).zip(&dimensions) {
        let world = world(dimension);
        world.set_custom_data("plugin", "value", NbtTag::Int(value));
        world.save().await?;
        world.save().await?;
    }
    for (value, dimension) in (1..).zip(&dimensions) {
        assert_eq!(get(&world(dimension)), Some(NbtTag::Int(value)));
    }

    let world_of = world(&dimensions[0]);
    let file = world_of
        .level
        .level_folder
        .dim_folder
        .join("pumpkin_dimension_data.nbt");
    let good = std::fs::read(&file)?;
    // The older copy is used, and the broken file stays under another name.
    std::fs::write(&file, &good[..good.len() / 2])?;
    let restarted = world(&dimensions[0]);
    assert_eq!(get(&restarted), Some(NbtTag::Int(1)));
    let corrupted = std::fs::read_dir(file.parent().ok_or("no folder")?)?
        .filter_map(Result::ok)
        .find(|entry| entry.file_name().to_string_lossy().contains("_corrupted_"))
        .ok_or("no copy of the broken file")?;
    assert_eq!(std::fs::read(corrupted.path())?, &good[..good.len() / 2]);

    // Removed data does not come back.
    restarted.remove_custom_data("plugin", "value");
    restarted.save().await?;
    assert_eq!(get(&world(&dimensions[0])), None);

    // An error of the disk: nothing is written.
    std::fs::remove_file(&file)?;
    std::fs::create_dir(&file)?;
    let unread = world(&dimensions[0]);
    unread.save().await?;
    unread.set_custom_data("plugin", "value", NbtTag::Int(3));
    let failed = unread.save().await.err().ok_or("the change is lost")?;
    assert!(failed.contains("plugin data"), "{failed}");
    assert!(file.is_dir());
    Ok(())
}

fn shared_file(folder: &tempfile::TempDir, value: i32) -> TestResult {
    let mut plugin = NbtCompound::new();
    plugin.put_int("value", value);
    let mut data = NbtCompound::new();
    data.put_compound("plugin", plugin);
    let bytes = pumpkin_nbt::Nbt::from(data).try_write()?;
    std::fs::write(folder.path().join("pumpkin_custom_data.nbt"), bytes)?;
    Ok(())
}

/// The file that all dimensions shared goes once, and to the overworld only, in the old and in the
/// new folders: a copy for each dimension would multiply what it holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn the_shared_plugin_data_is_imported_once() -> TestResult {
    let value = |world: &World| world.get_custom_data("plugin", "value");
    for old_layout in [false, true] {
        let folder = tempfile::tempdir()?;
        let dimensions = folder.path().join("dimensions");
        let (overworld, nether) = if old_layout {
            (folder.path().to_path_buf(), folder.path().join("DIM-1"))
        } else {
            let vanilla = dimensions.join("minecraft");
            (vanilla.join("overworld"), vanilla.join("the_nether"))
        };
        let moon = dimensions.join("gone").join("far").join("moon");
        for dimension in [&overworld, &nether, &moon] {
            std::fs::create_dir_all(dimension.join("region"))?;
        }
        shared_file(&folder, 7)?;
        let world =
            |dimension: &Dimension| test_support::world_in_dimension(&folder, dimension.clone());

        let first = world(&Dimension::OVERWORLD);
        assert_eq!(first.level.level_folder.dim_folder, overworld);
        assert_eq!(value(&first), Some(NbtTag::Int(7)), "old: {old_layout}");
        first.set_custom_data("plugin", "value", NbtTag::Int(8));
        first.save().await?;
        assert_eq!(value(&world(&Dimension::THE_NETHER)), None);
        assert_eq!(value(&world(&Dimension::THE_END)), None);
        assert!(!moon.join("pumpkin_dimension_data.nbt").exists());
        assert_eq!(value(&world(&Dimension::OVERWORLD)), Some(NbtTag::Int(8)));
        let imported = folder.path().join("pumpkin_custom_data.nbt_imported");
        assert!(imported.exists(), "the original bytes stay");
    }
    Ok(())
}

/// The server crashed after the import and before the new name of the shared file: the overworld
/// keeps its newer data. The folder of a plugin world without an overworld gives it to that world.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_import_of_plugin_data_keeps_newer_data() -> TestResult {
    let value = |world: &World| world.get_custom_data("plugin", "value");
    let folder = tempfile::tempdir()?;
    let world =
        |dimension: &Dimension| test_support::world_in_dimension(&folder, dimension.clone());
    let overworld = world(&Dimension::OVERWORLD);
    std::fs::create_dir_all(overworld.level.level_folder.dim_folder.join("region"))?;
    overworld.set_custom_data("plugin", "value", NbtTag::Int(8));
    overworld.save().await?;
    shared_file(&folder, 7)?;
    assert_eq!(value(&world(&Dimension::THE_NETHER)), None);
    assert_eq!(value(&world(&Dimension::OVERWORLD)), Some(NbtTag::Int(8)));

    let arena = tempfile::tempdir()?;
    shared_file(&arena, 7)?;
    let end = test_support::world_in_dimension(&arena, Dimension::THE_END);
    assert_eq!(value(&end), Some(NbtTag::Int(7)));
    Ok(())
}

/// Two saves that wait write in the order of their copies, so the file has the last data.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn an_older_save_of_plugin_data_never_wins() -> TestResult {
    let folder = tempfile::tempdir()?;
    let world = test_support::world_in_dimension(&folder, Dimension::OVERWORLD);
    let saves = world.saves();
    let running = saves.hold_writes().await;
    let mut waiting = Vec::new();
    for value in [1, 2] {
        world.set_custom_data("plugin", "value", NbtTag::Int(value));
        let world = world.clone();
        waiting.push(tokio::spawn(async move { world.save().await }));
        while saves.queued_writes() < waiting.len() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }
    drop(running);
    for save in waiting {
        save.await??;
    }
    let file = test_support::world_in_dimension(&folder, Dimension::OVERWORLD);
    assert_eq!(
        file.get_custom_data("plugin", "value"),
        Some(NbtTag::Int(2))
    );
    Ok(())
}
