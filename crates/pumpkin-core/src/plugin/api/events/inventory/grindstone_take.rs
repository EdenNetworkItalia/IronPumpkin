use std::sync::Arc;

use pumpkin_data::item_stack::ItemStack;
use pumpkin_macros::{NeoForgeEvent, cancellable};
use pumpkin_util::math::position::BlockPos;

use crate::entity::player::Player;

/// Fires for a click that takes the result of a grindstone, after the player released the lock of
/// its screen handler. The inputs and the result are in no slot while the handlers run.
///
/// `NeoForge`: `net.neoforged.neoforge.event.GrindstoneEvent.OnTakeItem`, fired by
/// `CommonHooks.onGrindstoneTake` from the result slot of `GrindstoneMenu`.
///
/// The player gets the result after the event, and the inputs of the grindstone become `new_top`
/// and `new_bottom`, with or without a cancel. Without a cancel the grindstone gives `xp` and
/// makes its sound. A cancel skips both, and the handler does that work itself.
///
/// In `NeoForge` the inputs stay in the grindstone after a cancel, and `new_top` and `new_bottom`
/// have no effect, so a handler that leaves the inputs makes a second copy. What a handler puts
/// back is its own decision, like each item that a plugin creates: the original inputs together
/// with the result are a copy.
///
/// A handler can close the screen. The result and the new inputs go to the player then, and to the
/// ground when the player left the server.
#[cancellable]
#[derive(NeoForgeEvent, Clone)]
pub struct GrindstoneEventOnTakeItem {
    /// The player who took the result (`getPlayer`).
    pub player: Arc<Player>,

    /// The position of the grindstone, the zero position when the player has no open container
    /// (`getContainerAccess`).
    pub pos: BlockPos,

    /// The item in the top input slot when the player took the result (`getTopItem`).
    pub top: ItemStack,

    /// The item in the bottom input slot when the player took the result (`getBottomItem`).
    pub bottom: ItemStack,

    /// The experience the grindstone gives (`getXp`): the amount a handler of
    /// [`PrepareGrindstoneEvent`](super::prepare_grindstone::PrepareGrindstoneEvent) set, or
    /// the vanilla amount.
    pub xp: i32,

    /// The item of the top input slot after the take, empty by default (`getNewTopItem`).
    pub new_top: ItemStack,

    /// The item of the bottom input slot after the take, empty by default (`getNewBottomItem`).
    pub new_bottom: ItemStack,
}

impl GrindstoneEventOnTakeItem {
    #[must_use]
    pub fn new(
        player: Arc<Player>,
        pos: BlockPos,
        top: ItemStack,
        bottom: ItemStack,
        xp: i32,
    ) -> Self {
        Self {
            player,
            pos,
            top,
            bottom,
            xp,
            new_top: ItemStack::EMPTY.clone(),
            new_bottom: ItemStack::EMPTY.clone(),
            cancelled: false,
        }
    }
}
