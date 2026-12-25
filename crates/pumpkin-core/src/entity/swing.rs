//! The arm swings of living entities, as `LivingEntity.swing` of vanilla.

use std::sync::{Mutex, PoisonError};

use pumpkin_data::{
    data_component_impl::{EquipmentSlot, SwingAnimationImpl},
    effect::StatusEffect,
};
use pumpkin_protocol::{
    bedrock::server::animate::{AnimateAction, SAnimate},
    codec::{var_int::VarInt, var_ulong::VarULong},
    java::client::play::CSwingArm,
};
use pumpkin_util::Hand;

use super::living::LivingEntity;

#[derive(Clone, Copy)]
struct Swing {
    hand: Hand,
    animation: SwingAnimationImpl,
    duration: i32,
    ticks: i32,
}

/// What a request for a swing does.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum SwingStart {
    /// The current swing is in its first half.
    Refused,
    Started,
    /// The same swing already started in this tick. Vanilla sends it again, which no client shows.
    Repeated,
}

/// Vanilla `LivingEntity.SwingState`. The progress of the animation is only for clients.
#[derive(Default)]
pub struct SwingState(Mutex<Option<Swing>>);

impl SwingState {
    fn start_if_able(
        &self,
        hand: Hand,
        animation: SwingAnimationImpl,
        duration: i32,
    ) -> SwingStart {
        let mut current = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        let start = match &*current {
            Some(swing) if swing.ticks > 0 && swing.ticks <= swing.duration / 2 => {
                return SwingStart::Refused;
            }
            Some(swing)
                if swing.ticks == 0 && swing.hand == hand && swing.animation == animation =>
            {
                SwingStart::Repeated
            }
            _ => SwingStart::Started,
        };
        *current = Some(Swing {
            hand,
            animation,
            duration,
            ticks: 0,
        });
        start
    }

    pub(super) fn tick(&self) {
        let mut current = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(swing) = &mut *current {
            let over = swing.ticks > swing.duration;
            swing.ticks += 1;
            if over {
                *current = None;
            }
        }
    }
}

/// The packets of one swing.
pub fn swing_packets(
    entity_id: i32,
    hand: Hand,
    animation: SwingAnimationImpl,
) -> (CSwingArm, SAnimate) {
    let off_hand = hand == Hand::Left;
    (
        CSwingArm {
            entity_id: VarInt(entity_id),
            off_hand,
            animation_type: VarInt(animation.animation_type.to_id()),
            duration: VarInt(animation.duration),
        },
        SAnimate {
            action: AnimateAction::SwingArm,
            target_actor_runtime_id: VarULong(entity_id as u64),
            data: 0.0,
            swing_source: None,
            hand: u8::from(off_hand),
        },
    )
}

impl LivingEntity {
    /// Vanilla `LivingEntity.getModifiedSwingDuration`.
    fn modified_swing_duration(&self, animation: SwingAnimationImpl) -> i32 {
        let amplifier = |effect: &'static StatusEffect| {
            self.get_effect(effect)
                .map(|effect| i32::from(effect.amplifier))
        };
        let dig_speed =
            amplifier(&StatusEffect::HASTE).max(amplifier(&StatusEffect::CONDUIT_POWER));
        let change = dig_speed.map_or_else(
            || amplifier(&StatusEffect::MINING_FATIGUE).map_or(0, |fatigue| (1 + fatigue) * 2),
            |dig_speed| -(1 + dig_speed),
        );
        animation.duration + change
    }

    /// Vanilla `LivingEntity.swing`: when a new swing may start, the players who track this entity
    /// see it. Returns whether it started. A player who must see its own swing gets it from
    /// [`Player::swing`](crate::entity::player::Player::swing).
    pub fn swing(&self, hand: Hand, animation: SwingAnimationImpl) -> bool {
        let duration = self.modified_swing_duration(animation);
        match self.swing_state.start_if_able(hand, animation, duration) {
            SwingStart::Refused => return false,
            SwingStart::Repeated => return true,
            SwingStart::Started => {}
        }
        let (je_packet, be_packet) = swing_packets(self.entity_id(), hand, animation);
        self.entity.world.load().send_to_tracking_players_editioned(
            &self.entity,
            &je_packet,
            &be_packet,
        );
        true
    }

    /// Vanilla `Mob.swingForAttack` with the main hand.
    pub fn swing_hand(&self) {
        let animation = self
            .entity_equipment
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&EquipmentSlot::MAIN_HAND)
            .get_data_component::<SwingAnimationImpl>()
            .copied()
            .unwrap_or_default();
        self.swing(Hand::Right, animation);
    }

    pub fn swing_off_hand(&self) {
        self.swing(Hand::Left, SwingAnimationImpl::DEFAULT);
    }
}

#[cfg(test)]
mod tests {
    use super::{Hand, SwingAnimationImpl, SwingStart, SwingState};

    /// `SwingState.startIfAble` refuses a swing from the first tick to half of the duration.
    #[test]
    fn a_swing_starts_again_after_half_of_its_duration() {
        let state = SwingState::default();
        let start = |hand| state.start_if_able(hand, SwingAnimationImpl::DEFAULT, 6);

        assert_eq!(start(Hand::Right), SwingStart::Started);
        assert_eq!(start(Hand::Right), SwingStart::Repeated);
        assert_eq!(start(Hand::Left), SwingStart::Started);
        for tick in 1..=3 {
            state.tick();
            assert_eq!(start(Hand::Right), SwingStart::Refused, "tick {tick}");
        }
        state.tick();
        assert_eq!(start(Hand::Right), SwingStart::Started);
        for _ in 0..8 {
            state.tick();
        }
        assert!(state.0.lock().unwrap().is_none(), "the swing is over");
    }
}
