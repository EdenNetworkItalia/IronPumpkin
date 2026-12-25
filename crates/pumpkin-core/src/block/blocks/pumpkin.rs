use crate::block::UseWithItemArgs;
use crate::block::registry::BlockActionResult;
use crate::entity::Entity;
use crate::entity::item::ItemEntity;
use pumpkin_data::Block;
use pumpkin_data::block_properties::WallTorchLikeProperties;
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_macros::pumpkin_block;
use pumpkin_world::world::BlockFlags;
use std::sync::Arc;

#[pumpkin_block("minecraft:pumpkin")]
pub struct PumpkinBlock;

impl crate::block::BlockBehaviour for PumpkinBlock {
    fn use_with_item(&self, args: UseWithItemArgs<'_>) -> BlockActionResult {
        if args.item_stack.item != &Item::SHEARS {
            return BlockActionResult::PassToDefaultBlockAction;
        }
        // The roll sees the pumpkin, not the carved pumpkin.
        let old_state = args.world.get_block_state(args.position);
        let mut props = WallTorchLikeProperties::default(&Block::CARVED_PUMPKIN);
        props.facing = args.hit.face.to_horizontal_facing().unwrap_or_else(|| {
            args.player
                .living_entity
                .entity
                .get_horizontal_facing()
                .opposite()
        });
        if !args.change_block(
            old_state.id,
            props.to_state_id(&Block::CARVED_PUMPKIN),
            BlockFlags::NOTIFY_ALL,
        ) {
            return BlockActionResult::Consume;
        }
        args.world.play_sound(
            pumpkin_data::sound::Sound::BlockPumpkinCarve,
            pumpkin_data::sound::SoundCategory::Blocks,
            &args.position.to_f64(),
        );
        let drop_pos = args.position.to_centered_f64();
        let drops = args
            .world
            .get_loot_table("minecraft:carve/pumpkin")
            .map_or_else(
                || vec![ItemStack::new(4, &Item::PUMPKIN_SEEDS)],
                |handle| {
                    let block_entity = args.world.get_block_entity(args.position);
                    let params = crate::world::loot::LootContextParameters::block_interact(
                        args.world,
                        args.position,
                        old_state,
                        block_entity.as_deref(),
                        Some(args.player.as_ref() as &dyn crate::entity::EntityBase),
                        Some(args.item_stack.clone()),
                    );
                    crate::world::loot::roll_loot(&handle, 0, &params)
                },
            );
        for drop_stack in drops {
            let entity = Entity::new(args.world.clone(), drop_pos, &EntityType::ITEM);
            let item_entity = Arc::new(ItemEntity::new(entity, drop_stack));
            args.world.spawn_entity(item_entity);
        }
        args.player.damage_item_in_slot(args.equipment_slot, 1);
        args.world.emit_game_event_by(
            pumpkin_data::game_event::GameEvent::Shear.name(),
            args.position.to_centered_f64(),
            &args.player.living_entity.entity,
        );
        args.player.increment_stat(
            pumpkin_data::statistic::StatisticCategory::Used,
            i32::from(Item::SHEARS.id),
            1,
        );
        BlockActionResult::Success
    }
}
