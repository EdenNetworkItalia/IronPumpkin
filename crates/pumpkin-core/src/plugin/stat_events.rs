//! The `IronPumpkin` fire site of `StatAwardEvent` (`PlayerStatisticIncrementEvent`).
//!
//! `NeoForge` fires the event in `StatsCounter.setValue` with the new total of the statistic, so
//! an increment and a reset to 0 both fire it. The server stores `value` as the last handler left
//! it, in the statistic that `category` and `stat` name then.

use std::sync::Arc;

use pumpkin_data::statistic::StatisticCategory;

use crate::entity::player::Player;
use crate::plugin::player::player_statistic_increment::PlayerStatisticIncrementEvent;
use crate::server::Server;

/// The server and the player of a fire site, only when a handler listens.
fn listening(player: &Player) -> Option<(Arc<Server>, Arc<Player>)> {
    let world = player.world();
    let server = world.server.upgrade()?;
    if !server
        .plugin_manager
        .has_handlers::<PlayerStatisticIncrementEvent>()
    {
        return None;
    }
    let player = world.get_player_by_uuid(player.gameprofile.id)?;
    Some((server, player))
}

/// Adds `amount` to a statistic of `player` (`Player::increment_stat`).
pub fn increment_stat(player: &Player, category: StatisticCategory, stat: i32, amount: i32) {
    if let Some(listener) = listening(player) {
        award(player, listener, category, stat, |total| {
            (amount, total.saturating_add(amount))
        });
    } else {
        // A one-time increment can arrive during the tick of the player in another world.
        lock_stats(player).increment(category, stat, amount);
    }
}

/// Sets a statistic of `player` to `value` (`Player::set_stat`).
pub fn set_stat(player: &Player, category: StatisticCategory, stat: i32, value: i32) {
    if let Some(listener) = listening(player) {
        award(player, listener, category, stat, |total| {
            (value.saturating_sub(total), value)
        });
    } else {
        lock_stats(player).set(category, stat, value);
    }
}

fn lock_stats(
    player: &Player,
) -> std::sync::MutexGuard<'_, crate::entity::player::statistics::Statistics> {
    player
        .stats
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
}

/// Fires the event with the change and the new total that `change` returns for the current
/// total. The stats lock is not held while the handlers run, so the stored `value` overwrites a
/// change to the same statistic that another thread made during the fire.
fn award(
    player: &Player,
    (server, player_arc): (Arc<Server>, Arc<Player>),
    category: StatisticCategory,
    stat: i32,
    change: impl FnOnce(i32) -> (i32, i32),
) {
    let total = lock_stats(player).get(category, stat);
    let (amount, value) = change(total);
    let mut event = PlayerStatisticIncrementEvent::new(player_arc, category, stat, amount, value);
    event = server.plugin_manager.fire_blocking(&server, event);
    if !event.cancelled {
        lock_stats(player).set(event.category, event.stat, event.value);
    }
}
