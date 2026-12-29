pub mod flowing_trait;
pub mod lava;
pub mod pathfinder;
pub mod physics;
pub mod water;

#[cfg(test)]
mod tests;

// Re-export for backward compatibility
pub mod flowing {
    pub use super::flowing_trait::*;
    pub use super::pathfinder::*;
    pub use super::physics::*;
}

use crate::entity::EntityBase;
use crate::world::World;
use pumpkin_data::fluid::{Falling, FlowingFluidProperties, Fluid, Level};
use pumpkin_data::{BlockDirection, BlockStateId};
use pumpkin_util::math::position::BlockPos;
use std::sync::Arc;

/// Fires `BlockFormEvent` and places the listener's block if the fluid is unchanged.
/// Returns `None` once placed, else whether the fluid is still there.
pub(crate) fn form_from_fluid(
    world: &Arc<World>,
    pos: &BlockPos,
    fluid_block: &'static pumpkin_data::Block,
    formed: &'static pumpkin_data::Block,
) -> Option<bool> {
    let state_id = world.get_block_state_id(pos);
    let event = crate::plugin::api::events::block::block_form::BlockFormEvent::new(
        world.clone(),
        *pos,
        formed,
    );
    if let Some(event) = world.fire_block_event(pos, fluid_block, event)
        && world
            .set_block_state_if(
                pos,
                event.block.default_state.id,
                pumpkin_world::world::BlockFlags::NOTIFY_ALL,
                |id| id == state_id,
            )
            .is_some()
    {
        return None;
    }
    let current = world.get_block_state_id(pos);
    Some(current != state_id && pumpkin_data::Block::from_state_id(current) == fluid_block)
}

/// Asks the fluid at `pos` whether `incoming` can take its place. The empty fluid accepts.
pub(crate) fn target_accepts(
    world: &Arc<World>,
    pos: &BlockPos,
    incoming: &'static Fluid,
    direction: BlockDirection,
) -> bool {
    let state_id = world.get_block_state_id(pos);
    let target = Fluid::of_block_state(state_id);
    let Some(behaviour) = world.block_registry.get_pumpkin_fluid(target.id) else {
        return true;
    };
    // A block with water in it, such as a waterlogged block or kelp, holds a source.
    let state =
        FlowingFluidProperties::from_state_id(state_id, target).unwrap_or(FlowingFluidProperties {
            level: Level::L8,
            falling: Falling::False,
        });
    behaviour.can_be_replaced_with(Some(state), world, pos, incoming, direction)
}

pub trait FluidBehaviour: Send + Sync {
    /// Vanilla `Fluid#canBeReplacedWith`: whether `incoming`, which flows in `direction`, can take
    /// the place of this fluid at `pos`. A `state` of `None` is the empty fluid.
    fn can_be_replaced_with(
        &self,
        state: Option<FlowingFluidProperties>,
        world: &Arc<World>,
        pos: &BlockPos,
        incoming: &'static Fluid,
        direction: BlockDirection,
    ) -> bool;

    fn placed(
        &self,
        _world: &Arc<World>,
        _fluid: &'static Fluid,
        _state_id: BlockStateId,
        _block_pos: &BlockPos,
        _old_state_id: BlockStateId,
        _notify: bool,
    ) {
    }

    fn on_neighbor_update(
        &self,
        _world: &Arc<World>,
        _fluid: &'static Fluid,
        _block_pos: &BlockPos,
        _notify: bool,
    ) {
    }

    fn on_entity_collision(&self, _entity: &dyn EntityBase) {}

    fn on_scheduled_tick(
        &self,
        _world: &Arc<World>,
        _fluid: &'static Fluid,
        _block_pos: &BlockPos,
    ) {
    }

    fn random_tick(&self, _fluid: &'static Fluid, _world: &Arc<World>, _block_pos: &BlockPos) {}
}
