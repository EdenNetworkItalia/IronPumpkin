#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    pub fn handle_swing_arm(
        &self,
        server: &Arc<Server>,
        player: &Arc<Player>,
        swing_arm: &SSwingArm,
    ) {
        player.update_last_action_time();
        let Ok(hand) = Hand::from_packet_id(swing_arm.hand.0) else {
            self.try_kick(&TextComponent::text("Invalid hand"));
            return;
        };

        let anim_event = server.plugin_manager.fire_blocking_with(server, || {
            crate::plugin::api::events::player::player_animation::PlayerAnimationEvent::new(
                player.clone(),
                match hand {
                    Hand::Left => crate::plugin::api::events::player::player_animation::PlayerAnimationType::ArmSwingOff,
                    Hand::Right => crate::plugin::api::events::player::player_animation::PlayerAnimationType::ArmSwingMain,
                },
            )
        });
        if anim_event.is_some_and(|event| event.cancelled) {
            return;
        }

        let (yaw, pitch) = player.rotation();
        let hit = player.world().clip(&pumpkin_world::clip::ClipContext::new(
            player.eye_position(),
            player
                .eye_position()
                .add(&(Vector3::rotation_vector(f64::from(pitch), f64::from(yaw)) * 4.5)),
            pumpkin_world::clip::ClipBlock::Outline,
            pumpkin_world::clip::ClipFluid::None,
        ));

        // A swing that hits a block fires nothing: `LeftClickBlock` fires at the dig start in
        // `handle_player_action`, as in `NeoForge` and Bukkit.
        if hit.is_miss {
            let event = PlayerInteractEvent::new(
                player,
                InteractAction::LeftClickAir,
                &Block::AIR,
                None,
                None,
                hand,
            );
            send_cancellable_blocking! {{
                &server;
                event;
                'after: {
                    player.punch(hand);
                }
            }}
        } else {
            player.punch(hand);
        }
    }
}
