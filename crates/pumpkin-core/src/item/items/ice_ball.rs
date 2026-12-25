use rand::{RngExt, rng};
use std::sync::Arc;

use crate::entity::Entity;
use crate::entity::EntityBase;
use crate::entity::player::Player;
use crate::entity::projectile::ice_ball::IceBallEntity;
use crate::item::{ItemBehaviour, ItemMetadata};
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::sound::Sound;
use pumpkin_data::statistic::StatisticCategory;

pub struct IceBallItem;

impl ItemMetadata for IceBallItem {
    fn ids() -> Box<[u16]> {
        [Item::ICE_BALL.id].into()
    }
}

const PROJECTILE_SHOOT_POWER: f32 = 1.5;
const THROW_SOUND_VOLUME: f32 = 0.5;

impl ItemBehaviour for IceBallItem {
    fn normal_use(&self, item: &Item, player: &Player) {
        let (yaw, pitch) = player.rotation();
        self.normal_use_with_hand(item, player, yaw, pitch, pumpkin_util::Hand::Right);
    }

    fn normal_use_with_hand(
        &self,
        _item: &Item,
        player: &Player,
        yaw: f32,
        pitch: f32,
        hand: pumpkin_util::Hand,
    ) {
        let stack = match hand {
            pumpkin_util::Hand::Right => player.inventory.held_item(),
            pumpkin_util::Hand::Left => player.inventory.off_hand_item(),
        };
        if stack.is_empty() || stack.item.id != Item::ICE_BALL.id {
            return;
        }

        let position = player.position();
        let world = player.world();
        world.play_sound_fine(
            Sound::EntityIceBallThrow,
            pumpkin_data::sound::SoundCategory::Players,
            &position,
            THROW_SOUND_VOLUME,
            0.4 / (rng().random::<f32>() * 0.4 + 0.8),
        );
        let entity = Entity::new(world, position, &EntityType::ICE_BALL);
        let ice_ball = IceBallEntity::new_shot(entity, player.get_entity());
        ice_ball
            .thrown
            .set_velocity_from(pitch, yaw, 0.0, PROJECTILE_SHOOT_POWER, 1.0);
        ice_ball.set_item_stack(stack.copy_with_count(1));
        if !player.use_item_to_spawn(hand, &stack, Arc::new(ice_ball)) {
            return;
        }

        player.increment_stat(StatisticCategory::Used, i32::from(stack.item.id), 1);
    }

    fn as_any(&self) -> &dyn std::any::Any {
        self
    }
}
