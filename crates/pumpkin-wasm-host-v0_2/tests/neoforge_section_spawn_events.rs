//! `BlockEvent.FarmlandTrampleEvent`, `EntityEvent.EnteringSection`,
//! `EntityEvent.EntityConstructing` and `LevelEvent.CreateSpawnPosition` of `NeoForge` 26.3 reach
//! v0.2 plugins: a v0.2 handler receives each event with its `NeoForge` fields and cancels the
//! cancellable ones, and the host keeps the fields that `NeoForge` cannot set.
#![expect(
    clippy::panic,
    reason = "a test fails on the first unexpected record"
)]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

mod guest;

use std::sync::Arc;

use guest::{fire, is_shared_world, plugin, resource};
use pumpkin_core::{
    entity::{Entity, EntityBase, r#type::from_type},
    plugin::level::{
        BlockEventFarmlandTrampleEvent, EntityEventEnteringSection, EntityEventEntityConstructing,
        LevelEventCreateSpawnPosition,
    },
};
use pumpkin_data::{Block, entity::EntityType};
use pumpkin_util::math::{
    position::BlockPos,
    vector3::{Vector3, packed_chunk_pos},
};
use pumpkin_wasm_host_v0_2::pumpkin::plugin::event::Event;

fn create(entity_type: &'static EntityType) -> Arc<dyn EntityBase> {
    from_type(
        entity_type,
        Vector3::new(0.5, 70.0, 0.5),
        &support::world(),
        uuid::Uuid::new_v4(),
    )
}

#[test]
fn a_plugin_cancels_a_farmland_trample() {
    let zombie = create(&EntityType::ZOMBIE);
    let zombie_id = zombie.get_entity().entity_id;
    let farmland = Block::FARMLAND.default_state;
    let manager = plugin::<BlockEventFarmlandTrampleEvent, _>(move |event, state| {
        let Event::BlockEventFarmlandTrampleEvent(data) = event else {
            panic!("expected farmland trample");
        };
        assert_eq!(
            resource(state, &data.entity).get_entity().entity_id,
            zombie_id
        );
        assert!(is_shared_world(state, &data.target_world));
        assert_eq!(
            (data.block_pos.x, data.block_pos.y, data.block_pos.z),
            (1, 64, -2)
        );
        assert_eq!(data.state_id, farmland.id.as_u16());
        assert!((data.fall_distance - 3.5).abs() < f64::EPSILON);
        data.cancelled = true;
        data.fall_distance = 100.0;
    });

    let event = fire(
        &manager,
        BlockEventFarmlandTrampleEvent::new(
            zombie,
            support::world(),
            BlockPos::new(1, 64, -2),
            farmland,
            3.5,
        ),
    );

    assert!(event.cancelled);
    assert!(
        (event.fall_distance - 3.5).abs() < f64::EPSILON,
        "the fall distance has no setter"
    );
}

#[test]
fn a_plugin_receives_an_entity_entering_a_section() {
    let pig = create(&EntityType::PIG);
    let pig_id = pig.get_entity().entity_id;
    let old = packed_chunk_pos(&Vector3::new(0, 4, 0));
    let new = packed_chunk_pos(&Vector3::new(-1, 3, 2));
    let manager = plugin::<EntityEventEnteringSection, _>(move |event, state| {
        let Event::EntityEventEnteringSection(data) = event else {
            panic!("expected entering section");
        };
        assert_eq!(resource(state, &data.entity).get_entity().entity_id, pig_id);
        assert_eq!((data.packed_old_pos, data.packed_new_pos), (old, new));
        data.packed_new_pos = 0;
    });

    let event = fire(&manager, EntityEventEnteringSection::new(pig, old, new));

    assert_eq!(event.packed_new_pos, new, "the section has no setter");
    assert!(event.did_chunk_change());
}

#[test]
fn a_plugin_receives_an_entity_under_construction() {
    let entity = Entity::new(
        support::world(),
        Vector3::new(0.5, 70.0, 0.5),
        &EntityType::ARMADILLO,
    );
    let (entity_id, entity_uuid) = (entity.entity_id, entity.entity_uuid);
    let manager = plugin::<EntityEventEntityConstructing, _>(move |event, _state| {
        let Event::EntityEventEntityConstructing(data) = event else {
            panic!("expected entity constructing");
        };
        assert_eq!(data.entity_id, entity_id);
        assert_eq!(
            uuid::Uuid::from_u64_pair(data.entity_uuid.high, data.entity_uuid.low),
            entity_uuid
        );
        assert_eq!(data.entity_type, "minecraft:armadillo");
        data.entity_id = -1;
    });

    let event = fire(&manager, EntityEventEntityConstructing::new(entity));

    assert_eq!(event.entity.entity_id, entity_id);
}

#[test]
fn a_plugin_cancels_create_spawn_position() {
    let manager = plugin::<LevelEventCreateSpawnPosition, _>(|event, state| {
        let Event::LevelEventCreateSpawnPosition(data) = event else {
            panic!("expected create spawn position");
        };
        assert!(is_shared_world(state, &data.target_world));
        assert!(!data.cancelled);
        data.cancelled = true;
    });

    let event = fire(
        &manager,
        LevelEventCreateSpawnPosition::new(support::world()),
    );

    assert!(event.cancelled);
    assert!(Arc::ptr_eq(&event.world, &support::world()));
}
