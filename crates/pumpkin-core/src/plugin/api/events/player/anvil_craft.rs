use std::sync::Arc;

use pumpkin_data::item_stack::ItemStack;
use pumpkin_macros::{Event, cancellable};

use super::PlayerEvent;
use crate::entity::player::Player;

/// `NeoForge` `AnvilCraftEvent.Pre`: a player takes the result of an anvil.
///
/// Fires for a click that takes the anvil result, before the cost is paid, after the click
/// released the screen-handler lock. The inputs and the output are in no slot while the handlers
/// run: read them from the event. A handler can close the screen.
///
/// A cancel gives the inputs back to the anvil, or to the player when the anvil closed. The player
/// does not get the output and pays no levels, the anvil takes no damage and the Post does not
/// fire. This differs from `NeoForge`, where the player keeps the output of a cancelled take and
/// the inputs stay in the anvil, so that a handler which does not use them up makes a second copy.
///
/// Without a cancel the player gets the output, also when a handler closed the anvil.
#[cancellable]
#[derive(Event, Clone)]
pub struct AnvilCraftEventPre {
    pub player: Arc<Player>,
    pub left: ItemStack,
    pub right: ItemStack,
    pub output: ItemStack,
}

impl AnvilCraftEventPre {
    #[must_use]
    pub const fn new(
        player: Arc<Player>,
        left: ItemStack,
        right: ItemStack,
        output: ItemStack,
    ) -> Self {
        Self {
            player,
            left,
            right,
            output,
            cancelled: false,
        }
    }
}

impl PlayerEvent for AnvilCraftEventPre {
    fn get_player(&self) -> &Arc<Player> {
        &self.player
    }
}

/// `NeoForge` `AnvilCraftEvent.Post`: a player took the result of an anvil.
///
/// Fires at the end of the take, after the levels are paid, the inputs are used and the anvil
/// update event of the new inputs fired, outside the screen-handler lock. `left` and `right`
/// are the inputs before the take; the anvil has the inputs after it.
#[derive(Event, Clone)]
pub struct AnvilCraftEventPost {
    pub player: Arc<Player>,
    pub left: ItemStack,
    pub right: ItemStack,
    pub output: ItemStack,
}

impl AnvilCraftEventPost {
    #[must_use]
    pub const fn new(
        player: Arc<Player>,
        left: ItemStack,
        right: ItemStack,
        output: ItemStack,
    ) -> Self {
        Self {
            player,
            left,
            right,
            output,
        }
    }
}

impl PlayerEvent for AnvilCraftEventPost {
    fn get_player(&self) -> &Arc<Player> {
        &self.player
    }
}
