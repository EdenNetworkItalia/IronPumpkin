use std::sync::Arc;

use pumpkin_macros::NeoForgeEvent;

use super::PlayerEvent;
use crate::entity::player::Player;

/// `NeoForge` `AdvancementEvent.AdvancementProgressEvent.ProgressType`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdvancementProgressType {
    Grant,
    Revoke,
}

/// The progress of an advancement right after a criterion changed, `AdvancementProgress` of
/// `NeoForge`: `NeoForge` hands out the live progress, here it is a copy.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdvancementProgressSnapshot {
    /// Whether every criterion is done (`isDone`).
    pub done: bool,
    pub completed_criteria: Vec<String>,
    pub remaining_criteria: Vec<String>,
}

/// `NeoForge` `AdvancementEvent.AdvancementProgressEvent`: the progress of a player on an
/// advancement criterion was granted or revoked.
///
/// Fires for each criterion that `PlayerAdvancement::award` grants and `PlayerAdvancement::revoke`
/// revokes, as `PlayerAdvancements.award` and `revoke` fire it right after the progress changed:
/// `advancement_progress` is the progress after the change. Pumpkin changes the progress under
/// the advancement lock of the player, so the event fires after the caller released it
/// (`PlayerAdvancement::finish_award` for a grant, `finish_progress` for a revoke), before the
/// completion event and the rewards of a grant. A handler can use the advancement API of the
/// player. It has no cancel and no result.
#[derive(NeoForgeEvent, Clone)]
pub struct AdvancementEventAdvancementProgressEvent {
    pub player: Arc<Player>,
    /// The identifier of the advancement (`getAdvancement`).
    pub advancement_id: String,
    pub advancement_progress: AdvancementProgressSnapshot,
    pub criterion_name: String,
    pub progress_type: AdvancementProgressType,
}

impl AdvancementEventAdvancementProgressEvent {
    #[must_use]
    pub const fn new(
        player: Arc<Player>,
        advancement_id: String,
        advancement_progress: AdvancementProgressSnapshot,
        criterion_name: String,
        progress_type: AdvancementProgressType,
    ) -> Self {
        Self {
            player,
            advancement_id,
            advancement_progress,
            criterion_name,
            progress_type,
        }
    }
}

impl PlayerEvent for AdvancementEventAdvancementProgressEvent {
    fn get_player(&self) -> &Arc<Player> {
        &self.player
    }
}
