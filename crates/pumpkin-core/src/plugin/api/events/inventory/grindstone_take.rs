use std::sync::Arc;

use pumpkin_data::item_stack::ItemStack;
use pumpkin_macros::{Event, cancellable};
use pumpkin_util::math::position::BlockPos;

use crate::entity::player::Player;

/// Fires for a click that takes the result of a grindstone, after the player released the lock of
/// its screen handler. The inputs and the result are in no slot while the handlers run.
///
/// `NeoForge`: `net.neoforged.neoforge.event.GrindstoneEvent.OnTakeItem`, fired by
/// `CommonHooks.onGrindstoneTake` from the result slot of `GrindstoneMenu`.
///
/// A cancelled event gives no experience and puts `top` and `bottom` back into the grindstone, and
/// the player does not get the result. This differs from `NeoForge`, where the player keeps the
/// result of a cancelled take, so that a handler which does not use the inputs up makes a second
/// copy. Otherwise the player gets the result, the grindstone gives `xp` and its inputs become
/// `new_top` and `new_bottom`. The player gets the inputs of a grindstone that closed meanwhile.
#[cancellable]
#[derive(Event, Clone)]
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
