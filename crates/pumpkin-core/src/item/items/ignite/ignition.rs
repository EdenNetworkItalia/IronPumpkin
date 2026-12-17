use crate::block::blocks::fire::FireBlockBase;
use crate::block::blocks::fire::fire::FireBlock;
use crate::entity::player::Player;
<<<<<<< HEAD
use crate::plugin::level::FIRESTARTER_LIGHT;
use crate::plugin::level_events;
use crate::world::{BlockFlags, World};
use pumpkin_data::fluid::Fluid;
use pumpkin_data::item_stack::ItemStack;
=======
use crate::world::World;
use pumpkin_data::game_event::GameEvent;
>>>>>>> upstream/master
use pumpkin_data::tag::Taggable;
use pumpkin_data::{Block, BlockStateId, tag};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::world::BlockFlags;
use std::sync::Arc;
#[path = "ignition_ironpumpkin.rs"]
mod ironpumpkin;

pub struct Ignition;

impl Ignition {
    /// Lights `block` at `location` itself if it can be lit (campfires, candles, candle
<<<<<<< HEAD
    /// cakes), otherwise places a fire block at `fire_pos`. `player` uses `item`.
=======
    /// cakes), otherwise places a fire block at `fire_pos`.
    /// Returns whether a loaded target was selected. The dispenser owns the write and its effects.
>>>>>>> upstream/master
    pub fn ignite_block<F>(
        ignite_logic: F,
        world: &Arc<World>,
        location: BlockPos,
        fire_pos: BlockPos,
        block: &Block,
        player: &Player,
        item: &ItemStack,
    ) -> bool
    where
        F: FnOnce(Arc<World>, BlockPos, BlockStateId),
    {
        let Some((pos, _, state)) = Self::target(world, location, fire_pos, block) else {
            return false;
        };
        ignite_logic(world.clone(), pos, state);
        true
    }

<<<<<<< HEAD
        let state_id = world.get_block_state_id(&location);

        if let Some(new_state_id) = level_events::tool_modification(
            world,
            &location,
            Some(player),
            item,
            FIRESTARTER_LIGHT,
            || can_be_lit(block, state_id),
        ) {
            ignite_logic(world.clone(), location, new_state_id);
            return true;
=======
    fn target(
        world: &Arc<World>,
        location: BlockPos,
        fire_pos: BlockPos,
        block: &Block,
    ) -> Option<(BlockPos, BlockStateId, BlockStateId)> {
        let clicked = world.get_block_state_id(&location);
        if clicked.to_block().id != block.id {
            return None;
>>>>>>> upstream/master
        }
        if let Some(lit) = can_be_lit(block, clicked) {
            return Some((location, clicked, lit));
        }
        let previous = world.get_block_state_if_loaded(&fire_pos)?;
        if !previous.is_air() || !FireBlockBase::can_place_at(world, &fire_pos) {
            return None;
        }
        let fire = FireBlockBase::get_fire_type(world, &fire_pos);
        Some((
            fire_pos,
            previous.id,
            FireBlock.get_state_for_position(world, &fire, &fire_pos),
        ))
    }

    pub(super) fn ignite_by_player(
        world: &Arc<World>,
        player: &Player,
        location: BlockPos,
        fire_pos: BlockPos,
        block: &Block,
        fire_event_pos: BlockPos,
        before_write: impl FnOnce(BlockPos),
    ) -> Option<BlockPos> {
        let (pos, expected, state) = Self::target(world, location, fire_pos, block)?;
        if !Arc::ptr_eq(world, &player.world()) {
            return None;
        }
        before_write(pos);
        world.set_block_state_if(&pos, state, BlockFlags::NOTIFY_ALL, |current| {
            current == expected && current != state
        })?;
        // Flint and steel signals at the clicked block, fire charges at the new fire.
        let (event, origin) = if pos == location {
            (GameEvent::BlockChange, location)
        } else {
            (GameEvent::BlockPlace, fire_event_pos)
        };
        world.emit_game_event_with_context(
            event.name(),
            origin.to_centered_f64(),
            &crate::world::game_event::GameEventContext::new(Some(player), None),
        );
        Some(pos)
    }
}

fn can_be_lit(block: &Block, state_id: BlockStateId) -> Option<BlockStateId> {
    // Vanilla only lights the clicked block itself for campfires, candles and candle cakes.
    // See `CampfireBlock::canLight`, `CandleBlock::canLight` and `CandleCakeBlock::canLight`.
    // Everything else that merely carries a `lit` property (furnaces, redstone lamps, copper
    // bulbs, ...) must fall through to placing a fire block instead.
    if !block.has_tag(&tag::Block::MINECRAFT_CAMPFIRES)
        && !block.has_tag(&tag::Block::MINECRAFT_CANDLES)
        && !block.has_tag(&tag::Block::MINECRAFT_CANDLE_CAKES)
    {
        return None;
    }

    if state_id.is_waterlogged()
        || block.get_property(state_id, pumpkin_data::PropertyKey::Lit)
            != Some(pumpkin_data::Property::Lit(false))
    {
        return None;
    }
    block.with_property(state_id, pumpkin_data::Property::Lit(true))
}
