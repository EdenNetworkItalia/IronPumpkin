use std::sync::Arc;

use pumpkin_macros::Event;

use super::PlayerEvent;
use crate::entity::player::Player;

/// `NeoForge` `PlayerEvent.Clone`: the server made a player from the player that died or left the
/// End.
///
/// Fires in `World::respawn_player` after the respawn position and the change of world
/// (`PlayerSpawnLocationEvent`, `PlayerChangeWorldEvent`) and before `PlayerRespawnEvent`, and
/// when a player leaves the End through the exit portal (`was_death` is `false`), as
/// `ServerPlayer.restoreFrom` fires it in `PlayerList.respawn`.
///
/// Pumpkin keeps the same `Arc<Player>` across a respawn, so `original` is `player`: both are one
/// object, and the state of the old player is already on it. A handler reads the new state from
/// either handle. The attachment copy (`AttachmentInternals.onPlayerClone`, a handler of this
/// event on `NeoForge`) runs before the handlers, so a handler of any priority sees the player
/// after the copy; `NeoForge` shows a handler that runs before the copy the new player without
/// the attachments of the old one. The equipment diff of the player starts from empty slots, as
/// that of a new vanilla player does, so the next tick fires `LivingEquipmentChangeEvent` for
/// each worn stack. It has no cancel and no result.
#[derive(Event, Clone)]
pub struct PlayerEventClone {
    pub player: Arc<Player>,
    /// The old player: the same handle as `player`.
    pub original: Arc<Player>,
    /// `true` when the player died, `false` for the exit of the End.
    pub was_death: bool,
}

impl PlayerEventClone {
    #[must_use]
    pub const fn new(player: Arc<Player>, original: Arc<Player>, was_death: bool) -> Self {
        Self {
            player,
            original,
            was_death,
        }
    }
}

impl PlayerEvent for PlayerEventClone {
    fn get_player(&self) -> &Arc<Player> {
        &self.player
    }
}
