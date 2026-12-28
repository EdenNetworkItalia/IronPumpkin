use std::sync::Arc;

use pumpkin_data::item_stack::ItemStack;
use pumpkin_macros::{NeoForgeEvent, cancellable};

use super::PlayerEvent;
use crate::entity::player::Player;

/// `NeoForge` `AnvilCraftEvent.Pre`: a player takes the result of an anvil.
///
/// Fires for a click that takes the anvil result, before the cost is paid, after the click
/// released the screen-handler lock. The inputs and the output are in no slot while the handlers
/// run: read them from the event. The player gets the output after the event, with or without a
/// cancel, except when it left the server (see below).
///
/// A cancel skips the vanilla end of the take, as in `NeoForge`: the player pays no levels, the
/// anvil takes no damage and the Post does not fire. The handler does that work itself. The inputs
/// are used up, unless a handler puts stacks back with `new_left` and `new_right`. In `NeoForge`
/// the inputs stay in the anvil after a cancel, so a handler that leaves them makes a second copy.
///
/// What a handler puts back is its own decision, like each item that a plugin creates: the
/// original inputs together with the output are a copy.
///
/// A handler can close the screen. The output and the returned stacks go to the player then.
///
/// The player can leave the server during the event. After a cancel the output and the returned
/// stacks fall to the ground. Without a cancel the take is undone, because the player cannot pay
/// any more: the inputs fall to the ground, there is no output, and the Post does not fire.
#[cancellable]
#[derive(NeoForgeEvent, Clone)]
pub struct AnvilCraftEventPre {
    pub player: Arc<Player>,
    pub left: ItemStack,
    pub right: ItemStack,

    /// The stack that the player gets. A change here has no effect, as in `NeoForge`, where
    /// `getOutput` returns a copy.
    pub output: ItemStack,

    /// The stack that goes into the left slot after a cancel, empty by default. Without a cancel
    /// the server does not read it.
    pub new_left: ItemStack,

    /// The stack that goes into the right slot after a cancel, empty by default. Without a cancel
    /// the server does not read it.
    pub new_right: ItemStack,
}

impl AnvilCraftEventPre {
    #[must_use]
    pub fn new(player: Arc<Player>, left: ItemStack, right: ItemStack, output: ItemStack) -> Self {
        Self {
            player,
            left,
            right,
            output,
            new_left: ItemStack::EMPTY.clone(),
            new_right: ItemStack::EMPTY.clone(),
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
#[derive(NeoForgeEvent, Clone)]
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
