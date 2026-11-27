#[allow(clippy::wildcard_imports)]
use super::*;

impl JavaClient {
    pub fn handle_confirm_teleport(&self, player: &Player, confirm_teleport: &SConfirmTeleport) {
        enum TeleportResult {
            Success(Vector3<f64>),
            WrongId,
            NotTeleporting,
        }

        let result = {
            let mut awaiting_teleport = player
                .awaiting_teleport
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            match *awaiting_teleport {
                Some((id, position)) if id == confirm_teleport.teleport_id => {
                    *awaiting_teleport = None;
                    TeleportResult::Success(position)
                }
                Some(_) => TeleportResult::WrongId,
                None => TeleportResult::NotTeleporting,
            }
        };

        match result {
            TeleportResult::Success(position) => {
                // We should set the position now to what we requested in the teleport packet.
                // This may fix issues when the client sends the position while being teleported.
                // The lock is free here: an `EnteringSection` handler of this move may teleport.
                player.get_entity().set_pos(position);
            }
            TeleportResult::WrongId => {
                self.try_kick(&TextComponent::text("Wrong teleport id"));
            }
            TeleportResult::NotTeleporting => {
                self.try_kick(&TextComponent::text(
                    "Send Teleport confirm, but we did not teleport",
                ));
            }
        }
    }
}
