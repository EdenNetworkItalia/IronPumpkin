use crate::entity::player::Player;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_macros::Event;
use std::sync::Arc;

/// An event that occurs when an item is prepared in an anvil.
///
/// `NeoForge`: `net.neoforged.neoforge.event.AnvilUpdateEvent`, fired by
/// `CommonHooks.onAnvilUpdate` after `AnvilMenu.createResult` computed the vanilla result, when
/// the left input is not empty. It fires on each result update (an input click, a quick move, a
/// rename), after the player released the lock of its screen handler. The anvil applies
/// `output`, `repair_cost` and `material_cost` as the last handler left them; a cancelled event
/// leaves the anvil with no output and no cost. When the inputs, the name or the result changed
/// while the event fired, the anvil keeps its state.
#[derive(Event, Clone)]
#[event(writeback = "selective")]
pub struct PrepareAnvilEvent {
    /// The player using the anvil.
    pub player: Arc<Player>,

    /// The name in the anvil text field, empty when the client sent none: `NeoForge` gives
    /// `null` for no name, this field cannot tell no name from an empty name. The server cannot
    /// change it, so the anvil ignores a change.
    #[event(writable)]
    pub rename_text: String,

    /// The level cost of the operation (`AnvilUpdateEvent#getXpCost`), the vanilla cost by default.
    #[event(writable)]
    pub repair_cost: u32,

    /// The item in the left input slot.
    #[event(native)]
    pub left: ItemStack,

    /// The item in the right input slot.
    #[event(native)]
    pub right: ItemStack,

    /// The item the anvil puts in the output slot, the vanilla result by default.
    #[event(native)]
    pub output: ItemStack,

    /// How many right inputs the operation consumes, the vanilla count by default. Zero consumes
    /// the whole right stack, as in vanilla.
    #[event(native)]
    pub material_cost: i32,

    /// The vanilla result, cost and material cost (`AnvilUpdateEvent#getVanillaResult`).
    #[event(native)]
    pub vanilla_output: ItemStack,
    #[event(native)]
    pub vanilla_repair_cost: u32,
    #[event(native)]
    pub vanilla_material_cost: i32,

    // `#[cancellable]` would add `cancelled` to the record of the plugin API, which has none.
    #[event(native)]
    pub cancelled: bool,
}

impl crate::plugin::Cancellable for PrepareAnvilEvent {
    fn cancelled(&self) -> bool {
        self.cancelled
    }

    fn set_cancelled(&mut self, cancelled: bool) {
        self.cancelled = cancelled;
    }
}

impl PrepareAnvilEvent {
    /// Creates the event for the vanilla result of the anvil.
    #[must_use]
    pub fn new(
        player: Arc<Player>,
        rename_text: String,
        left: ItemStack,
        right: ItemStack,
        vanilla_output: ItemStack,
        vanilla_repair_cost: u32,
        vanilla_material_cost: i32,
    ) -> Self {
        Self {
            player,
            rename_text,
            repair_cost: vanilla_repair_cost,
            left,
            right,
            output: vanilla_output.clone(),
            material_cost: vanilla_material_cost,
            vanilla_output,
            vanilla_repair_cost,
            vanilla_material_cost,
            cancelled: false,
        }
    }
}
