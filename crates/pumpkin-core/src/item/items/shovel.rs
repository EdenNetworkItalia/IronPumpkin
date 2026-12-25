use crate::block::registry::BlockActionResult;
use crate::entity::player::Player;
use crate::item::{ItemBehaviour, ItemMetadata};
use crate::plugin::data_maps::builtin::block_transformer;
use crate::server::Server;
use pumpkin_data::BlockDirection;
use pumpkin_data::data_component_impl::BlockTransformerImpl;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::sound::SoundCategory;
use pumpkin_data::{Block, tag};
use pumpkin_util::GameMode;
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_world::world::BlockFlags;

pub struct ShovelItem;

impl ItemMetadata for ShovelItem {
    fn ids() -> Box<[u16]> {
        tag::Item::MINECRAFT_SHOVELS.1.into()
    }
}

impl ItemBehaviour for ShovelItem {
    fn use_on_block(
        &self,
        item: &mut ItemStack,
        player: &Player,
        location: BlockPos,
        face: BlockDirection,
        _cursor_pos: Vector3<f32>,
        block: &Block,
        _server: &Server,
    ) -> BlockActionResult {
        let world = player.world();
        let get_block = |dx: i8, dy: i8, dz: i8| {
            let check_pos = BlockPos(location.0 + Vector3::new(dx as i32, dy as i32, dz as i32));
            world.get_block(&check_pos)
        };

        let old_state = world.get_block_state(&location);
        let mut changed = false;
        let mut damage = 1;

        if let Some(transformer) = item
            .get_data_component::<BlockTransformerImpl>()
            .and_then(block_transformer)
            && let Some(result) = transformer.transform(block, old_state.id, face, &get_block)
        {
            if !world.change_used_block(
                Some(player),
                block,
                &location,
                old_state.id,
                result.new_state_id,
                BlockFlags::NOTIFY_ALL,
            ) {
                return BlockActionResult::Consume;
            }
            if let Some(sound) = result.entry.sound {
                world.play_sound(sound, SoundCategory::Blocks, &location.to_f64());
            }
            if let Some(particle) = result.entry.particle {
                world.sync_world_event(particle, location, 0);
            }

            world.emit_game_event_by(
                GameEvent::BlockChange.name(),
                location.to_f64(),
                &player.living_entity.entity,
            );
            damage = result.entry.item_damage_per_use;
            changed = true;
        }

        if changed && player.gamemode.load() != GameMode::Creative {
            let _ = item.damage_item(i32::from(damage));
        }

        if changed {
            BlockActionResult::Success
        } else {
            BlockActionResult::Pass
        }
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
