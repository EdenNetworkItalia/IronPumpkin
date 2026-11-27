//! The vanilla game events that Pumpkin did not emit (#220): entity death, hit ground, bounce,
//! lightning strike, container open and close, eat and drink, mount and dismount, and the
//! resonance of a sculk sensor. Each test records the events of a `GenericGameEvent` handler
//! (what `VanillaGameEvent` delivers to a mod) at its own x position, with the key, the id of the
//! cause and the affected block state. A test that needs an event at an exact position uses a
//! whole-number x, so that the events of the blocks around it (at block centers) do not match.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use pumpkin_core::{
    block::blocks::redstone::sculk_sensor::SculkSensorBlock,
    entity::{EntityBase, r#type::from_type},
    plugin::{
        BoxFuture, EventHandler, EventPriority, Payload,
        world::{GenericGameEvent, PlayLevelSoundEventAtPosition},
    },
    server::Server,
    world::{World, sound::sound_holder_name},
};
use pumpkin_data::{
    Block, BlockStateId, damage::DamageType, entity::EntityType, item::Item, item_stack::ItemStack,
};
use pumpkin_util::Hand;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_world::world::BlockFlags;

struct Blocking<E, F>(F, PhantomData<fn() -> E>);

impl<E, F> EventHandler<E> for Blocking<E, F>
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync,
{
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut E,
    ) -> BoxFuture<'a, ()> {
        (self.0)(event);
        Box::pin(async {})
    }
}

/// A game event as the handler sees it: the key, the id of the cause and the affected state.
type Seen = (String, Option<i32>, Option<BlockStateId>);

/// Records the game events at `x`, the position of the test.
fn watch(x: f64) -> Arc<Mutex<Vec<Seen>>> {
    let seen: Arc<Mutex<Vec<Seen>>> = Arc::default();
    let record = seen.clone();
    support::server()
        .plugin_manager
        .register_with::<GenericGameEvent, _>(
            Arc::new(Blocking(
                move |event: &mut GenericGameEvent| {
                    if event.position().x == x {
                        record.lock().unwrap().push((
                            event.event_key().to_owned(),
                            event
                                .cause
                                .as_ref()
                                .map(|cause| cause.get_entity().entity_id),
                            event.affected_state(),
                        ));
                    }
                },
                PhantomData,
            )),
            EventPriority::Normal,
            true,
            false,
        );
    seen
}

fn taken(seen: &Mutex<Vec<Seen>>) -> Vec<Seen> {
    std::mem::take(&mut *seen.lock().unwrap())
}

/// Loads the chunk of `pos` for the rest of the process and places `block` there.
fn place(world: &Arc<World>, pos: BlockPos, block: &Block) {
    let chunk = pos.chunk_position();
    {
        let mut loading = world.level.chunk_loading.lock().unwrap();
        loading.add_force_ticket(chunk);
        loading.send_change();
    };
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !world.level.is_chunk_loaded(&chunk) {
        assert!(Instant::now() < deadline, "the chunk of {pos} did not load");
        std::thread::sleep(Duration::from_millis(10));
    }
    world.set_block_state(&pos, block.default_state.id, BlockFlags::NOTIFY_ALL);
    assert_eq!(world.get_block(&pos).id, block.id);
}

/// Spawns `entity_type` at `position` in the shared world.
fn spawn(
    world: &Arc<World>,
    entity_type: &'static EntityType,
    position: Vector3<f64>,
) -> Arc<dyn EntityBase> {
    let entity = from_type(entity_type, position, world, uuid::Uuid::new_v4());
    world.spawn_entity(entity.clone());
    entity
}

/// `LightningBolt.tick` emits `lightning_strike` with the bolt as its cause, on the tick that
/// plays the thunder (life 2), after the lightning rod and the copper.
#[test]
fn a_lightning_bolt_emits_lightning_strike() {
    let _serial = support::serial();
    let world = support::world();
    let x = 32_000.0;
    place(&world, BlockPos::new(32_000, 99, 0), &Block::STONE);
    let bolt = spawn(
        &world,
        &EntityType::LIGHTNING_BOLT,
        Vector3::new(x, 100.0, 0.5),
    );
    let id = bolt.get_entity().entity_id;
    let seen = watch(x);

    bolt.tick(bolt.as_ref(), support::server());

    assert_eq!(
        taken(&seen),
        [("lightning_strike".to_owned(), Some(id), None)]
    );
}

/// A living entity that lands emits `hit_ground` with itself as the cause and the state of the
/// block under it, as `Entity.checkFallDamage`.
#[test]
fn a_landing_entity_emits_hit_ground_with_the_state_below() {
    let _serial = support::serial();
    let world = support::world();
    let x = 32_100.0;
    place(&world, BlockPos::new(32_100, 99, 0), &Block::STONE);
    let pig = spawn(&world, &EntityType::PIG, Vector3::new(x, 100.0, 0.5));
    let id = pig.get_entity().entity_id;
    let living = pig.get_living_entity().unwrap();
    let seen = watch(x);

    living.fall(pig.as_ref(), -2.0, false);
    assert!(
        taken(&seen).is_empty(),
        "a fall in the air is not a landing"
    );
    living.fall(pig.as_ref(), 0.0, true);

    assert_eq!(
        taken(&seen),
        [(
            "hit_ground".to_owned(),
            Some(id),
            Some(Block::STONE.default_state.id)
        )]
    );
}

/// An entity that a bouncing block throws back emits `bounce` with itself as the cause, and a
/// fall slower than gravity does not.
#[test]
fn a_bouncing_entity_emits_bounce() {
    let _serial = support::serial();
    let world = support::world();
    let x = 32_200.0;
    place(&world, BlockPos::new(32_200, 99, 0), &Block::SLIME_BLOCK);
    let pig = spawn(&world, &EntityType::PIG, Vector3::new(x, 100.0, 0.5));
    let id = pig.get_entity().entity_id;
    let seen = watch(x);

    pig.get_entity()
        .velocity
        .store(Vector3::new(0.0, -1.0, 0.0));
    world
        .block_registry
        .update_entity_movement_after_fall_on(&Block::SLIME_BLOCK, pig.as_ref());
    assert!(pig.get_entity().velocity.load().y > 0.0);
    assert_eq!(taken(&seen), [("bounce".to_owned(), Some(id), None)]);

    pig.get_entity()
        .velocity
        .store(Vector3::new(0.0, -0.05, 0.0));
    world
        .block_registry
        .update_entity_movement_after_fall_on(&Block::SLIME_BLOCK, pig.as_ref());
    assert!(
        taken(&seen).is_empty(),
        "a fall slower than gravity does not bounce"
    );
}
