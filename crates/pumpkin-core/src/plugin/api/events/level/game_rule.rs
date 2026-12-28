//! `GameRuleChangedEvent` of `NeoForge`. Pumpkin has no event on a game rule change.

use std::sync::Arc;

use pumpkin_data::game_rules::{GameRule, GameRuleValue};
use pumpkin_macros::NeoForgeEvent;

use crate::world::World;

/// A game rule changed.
///
/// `NeoForge`: `net.neoforged.neoforge.event.level.GameRuleChangedEvent`, fired by
/// `EventHooks.onGameRuleChanged` in `MinecraftServer.onGameRuleChanged` after the change. It
/// fires for the `/gamerule` command, which changes the rules of the server, and for
/// `World::set_game_rule`, which changes the rules of one world.
#[derive(NeoForgeEvent)]
pub struct GameRuleChangedEvent {
    pub rule: GameRule,
    /// The new value (`getNewValue`).
    pub value: GameRuleValue<i64, bool>,
    /// The world whose rule changed. `NeoForge` has one rule set for the server, but Pumpkin
    /// keeps a rule set for each world, so the event names it: `None` for the rules of the
    /// server (the `/gamerule` command).
    pub world: Option<Arc<World>>,
}

impl GameRuleChangedEvent {
    #[must_use]
    pub const fn new(
        rule: GameRule,
        value: GameRuleValue<i64, bool>,
        world: Option<Arc<World>>,
    ) -> Self {
        Self { rule, value, world }
    }
}

// `GameRuleValue` is generated without `Clone`; the Wasm hosts clone the event for each handler.
impl Clone for GameRuleChangedEvent {
    fn clone(&self) -> Self {
        let value = match &self.value {
            GameRuleValue::Int(value) => GameRuleValue::Int(*value),
            GameRuleValue::Bool(value) => GameRuleValue::Bool(*value),
        };
        Self::new(self.rule.clone(), value, self.world.clone())
    }
}
