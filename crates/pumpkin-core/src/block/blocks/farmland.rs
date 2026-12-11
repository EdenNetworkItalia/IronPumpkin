use std::sync::Arc;

use crate::block::{
    BlockBehaviour, CanPlaceAtArgs, GetStateForNeighborUpdateArgs, OnLandedUponArgs, OnPlaceArgs,
    OnScheduledTickArgs, PathComputationType, RandomTickArgs,
};
use crate::entity::{Entity, EntityBase};
use crate::plugin::api::events::entity::entity_change_block::EntityChangeBlockEvent;
use crate::plugin::{entity_events, level_events};
use crate::world::World;
use crate::world::game_event::GameEventContext;
use pumpkin_data::block_properties::FarmlandLikeProperties;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::tag;
use pumpkin_data::tag::Taggable;
use pumpkin_data::{Block, BlockDirection, BlockState, BlockStateId};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::boundingbox::BoundingBox;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::tick::TickPriority;
use pumpkin_world::world::BlockAccessor;
use pumpkin_world::world::BlockFlags;
use rand::RngExt;

type FarmlandProperties = FarmlandLikeProperties;

#[pumpkin_block("minecraft:farmland")]
pub struct FarmlandBlock;

impl BlockBehaviour for FarmlandBlock {
    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        if !can_place_at(args.world.as_ref(), args.position) {
            let state = args.world.get_block_state(args.position);
            turn_to_dirt(args.world, args.position, state, None);
        }
    }

    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        if !can_place_at(args.world, args.position) {
            return Block::DIRT.default_state.id;
        }
        args.block.default_state.id
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        if args.direction == BlockDirection::Up && !can_place_at(args.world, args.position) {
            args.world
                .schedule_block_tick(args.block, *args.position, 1, TickPriority::Normal);
        }
        args.state_id
    }

    fn can_place_at(&self, args: CanPlaceAtArgs<'_>) -> bool {
        can_place_at(args.block_accessor, args.position)
    }

    /// Vanilla `FarmlandBlock.fallOn` with the `NeoForge` patch: `CommonHooks.onFarmlandTrample`.
    fn on_landed_upon(&self, args: OnLandedUponArgs<'_>) {
        if args.entity.get_living_entity().is_some() {
            let entity = args.entity.get_entity();
            let pos = entity.get_supporting_block_pos().unwrap_or_else(|| {
                let entity_pos = entity.pos.load();
                BlockPos(Vector3::new(
                    entity_pos.x.floor() as i32,
                    (entity_pos.y - 0.2).floor() as i32,
                    entity_pos.z.floor() as i32,
                ))
            });
            let (block, state) = args.world.get_block_and_state(&pos);
            if block == &Block::FARMLAND
                && can_trample(args.world, args.entity, &pos, args.fall_distance)
                && !level_events::farmland_trample(
                    args.world,
                    &pos,
                    state,
                    args.fall_distance,
                    entity,
                )
                && !entity_change_block_cancelled(args.world, entity, &pos)
            {
                turn_to_dirt(args.world, &pos, state, Some(args.entity));
            }
        }
        args.entity
            .cause_fall_damage(args.entity, args.fall_distance, 1.0);
    }

    fn random_tick(&self, args: RandomTickArgs<'_>) {
        let state_id = args.world.get_block_state_id(args.position);
        let mut props = FarmlandProperties::from_state_id(state_id);
        if args.world.is_raining_at(&args.position.up())
            || is_water_nearby(args.world, args.position)
        {
            if props.moisture < 7 {
                let mut new_moisture = 7;
                if let Some(server) = args.world.server.upgrade() {
                    let mut event =
                        crate::plugin::api::events::block::moisture_change::MoistureChangeEvent::new(
                            *args.position,
                            args.world.clone(),
                            new_moisture,
                        );
                    event = server.plugin_manager.fire_blocking(&server, event);
                    if event.cancelled {
                        return;
                    }
                    new_moisture = event.new_moisture;
                }
                props.moisture = new_moisture.clamp(0, 7) as u8;
                args.world.set_block_state(
                    args.position,
                    props.to_state_id(args.block),
                    BlockFlags::NOTIFY_LISTENERS,
                );
            }
        } else if props.moisture == 0 {
            if !args
                .world
                .get_block(&args.position.up())
                .has_tag(&tag::Block::MINECRAFT_MAINTAINS_FARMLAND)
            {
                turn_to_dirt(
                    args.world,
                    args.position,
                    BlockState::from_id(state_id),
                    None,
                );
            }
        } else {
            let mut new_moisture = (props.moisture as i32 - 1).clamp(0, 7);
            if let Some(server) = args.world.server.upgrade() {
                let mut event =
                    crate::plugin::api::events::block::moisture_change::MoistureChangeEvent::new(
                        *args.position,
                        args.world.clone(),
                        new_moisture,
                    );
                event = server.plugin_manager.fire_blocking(&server, event);
                if event.cancelled {
                    return;
                }
                new_moisture = event.new_moisture;
            }
            props.moisture = new_moisture.clamp(0, 7) as u8;
            args.world.set_block_state(
                args.position,
                props.to_state_id(args.block),
                BlockFlags::NOTIFY_LISTENERS,
            );
        }
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }
}

/// Vanilla `Entity.canTrample` with the `NeoForge` patch: a random roll below `fall_distance - 0.5`,
/// the spawn protection for a player or `EventHooks.canEntityGrief` for another entity, and a
/// size above 0.512. Only a living entity calls `on_landed_upon`.
fn can_trample(world: &World, entity: &dyn EntityBase, pos: &BlockPos, fall_distance: f64) -> bool {
    if f64::from(rand::rng().random::<f32>()) >= fall_distance - 0.5 {
        return false;
    }
    let can_trample = entity.get_player().map_or_else(
        || entity_events::can_entity_grief(world, entity.get_entity()),
        |player| !world.is_in_spawn_protection(player, pos),
    );
    let dim = entity.get_entity().entity_dimension.load();
    can_trample && dim.width * dim.width * dim.height > 0.512
}

/// `EntityChangeBlockEvent` for the trample. Returns `true` when a handler cancelled it.
fn entity_change_block_cancelled(world: &World, entity: &Entity, pos: &BlockPos) -> bool {
    let Some(server) = world.server.upgrade().filter(|server| {
        server
            .plugin_manager
            .has_handlers::<EntityChangeBlockEvent>()
    }) else {
        return false;
    };
    let event = EntityChangeBlockEvent::new(entity.entity_id, *pos, "minecraft:dirt".to_string());
    server
        .plugin_manager
        .fire_blocking(&server, event)
        .cancelled
}

/// Vanilla `FarmlandBlock.turnToDirt`: `Block.pushEntitiesUp` for the 1/16 block that the dirt
/// adds on top of the farmland, the dirt, and the `block_change` game event.
pub fn turn_to_dirt(
    world: &Arc<World>,
    pos: &BlockPos,
    state: &BlockState,
    source: Option<&dyn EntityBase>,
) {
    push_entities_up(world, pos, state);
    world.set_block_state(pos, Block::DIRT.default_state.id, BlockFlags::NOTIFY_ALL);
    world.emit_game_event_with_context(
        GameEvent::BlockChange.name(),
        pos.to_centered_f64(),
        &GameEventContext::of_entity_state(source, Block::DIRT.default_state.id),
    );
}

/// Vanilla `Block.pushEntitiesUp` from the farmland shape to the full block of dirt: each
/// entity in the added part moves up until it stands on top of the block.
fn push_entities_up(world: &Arc<World>, pos: &BlockPos, state: &BlockState) {
    let top = f64::from(pos.0.y) + 1.0;
    let farmland_top = state
        .get_block_collision_shapes()
        .map(|shape| shape.max.y)
        .fold(0.0, f64::max);
    let added = BoundingBox::new(
        Vector3::new(
            f64::from(pos.0.x),
            f64::from(pos.0.y) + farmland_top,
            f64::from(pos.0.z),
        ),
        Vector3::new(f64::from(pos.0.x) + 1.0, top, f64::from(pos.0.z) + 1.0),
    );
    // `getEntities(null, box)` reads `EntitySelector.NO_SPECTATORS`.
    for entity in world
        .get_all_at_box(&added)
        .into_iter()
        .filter(|entity| !entity.is_spectator())
    {
        let base = entity.get_entity();
        let bottom = base.bounding_box.load().min.y;
        // `Shapes.collide` of the box raised by 1, down by at most 1, finds only the parts
        // below the raised box: with its feet below the block, the entity does not move.
        if bottom + 1.0 < top - 1.0E-7 {
            continue;
        }
        let up = (top - bottom).min(1.0);
        if up <= 0.0 {
            continue;
        }
        let pos = base.pos.load();
        entity.teleport(
            Vector3::new(pos.x, pos.y + up, pos.z),
            None,
            None,
            world.clone(),
        );
    }
}

fn can_place_at(world: &dyn BlockAccessor, block_pos: &BlockPos) -> bool {
    let above_pos = block_pos.up();
    let state = world.get_block_state(&above_pos);
    !state.is_solid()
        || world
            .get_block(&above_pos)
            .has_tag(&tag::Block::MINECRAFT_MAINTAINS_FARMLAND)
}

fn is_water_nearby(world: &Arc<World>, block_pos: &BlockPos) -> bool {
    for dx in -4..=4 {
        for dy in 0..=1 {
            for dz in -4..=4 {
                let check_pos = block_pos.offset(Vector3 {
                    x: dx,
                    y: dy,
                    z: dz,
                });
                if world
                    .get_fluid(&check_pos)
                    .has_tag(&tag::Fluid::MINECRAFT_WATER)
                {
                    return true;
                }
            }
        }
    }
    false
}
