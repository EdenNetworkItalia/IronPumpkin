use crate::block::blocks::falling::FallingBlock;
use crate::block::registry::BlockActionResult;
use crate::block::{
    AttackArgs, BlockBehaviour, GetStateForNeighborUpdateArgs, NormalUseArgs, OnScheduledTickArgs,
    PathComputationType, PlacedArgs,
};
use crate::entity::player::Player;
use crate::world::World;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::world::WorldEvent;
use pumpkin_data::{BlockState, BlockStateId};
use pumpkin_macros::pumpkin_block;
use pumpkin_util::math::position::BlockPos;
use rand::{RngExt, rng};
use std::sync::Arc;

#[pumpkin_block("minecraft:dragon_egg")]
pub struct DragonEggBlock;

impl DragonEggBlock {
    // DragonEggBlock.getDelayAfterPlace
    const DELAY_AFTER_PLACE: u8 = 5;
    const TELEPORT_RADIUS_XZ: i32 = 16;
    const TELEPORT_RADIUS_Y: i32 = 8;

    fn teleport(world: &Arc<World>, pos: &BlockPos, player: Option<&Player>) {
        for _ in 0..1000 {
            let test_pos = pos.add(
                rng().random_range(0..Self::TELEPORT_RADIUS_XZ)
                    - rng().random_range(0..Self::TELEPORT_RADIUS_XZ),
                rng().random_range(0..Self::TELEPORT_RADIUS_Y)
                    - rng().random_range(0..Self::TELEPORT_RADIUS_Y),
                rng().random_range(0..Self::TELEPORT_RADIUS_XZ)
                    - rng().random_range(0..Self::TELEPORT_RADIUS_XZ),
            );

            let state = world.get_block_state(&test_pos);

            if state.is_air() && world.is_in_build_limit(test_pos) {
                let packed_diff = pos.pack_difference_in_position(
                    &test_pos,
                    Self::TELEPORT_RADIUS_XZ,
                    Self::TELEPORT_RADIUS_Y,
                    Self::TELEPORT_RADIUS_XZ,
                );
                // The egg leaves its place before it appears at the new one.
                let egg = pumpkin_data::Block::DRAGON_EGG.default_state.id;
                let air = pumpkin_data::Block::AIR.default_state.id;
                let flags = pumpkin_world::world::BlockFlags::NOTIFY_ALL;
                if !world.change_used_block(
                    player,
                    &pumpkin_data::Block::DRAGON_EGG,
                    pos,
                    egg,
                    air,
                    flags,
                ) {
                    return;
                }
                if world
                    .set_block_state_if(&test_pos, egg, flags, |id| id.to_state().is_air())
                    .is_some()
                {
                    world.sync_world_event(
                        WorldEvent::ParticlesDragonEggTeleport,
                        *pos,
                        packed_diff,
                    );
                    return;
                }
                // Another block took the new place. The egg goes back, or drops.
                if world
                    .set_block_state_if(pos, egg, flags, |id| id == air)
                    .is_none()
                {
                    world.drop_stack(pos, ItemStack::new(1, &Item::DRAGON_EGG));
                }
                return;
            }
        }
    }
}

impl BlockBehaviour for DragonEggBlock {
    fn placed(&self, args: PlacedArgs<'_>) {
        FallingBlock::placed_with_delay(&args, Self::DELAY_AFTER_PLACE);
    }

    fn get_state_for_neighbor_update(
        &self,
        args: GetStateForNeighborUpdateArgs<'_>,
    ) -> BlockStateId {
        FallingBlock::get_state_for_neighbor_update_with_delay(&args, Self::DELAY_AFTER_PLACE)
    }

    fn normal_use(&self, args: NormalUseArgs<'_>) -> BlockActionResult {
        Self::teleport(args.world, args.position, Some(args.player));
        BlockActionResult::Success
    }

    fn attack(&self, args: AttackArgs<'_>) {
        Self::teleport(args.world, args.position, Some(args.player));
    }

    fn on_scheduled_tick(&self, args: OnScheduledTickArgs<'_>) {
        FallingBlock::on_scheduled_tick(&FallingBlock, args);
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }
}
