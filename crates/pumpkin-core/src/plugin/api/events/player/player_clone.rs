use std::sync::Arc;

use pumpkin_data::item_stack::ItemStack;
use pumpkin_world::attachments::Attachments;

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
/// object, and it is the new player when the event fires. The respawn reset (experience,
/// inventory, health, food) has run, so a handler sees the new state and what it writes stays,
/// as on the fresh `ServerPlayer` of `NeoForge`. A handler cannot read the old state from
/// `original`: it reads it from [`PlayerEventClone::original_state`]. The attachment copy
/// (`AttachmentInternals.onPlayerClone`, a handler of this event on `NeoForge`) runs before the
/// handlers, so a handler of any priority sees the player after the copy. The equipment diff of
/// the player starts from empty slots, as that of a new vanilla player does, so the next tick
/// fires `LivingEquipmentChangeEvent` for each worn stack. It has no cancel and no result.
///
/// The death drops the main inventory. The armor and the off hand stay on the player until the
/// respawn reset clears them (the living death path drops each of them with the default drop
/// chance of a mob only), so [`PlayerCloneSnapshot::inventory`] holds what the reset cleared. With
/// `keepInventory` the reset keeps the inventory and the snapshot repeats it.
///
/// The exit of the End fires it at the exit portal, before the credits and the teleport, and
/// fires no `PlayerRespawnEvent`: the exit does not go through `respawn_player`.
#[derive(Event, Clone)]
pub struct PlayerEventClone {
    pub player: Arc<Player>,
    /// The old player: the same handle as `player`.
    pub original: Arc<Player>,
    /// `true` when the player died, `false` for the exit of the End.
    pub was_death: bool,
    /// The state of the old player that the respawn reset or the death dropped.
    pub original_state: PlayerCloneSnapshot,
}

/// What a handler of [`PlayerEventClone`] cannot read from the player any more: the experience
/// and the inventory that the respawn reset, and the attachments that the death dropped.
#[derive(Clone, Default)]
pub struct PlayerCloneSnapshot {
    pub experience_level: i32,
    /// The progress to the next level, `0.0` to `1.0`.
    pub experience_progress: f32,
    /// The points inside the current level, as `Player::experience_points` stores them. It is not
    /// the `totalExperience` of vanilla, the points of all levels together.
    pub total_experience: i32,
    /// The stacks of the inventory before the respawn reset, as slot index and stack. The slots
    /// are those of `PlayerInventory`: the main inventory, the armor and the off hand.
    pub inventory: Vec<(usize, ItemStack)>,
    /// The attachments that the death dropped: the types without `copyOnDeath`. Empty on the
    /// exit of the End. A mod reads it through `ironpumpkin-mods`.
    pub dropped_attachments: Arc<Attachments>,
}

impl PlayerEventClone {
    #[must_use]
    pub fn new(player: Arc<Player>, original: Arc<Player>, was_death: bool) -> Self {
        Self {
            player,
            original,
            was_death,
            original_state: PlayerCloneSnapshot::default(),
        }
    }

    #[must_use]
    pub fn with_original_state(mut self, original_state: PlayerCloneSnapshot) -> Self {
        self.original_state = original_state;
        self
    }
}

impl PlayerEvent for PlayerEventClone {
    fn get_player(&self) -> &Arc<Player> {
        &self.player
    }
}
