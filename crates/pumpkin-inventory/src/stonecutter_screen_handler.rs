use std::any::Any;
use std::sync::atomic::{AtomicI32, AtomicI64, AtomicU8, AtomicU16, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use crate::inventory::Inventory;
use crate::inventory::SimpleInventory;
use crate::player::player_inventory::PlayerInventory;
use crate::recipe_index::{self, RecipeOutput};
use crate::screen_handler::{
    InventoryPlayer, ScreenHandler, ScreenHandlerBehaviour, ScreenProperty,
};
use crate::slot::{NormalSlot, Slot};
use crate::window_property::PropertyDelegate;

use pumpkin_data::dynamic::ContentIds;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::screen::WindowType;
use pumpkin_data::sound::Sound;
use pumpkin_data::statistic::StatisticCategory;
use pumpkin_protocol::java::server::play::SlotActionType;

/// The stonecutter recipes for `input` for a client in mode `ids`, in the order of its recipe
/// buttons.
#[must_use]
pub fn get_stonecutter_recipes(input: &ItemStack, ids: ContentIds) -> Vec<RecipeOutput> {
    if input.is_empty() {
        return Vec::new();
    }
    recipe_index::current()
        .stonecutter_recipes_for(input.item, ids)
        .map(|r| r.result.clone())
        .collect()
}

pub struct StonecutterState {
    pub input_inventory: Arc<SimpleInventory>,
    pub output_inventory: Arc<SimpleInventory>,
    pub selected_recipe_index: AtomicI32,
    pub input_item: AtomicU16,
    /// The choices for `input_item`, which a reload leaves as they are (vanilla `recipesForInput`).
    pub recipes_for_input: Mutex<Arc<[RecipeOutput]>>,
    pub last_sound_time: AtomicI64,
    /// The mode of the client, which decides its list of recipes.
    pub content_ids: ContentIds,
}

impl StonecutterState {
    fn recipes_for_input(&self) -> Arc<[RecipeOutput]> {
        self.recipes_for_input
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .clone()
    }

    fn is_valid_recipe_index(&self, index: i32) -> bool {
        index >= 0 && (index as usize) < self.recipes_for_input().len()
    }

    /// Vanilla `StonecutterMenu.slotsChanged` and `setupRecipeList`
    /// (`StonecutterMenu.java:129-141`).
    pub fn slots_changed(&self) {
        let input = self.input_inventory.get_stack(0);
        let input_item = if input.is_empty() { 0 } else { input.item.id };
        if self.input_item.swap(input_item, Ordering::Relaxed) != input_item {
            self.selected_recipe_index.store(-1, Ordering::Relaxed);
            self.output_inventory.set_stack(0, ItemStack::EMPTY.clone());
            let recipes = get_stonecutter_recipes(&input, self.content_ids);
            *self
                .recipes_for_input
                .lock()
                .unwrap_or_else(PoisonError::into_inner) = recipes.into();
        }
    }

    pub fn setup_result_slot(&self, index: i32) {
        let recipes = self.recipes_for_input();
        let result = if index >= 0
            && let Some(recipe) = recipes.get(index as usize)
        {
            recipe.assemble()
        } else {
            ItemStack::EMPTY.clone()
        };
        self.output_inventory.set_stack(0, result);
    }
}

impl PropertyDelegate for StonecutterState {
    fn get_property(&self, index: i32) -> i32 {
        if index == 0 {
            self.selected_recipe_index.load(Ordering::Relaxed)
        } else {
            0
        }
    }

    fn set_property(&self, index: i32, value: i32) {
        if index == 0 {
            self.selected_recipe_index.store(value, Ordering::Relaxed);
        }
    }

    fn get_properties_size(&self) -> i32 {
        1
    }
}

pub struct StonecutterScreenHandler {
    behaviour: ScreenHandlerBehaviour,
    pub input_inventory: Arc<SimpleInventory>,
    pub output_inventory: Arc<SimpleInventory>,
    pub state: Arc<StonecutterState>,
}

impl StonecutterScreenHandler {
    pub const INPUT_SLOT: i32 = 0;
    pub const RESULT_SLOT: i32 = 1;
    pub const INV_SLOT_START: i32 = 2;
    pub const INV_SLOT_END: i32 = 29;
    pub const USE_ROW_SLOT_START: i32 = 29;
    pub const USE_ROW_SLOT_END: i32 = 38;

    pub fn new(
        sync_id: u8,
        player_inventory: &Arc<PlayerInventory>,
        content_ids: ContentIds,
    ) -> Self {
        let behaviour = ScreenHandlerBehaviour::new(sync_id, Some(WindowType::Stonecutter));
        let input_inventory = Arc::new(SimpleInventory::new(1));
        let output_inventory = Arc::new(SimpleInventory::new(1));
        let state = Arc::new(StonecutterState {
            input_inventory: input_inventory.clone(),
            output_inventory: output_inventory.clone(),
            selected_recipe_index: AtomicI32::new(-1),
            input_item: AtomicU16::new(0),
            recipes_for_input: Mutex::default(),
            last_sound_time: AtomicI64::new(0),
            content_ids,
        });

        let mut handler = Self {
            behaviour,
            input_inventory: input_inventory.clone(),
            output_inventory: output_inventory.clone(),
            state: state.clone(),
        };

        handler.add_slot(Arc::new(NormalSlot::new(
            input_inventory as Arc<dyn Inventory>,
            0,
        )));
        handler.add_slot(Arc::new(StonecutterOutputSlot::new(
            output_inventory as Arc<dyn Inventory>,
            state.clone(),
            0,
        )));

        let player_inventory: Arc<dyn Inventory> = player_inventory.clone();
        handler.add_player_slots(&player_inventory);
        handler.add_property(ScreenProperty::new(state, 0));

        handler
    }

    pub fn update_output(&self) {
        self.state.slots_changed();
        self.state
            .setup_result_slot(self.state.selected_recipe_index.load(Ordering::Relaxed));
    }

    /// Selects the choice at `index`, or none when there is no such choice.
    pub fn set_selected_recipe(&self, index: Option<usize>) {
        self.state.slots_changed();
        let index = index
            .and_then(|index| i32::try_from(index).ok())
            .filter(|&index| self.state.is_valid_recipe_index(index))
            .unwrap_or(-1);
        self.state
            .selected_recipe_index
            .store(index, Ordering::Relaxed);
        self.state.setup_result_slot(index);
    }

    /// The choices a recipe index refers to.
    #[must_use]
    pub fn recipes_for_input(&self) -> Arc<[RecipeOutput]> {
        self.state.slots_changed();
        self.state.recipes_for_input()
    }

    #[must_use]
    pub fn get_available_recipes(&self, input: &ItemStack) -> Vec<RecipeOutput> {
        get_stonecutter_recipes(input, self.state.content_ids)
    }

    fn accepts_input(&self, stack: &ItemStack) -> bool {
        !self.get_available_recipes(stack).is_empty()
    }
}

impl ScreenHandler for StonecutterScreenHandler {
    fn can_take_item_for_pick_all(&self, _carried: &ItemStack, slot_index: usize) -> bool {
        slot_index != 1
    }
    fn get_behaviour(&self) -> &ScreenHandlerBehaviour {
        &self.behaviour
    }

    fn get_behaviour_mut(&mut self) -> &mut ScreenHandlerBehaviour {
        &mut self.behaviour
    }

    fn as_any(&self) -> &dyn Any {
        self
    }

    fn as_any_mut(&mut self) -> &mut dyn Any {
        self
    }

    fn on_button_click(&mut self, _player: &dyn InventoryPlayer, button_id: i32) -> bool {
        self.state.slots_changed();
        if self.state.selected_recipe_index.load(Ordering::Relaxed) == button_id {
            return false;
        }
        if self.state.is_valid_recipe_index(button_id) {
            self.state
                .selected_recipe_index
                .store(button_id, Ordering::Relaxed);
            self.state.setup_result_slot(button_id);
        }
        true
    }

    fn on_slot_click(
        &mut self,
        slot_index: i32,
        button: i32,
        action_type: SlotActionType,
        player: &dyn InventoryPlayer,
    ) {
        if slot_index == Self::RESULT_SLOT {
            // The ingredient can be another one since the last click.
            self.state.slots_changed();
        }
        self.internal_on_slot_click(slot_index, button, action_type, player);
        self.state.slots_changed();
    }

    fn quick_move(&mut self, player: &dyn InventoryPlayer, slot_index: i32) -> ItemStack {
        let Some(slot) = self.get_behaviour().slots.get(slot_index as usize).cloned() else {
            return ItemStack::EMPTY.clone();
        };
        let (inventory, hotbar) = (Self::INV_SLOT_START, Self::USE_ROW_SLOT_START);
        let end = Self::USE_ROW_SLOT_END;
        let moved = if slot_index == Self::RESULT_SLOT {
            self.move_result(player, slot_index, inventory, end, true)
        } else if slot_index == Self::INPUT_SLOT {
            self.move_items(player, slot_index, inventory, end, false)
        } else if self.accepts_input(&slot.get_stack()) {
            let (input, result) = (Self::INPUT_SLOT, Self::RESULT_SLOT);
            self.move_items(player, slot_index, input, result, false)
        } else if slot_index < hotbar {
            self.move_items(player, slot_index, hotbar, end, false)
        } else {
            self.move_items(player, slot_index, inventory, Self::INV_SLOT_END, false)
        };
        self.state.slots_changed();
        moved
    }

    fn on_closed(&mut self, _player: &dyn InventoryPlayer) -> Vec<ItemStack> {
        self.output_inventory.set_stack(0, ItemStack::EMPTY.clone());
        self.take_close_items(self.input_inventory.as_ref(), self.input_inventory.size())
    }
}

pub struct StonecutterOutputSlot {
    pub inventory: Arc<dyn Inventory>,
    pub state: Arc<StonecutterState>,
    pub index: usize,
    pub id: AtomicU8,
}

impl StonecutterOutputSlot {
    pub fn new(inventory: Arc<dyn Inventory>, state: Arc<StonecutterState>, index: usize) -> Self {
        Self {
            inventory,
            state,
            index,
            id: AtomicU8::new(0),
        }
    }
}

impl Slot for StonecutterOutputSlot {
    fn get_inventory(&self) -> Arc<dyn Inventory> {
        self.inventory.clone()
    }

    fn get_index(&self) -> usize {
        self.index
    }

    fn set_id(&self, id: usize) {
        self.id.store(id as u8, Ordering::Relaxed);
    }

    fn on_take_item(&self, player: &dyn InventoryPlayer, stack: &ItemStack) {
        player.increment_stat(
            StatisticCategory::Crafted,
            stack.item.id as i32,
            stack.item_count as i32,
        );
        player.on_recipe_crafted(stack);
        let remaining = self.state.input_inventory.remove_stack_specific(0, 1);
        if !remaining.is_empty() {
            self.state
                .setup_result_slot(self.state.selected_recipe_index.load(Ordering::Relaxed));
        }
        self.state.slots_changed();

        let game_time = player.game_time();
        if self
            .state
            .last_sound_time
            .swap(game_time, Ordering::Relaxed)
            != game_time
        {
            player.play_block_sound(Sound::UiStonecutterTakeResult, 1.0);
        }
        self.mark_dirty();
    }

    /// Vanilla `ResultContainer.removeItem` gives the whole stack for each amount.
    fn take_stack(&self, _amount: u8) -> ItemStack {
        self.inventory.remove_stack(self.index)
    }

    fn can_insert(&self, _stack: &ItemStack) -> bool {
        false
    }

    fn get_stack(&self) -> ItemStack {
        self.inventory.get_stack(self.index)
    }

    fn get_cloned_stack(&self) -> ItemStack {
        self.inventory.get_stack(self.index)
    }

    fn has_stack(&self) -> bool {
        !self.inventory.get_stack(self.index).is_empty()
    }

    fn set_stack(&self, stack: ItemStack) {
        self.inventory.set_stack(self.index, stack);
    }

    fn set_stack_prev(&self, _stack: ItemStack, _previous_stack: ItemStack) {}

    fn mark_dirty(&self) {
        self.inventory.mark_dirty();
    }
}
