//! Saved entities whose block state names a block of an absent mod, or a property that this
//! server does not have.

use super::*;
use crate::entity::Entity;
use crate::entity::ai::goal::{Goal, pick_up_block::PickUpBlockGoal};
use crate::entity::decoration::display::BlockDisplayEntity;
use crate::entity::mob::{Mob, enderman::EndermanEntity};
use crate::entity::r#type::load_entity_from_nbt;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_world::block::state_nbt::block_state_to_nbt;
use pumpkin_world::chunk::entity_record_uuids;

/// The entities whose whole content is a block state, with the key that holds it.
const BLOCK_ENTITIES: [(&str, &str); 2] = [
    ("minecraft:falling_block", "BlockState"),
    ("minecraft:block_display", "block_state"),
];

fn lamp() -> NbtTag {
    let mut properties = NbtCompound::new();
    properties.put_string("lit", "true".to_owned());
    let mut lamp = NbtCompound::new();
    lamp.put_string("id", "gone:lamp".to_owned());
    lamp.put_compound("properties", properties);
    NbtTag::Compound(lamp)
}

fn record(kind: &str, key: &str, block: NbtTag) -> (NbtCompound, Uuid) {
    let uuid = Uuid::new_v4();
    let mut record = NbtCompound::new();
    record.put_string("id", kind.to_owned());
    record.put_uuid("UUID", uuid);
    record.put_list("Pos", [8.5, 64.0, 8.5].map(NbtTag::Double).to_vec());
    record.put(key, block);
    (record, uuid)
}

/// Activates the entity chunk `HERE` after `change` edited its records.
async fn activate(world: &Arc<World>, change: impl FnOnce(&mut Vec<NbtCompound>)) {
    // Before the chunk loads: that makes its entities live.
    let chunk = world.level.get_entity_chunk(HERE).await;
    change(&mut chunk.data.lock().unwrap());
    chunk.mark_dirty(true);
    load_test_chunks(world, &[HERE]);
    world.level.wait_for_tasks().await;
    world.activate_entity_chunk(&chunk);
}

async fn saved_records(folder: &tempfile::TempDir) -> Counted<Vec<NbtCompound>> {
    crashed(folder, async |_, world: Arc<World>| {
        let chunk = world.level.get_entity_chunk(HERE).await;
        let records = chunk.data.lock().unwrap().clone();
        Ok(records)
    })
    .await
}

fn copies(records: &[NbtCompound], uuid: Uuid) -> usize {
    let mut uuids = Vec::new();
    for record in records {
        entity_record_uuids(record, &mut uuids);
    }
    uuids.iter().filter(|other| **other == uuid).count()
}

/// The record of `uuid`, on its own or as the passenger of a vehicle.
fn find(records: &[NbtCompound], uuid: Uuid) -> Option<NbtCompound> {
    records.iter().find_map(|record| {
        if record.get_uuid("UUID") == Some(uuid) {
            return Some(record.clone());
        }
        let passengers: Vec<NbtCompound> = record
            .get_list("Passengers")?
            .iter()
            .filter_map(|passenger| passenger.extract_compound().cloned())
            .collect();
        find(&passengers, uuid)
    })
}

/// Gives the block back: the record names a block that the server has.
fn return_block(records: &mut [NbtCompound], key: &str) {
    for record in records {
        if record.child_tags.contains_key(key) {
            record.put(key, NbtTag::String("minecraft:stone".into()));
        }
        if let Some(NbtTag::List(passengers)) = record.child_tags.get_mut("Passengers") {
            for passenger in passengers {
                if let NbtTag::Compound(passenger) = passenger {
                    return_block(std::slice::from_mut(passenger), key);
                }
            }
        }
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_block_entity_of_an_absent_block_stays_in_the_save() -> TestResult {
    for (kind, key) in BLOCK_ENTITIES {
        for rides in [false, true] {
            let case = format!("{kind}, passenger: {rides}");
            let (entity, uuid) = record(kind, key, lamp());
            let root = if rides {
                let passengers = NbtTag::List(vec![NbtTag::Compound(entity.clone())]);
                record("minecraft:oak_boat", "Passengers", passengers).0
            } else {
                entity.clone()
            };

            let (folder, server, world) = started(&[]).await?;
            activate(&world, |records| records.push(root)).await;
            for _ in 0..2 {
                server.save_all().await?;
                assert_eq!(live_copies(&world, uuid), 0, "{case}");
                let saved = saved_records(&folder).await?;
                assert_eq!(copies(&saved, uuid), 1, "{case}");
                assert_eq!(find(&saved, uuid).as_ref(), Some(&entity), "{case}");
            }
            server.shutdown().await;

            let (folder, server, world) = after_a_crash(&folder).await?;
            activate(&world, |records| return_block(records, key)).await;
            server.save_all().await?;
            assert_eq!(live_copies(&world, uuid), 1, "{case}");
            assert_eq!(copies(&saved_records(&folder).await?, uuid), 1, "{case}");
            server.shutdown().await;
        }
    }
    Ok(())
}

fn saved(entity: &Arc<dyn EntityBase>) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    entity.save_nbt(&mut nbt);
    nbt
}

fn load(world: &Arc<World>, record: &NbtCompound) -> Counted<Arc<dyn EntityBase>> {
    Ok(load_entity_from_nbt(record, POS, world).ok_or("the entity did not load")?)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_enderman_keeps_the_carried_block_of_an_absent_mod() -> TestResult {
    const KEY: &str = "carriedBlockState";
    let (_folder, server, world) = started(&[HERE]).await?;
    let entity = load(&world, &record("minecraft:enderman", KEY, lamp()).0)?;
    let enderman = entity
        .cast_any()
        .downcast_ref::<EndermanEntity>()
        .ok_or("no enderman")?;
    assert_eq!(enderman.get_carried_block(), None);
    assert_eq!(saved(&entity).get(KEY), Some(&lamp()));
    let keeps = entity
        .get_mob()
        .ok_or("no mob")?
        .requires_custom_persistence();
    assert!(keeps, "a despawn would drop the kept block");

    let stone = Block::STONE.default_state.id;
    enderman.set_carried_block(Some(stone));
    let stone = NbtTag::Compound(block_state_to_nbt(stone));
    assert_eq!(saved(&entity).get(KEY), Some(&stone));
    enderman.set_carried_block(None);
    assert_eq!(saved(&entity).get(KEY), None);
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_enderman_with_a_kept_block_picks_up_no_other() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let enderman = EndermanEntity::new(Entity::new(world, POS, &EntityType::ENDERMAN));
    let mut pick_up = PickUpBlockGoal::new(Arc::downgrade(&enderman));
    let mut starts = || (0..1000).any(|_| pick_up.can_start(enderman.as_ref()));
    assert!(starts());
    enderman.mob_read_nbt(&record("minecraft:enderman", "carriedBlockState", lamp()).0);
    assert!(!starts());
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_minecart_keeps_the_display_block_of_an_absent_mod() -> TestResult {
    const KEY: &str = "DisplayState";
    let (_folder, server, world) = started(&[HERE]).await?;
    let mut cart = record("minecraft:minecart", KEY, lamp()).0;
    let entity = load(&world, &cart)?;
    assert_eq!(saved(&entity).get(KEY), Some(&lamp()));

    let stone = NbtTag::Compound(block_state_to_nbt(Block::STONE.default_state.id));
    cart.put(KEY, stone.clone());
    entity.read_custom_nbt(&cart);
    assert_eq!(saved(&entity).get(KEY), Some(&stone));

    cart.put(KEY, lamp());
    entity.read_custom_nbt(&cart);
    cart.child_tags.remove(KEY);
    entity.read_custom_nbt(&cart);
    assert_eq!(saved(&entity).get(KEY), None);
    server.shutdown().await;
    Ok(())
}

/// Vanilla `BlockState.CODEC` writes a default state as its bare name.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_falling_block_and_a_minecart_read_a_bare_block_name() -> TestResult {
    let (_folder, server, world) = started(&[HERE]).await?;
    let gravel = NbtTag::String("minecraft:gravel".into());
    let written = NbtTag::Compound(block_state_to_nbt(Block::GRAVEL.default_state.id));
    for (kind, key) in [
        ("minecraft:falling_block", "BlockState"),
        ("minecraft:minecart", "DisplayState"),
    ] {
        let entity = load(&world, &record(kind, key, gravel.clone()).0)?;
        assert_eq!(saved(&entity).get(key), Some(&written), "{kind}");
    }
    server.shutdown().await;
    Ok(())
}

/// Vanilla drops the property at the load. The save keeps it until the block of the entity changes.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_entity_keeps_the_unknown_property_of_a_known_block() -> TestResult {
    let mut properties = NbtCompound::new();
    properties.put_string("axis", "x".to_owned());
    properties.put_string("gone", "1".to_owned());
    let mut log = NbtCompound::new();
    log.put_string("id", "minecraft:oak_log".to_owned());
    log.put_compound("properties", properties);
    let log = NbtTag::Compound(log);
    let stone = Block::STONE.default_state.id;
    let stone_tag = NbtTag::Compound(block_state_to_nbt(stone));

    let (_folder, server, world) = started(&[HERE]).await?;
    for (kind, key) in [
        ("minecraft:falling_block", "BlockState"),
        ("minecraft:block_display", "block_state"),
        ("minecraft:enderman", "carriedBlockState"),
        ("minecraft:minecart", "DisplayState"),
        ("minecraft:tnt", "block_state"),
        ("minecraft:arrow", "inBlockState"),
        ("minecraft:trident", "inBlockState"),
    ] {
        let entity = load(&world, &record(kind, key, log.clone()).0)?;
        assert_eq!(saved(&entity).get(key), Some(&log), "{kind}");
        let again = load(&world, &saved(&entity))?;
        assert_eq!(saved(&again).get(key), Some(&log), "{kind}");

        if let Some(enderman) = entity.cast_any().downcast_ref::<EndermanEntity>() {
            assert!(enderman.get_carried_block().is_some());
            enderman.set_carried_block(Some(stone));
            assert_eq!(saved(&entity).get(key), Some(&stone_tag), "{kind}");
        }
        if let Some(display) = entity.cast_any().downcast_ref::<BlockDisplayEntity>() {
            display.set_block_state(i32::from(stone.as_u16()));
            assert_eq!(saved(&entity).get(key), Some(&stone_tag), "{kind}");
        }
    }
    server.shutdown().await;
    Ok(())
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_arrow_keeps_the_block_of_an_absent_mod() -> TestResult {
    const KEY: &str = "inBlockState";
    let (_folder, server, world) = started(&[HERE]).await?;
    for kind in ["minecraft:arrow", "minecraft:trident"] {
        let entity = load(&world, &record(kind, KEY, lamp()).0)?;
        assert_eq!(saved(&entity).get(KEY), Some(&lamp()), "{kind}");
    }
    server.shutdown().await;
    Ok(())
}
