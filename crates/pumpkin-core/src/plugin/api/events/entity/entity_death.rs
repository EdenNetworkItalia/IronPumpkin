use crate::entity::player::Player;
use pumpkin_macros::{Event, cancellable};
use pumpkin_util::text::TextComponent;
use std::sync::Arc;

/// An event that occurs when an entity dies.
#[derive(Event, Clone)]
pub struct EntityDeathEvent {
    /// The ID of the entity that died.
    pub entity_id: i32,

    /// The amount of experience dropped by the entity.
    pub dropped_exp: i32,
}

impl EntityDeathEvent {
    #[must_use]
    pub const fn new(entity_id: i32, dropped_exp: i32) -> Self {
        Self {
            entity_id,
            dropped_exp,
        }
    }
}

/// An event that occurs when a player dies.
#[cancellable]
#[derive(Event, Clone)]
pub struct PlayerDeathEvent {
    /// The player that died.
    pub player: Arc<Player>,

    /// The death message to be broadcasted.
    pub death_message: TextComponent,

    /// The experience that the player drops. It starts with what this death drops without a
    /// handler: 0 when the player keeps its inventory or is a spectator, when no player hit it
    /// lately, or when `mob_drops` is off.
    ///
    /// The player drops the value that all handlers leave. `LivingExperienceDropEvent` follows with
    /// that value. A value equal to the start value counts as not set: the drop then follows the
    /// levels and `keep_inventory` after the handlers. A player that keeps its inventory drops
    /// none, so no experience exists twice.
    pub dropped_exp: i32,

    /// Whether the player keeps their inventory upon death. It starts as the game rule.
    pub keep_inventory: bool,
}

impl PlayerDeathEvent {
    #[must_use]
    pub const fn new(player: Arc<Player>, death_message: TextComponent, dropped_exp: i32) -> Self {
        Self {
            player,
            death_message,
            dropped_exp,
            keep_inventory: false,
            cancelled: false,
        }
    }
}
