//! The stacks that one Bedrock item stack request moves.
//!
//! A request names places of the open screen. Each name is looked up first, so two names of one
//! slot are one place, and a name that the screen does not have is refused. The items leave their
//! place before they appear in another one. A result comes only out of a craft, which uses the
//! ingredients up.

use std::sync::{Arc, PoisonError};

use pumpkin_data::{item_stack::ItemStack, screen::WindowType};
use pumpkin_inventory::{
    loom_screen_handler::LoomScreenHandler,
    merchant::merchant_screen_handler::MerchantScreenHandler,
    player::player_screen_handler::PlayerScreenHandler,
    screen_handler::{ScreenHandler, offer_or_drop_stack},
};
use pumpkin_protocol::bedrock::{
    network_item::ContainerName, server::item_stack_request::ItemStackRequestSlotInfo,
};

use super::item_stack_request::{
    SlotUpdate, get_output_screen_slot, map_bedrock_container_slot,
    record_specialized_container_input_updates, record_update, refresh_specialized_screen_results,
};
use crate::entity::player::Player;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Place {
    /// The output of a craft action of this request.
    Created,
    Cursor,
    /// A slot that holds a stack.
    Slot(usize),
    /// The result slot. Its stack becomes [`Self::Created`] when the inputs are used up.
    Result(usize),
}

/// The slot that shows the result of the inputs, which is no stack of its own.
fn result_slot(screen_handler: &dyn ScreenHandler) -> Option<usize> {
    let Some(window_type) = screen_handler.window_type() else {
        return screen_handler
            .as_any()
            .is::<PlayerScreenHandler>()
            .then_some(0);
    };
    match window_type {
        WindowType::Crafting => Some(0),
        WindowType::Stonecutter => Some(1),
        WindowType::Anvil
        | WindowType::Grindstone
        | WindowType::Merchant
        | WindowType::CartographyTable => Some(2),
        WindowType::Loom | WindowType::Smithing => Some(3),
        _ => None,
    }
}

/// Whether the screen gives its result only for a craft action.
pub(super) fn has_recipe_result(screen_handler: &dyn ScreenHandler) -> bool {
    screen_handler.as_any().is::<PlayerScreenHandler>()
        || matches!(
            screen_handler.window_type(),
            Some(WindowType::Crafting | WindowType::Stonecutter)
        )
}

pub(super) struct Moves<'a> {
    player: &'a Arc<Player>,
    filter_strings: &'a [String],
    created: Option<ItemStack>,
    /// `created` comes out of the creative inventory, so the rest of it is no item of the player.
    is_creative_item: bool,
    pub(super) updates: Vec<SlotUpdate>,
}

impl<'a> Moves<'a> {
    pub(super) const fn new(player: &'a Arc<Player>, filter_strings: &'a [String]) -> Self {
        Self {
            player,
            filter_strings,
            created: None,
            is_creative_item: false,
            updates: Vec::new(),
        }
    }

    /// Sets the output of a craft that used its ingredients up.
    pub(super) fn craft(&mut self, output: ItemStack) {
        self.give_rest();
        self.created = Some(output);
        self.is_creative_item = false;
    }

    /// Sets the item that a creative player takes out of the creative inventory.
    pub(super) fn create(&mut self, item: ItemStack) {
        self.give_rest();
        self.created = Some(item);
        self.is_creative_item = true;
    }

    /// Gives the output that the request left behind to the player. Returns whether there was one.
    pub(super) fn give_rest(&mut self) -> bool {
        let rest = self.created.take().filter(|_| !self.is_creative_item);
        let has_rest = rest.is_some();
        if let Some(rest) = rest {
            offer_or_drop_stack(self.player.as_ref(), rest);
        }
        has_rest
    }

    fn place(
        &self,
        screen_handler: &dyn ScreenHandler,
        info: &ItemStackRequestSlotInfo,
    ) -> Option<Place> {
        match info.container_name.container_name {
            ContainerName::CreatedOutput if self.created.is_some() => Some(Place::Created),
            ContainerName::Cursor => Some(Place::Cursor),
            name => {
                let slot = map_bedrock_container_slot(screen_handler, name, info.slot_id)?;
                if result_slot(screen_handler) != Some(slot) {
                    return Some(Place::Slot(slot));
                }
                let is_result = !has_recipe_result(screen_handler)
                    && !screen_handler.as_any().is::<LoomScreenHandler>()
                    && get_output_screen_slot(screen_handler, info) == Some(slot);
                is_result.then_some(Place::Result(slot))
            }
        }
    }

    fn stack(&self, screen_handler: &dyn ScreenHandler, place: Place) -> ItemStack {
        let behaviour = screen_handler.get_behaviour();
        match place {
            Place::Created => self
                .created
                .clone()
                .unwrap_or_else(|| ItemStack::EMPTY.clone()),
            Place::Cursor => behaviour
                .cursor_stack
                .lock()
                .unwrap_or_else(PoisonError::into_inner)
                .clone(),
            Place::Slot(slot) | Place::Result(slot) => behaviour.slots[slot].get_cloned_stack(),
        }
    }

    fn can_take(&self, screen_handler: &dyn ScreenHandler, place: Place) -> bool {
        let behaviour = screen_handler.get_behaviour();
        match place {
            Place::Created | Place::Cursor => true,
            Place::Slot(slot) | Place::Result(slot) => {
                behaviour.can_grab_from_slot(slot)
                    && behaviour.slots[slot].can_take_items(self.player.as_ref())
            }
        }
    }

    /// The number of items of `stack` that `place` takes when it holds `held`.
    fn room(
        screen_handler: &dyn ScreenHandler,
        place: Place,
        stack: &ItemStack,
        held: &ItemStack,
    ) -> u8 {
        let behaviour = screen_handler.get_behaviour();
        let max = match place {
            Place::Cursor => stack.get_max_stack_size(),
            Place::Slot(slot)
                if behaviour.can_put_in_slot(slot) && behaviour.slots[slot].can_insert(stack) =>
            {
                behaviour.slots[slot].get_max_item_count_for_stack(stack)
            }
            _ => 0,
        };
        if held.is_empty() || held.are_items_and_components_equal(stack) {
            max.saturating_sub(held.item_count)
        } else {
            0
        }
    }

    /// Tells the other players and the sync state what `slot` holds now.
    fn slot_changed(&self, screen_handler: &mut dyn ScreenHandler, slot: usize) {
        let stack = screen_handler.get_behaviour().slots[slot].get_cloned_stack();
        if screen_handler.as_any().is::<PlayerScreenHandler>() {
            self.player.sync_screen_slot_equipment(slot, &stack);
        }
        screen_handler.set_received_stack(slot, stack);
    }

    /// Takes up to `count` items out of `place` when it still holds the item of `kind`.
    fn take(
        &mut self,
        screen_handler: &mut dyn ScreenHandler,
        place: Place,
        kind: &ItemStack,
        count: u8,
    ) -> ItemStack {
        match place {
            Place::Created => {
                let Some(created) = &mut self.created else {
                    return ItemStack::EMPTY.clone();
                };
                let taken = created.split(count);
                if created.is_empty() {
                    self.created = None;
                }
                taken
            }
            Place::Cursor => {
                let mut cursor = screen_handler
                    .get_behaviour()
                    .cursor_stack
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if cursor.are_items_and_components_equal(kind) {
                    cursor.split(count)
                } else {
                    ItemStack::EMPTY.clone()
                }
            }
            Place::Slot(index) => {
                let slot = screen_handler.get_behaviour().slots[index].clone();
                let taken = slot.take_matching(kind, count);
                if !taken.is_empty() {
                    slot.on_take_item(self.player.as_ref(), &taken);
                }
                self.slot_changed(screen_handler, index);
                taken
            }
            Place::Result(_) => ItemStack::EMPTY.clone(),
        }
    }

    /// Puts `stack` into `place`, and gives what has no room to the player.
    fn put(&self, screen_handler: &mut dyn ScreenHandler, place: Place, mut stack: ItemStack) {
        match place {
            Place::Cursor => {
                let mut cursor = screen_handler
                    .get_behaviour()
                    .cursor_stack
                    .lock()
                    .unwrap_or_else(PoisonError::into_inner);
                if cursor.is_empty() {
                    std::mem::swap(&mut *cursor, &mut stack);
                } else if cursor.are_items_and_components_equal(&stack) {
                    let room = cursor
                        .get_max_stack_size()
                        .saturating_sub(cursor.item_count);
                    cursor.increment(stack.split(room).item_count);
                }
            }
            Place::Slot(index) => {
                screen_handler.get_behaviour().slots[index].put_in(&mut stack, u8::MAX);
                self.slot_changed(screen_handler, index);
            }
            Place::Created | Place::Result(_) => {}
        }
        if !stack.is_empty() {
            offer_or_drop_stack(self.player.as_ref(), stack);
        }
    }

    /// Makes the banner of a loom action and uses the inputs up. The pattern of the request is in no
    /// slot, so a later action cannot check the result against the inputs.
    pub(super) fn craft_banner(
        &mut self,
        screen_handler: &mut dyn ScreenHandler,
        pattern: &str,
    ) -> bool {
        let Some(loom) = screen_handler
            .as_any_mut()
            .downcast_mut::<LoomScreenHandler>()
        else {
            return false;
        };
        // TODO: map Bedrock's short pattern codes (`bo`) to pattern names, and reject patterns
        // that are not in `selectable_patterns`.
        loom.select_pattern(pattern);
        self.take_result(screen_handler, 3)
    }

    /// Uses the inputs of the result slot up and makes the result the output of this request.
    fn take_result(&mut self, screen_handler: &mut dyn ScreenHandler, index: usize) -> bool {
        let slot = screen_handler.get_behaviour().slots[index].clone();
        let result = if let Some(merchant) = screen_handler
            .as_any_mut()
            .downcast_mut::<MerchantScreenHandler>()
        {
            let result = slot.get_cloned_stack();
            if result.is_empty() || !merchant.complete_bedrock_trade(self.player.as_ref()) {
                return false;
            }
            result
        } else {
            // `craft_banner` made the result of a loom right now.
            if !screen_handler.as_any().is::<LoomScreenHandler>() {
                refresh_specialized_screen_results(
                    self.player,
                    screen_handler,
                    self.filter_strings,
                    &mut self.updates,
                );
            }
            let result = slot.take_stack(u8::MAX);
            if result.is_empty() {
                return false;
            }
            slot.on_take_item(self.player.as_ref(), &result);
            result
        };
        self.craft(result);
        record_specialized_container_input_updates(screen_handler, &mut self.updates);
        true
    }

    /// The place and the stack of a source that the player may empty. The output of a result slot
    /// is made first when `can_craft` holds for it.
    fn source(
        &mut self,
        screen_handler: &mut dyn ScreenHandler,
        info: &ItemStackRequestSlotInfo,
        can_craft: impl FnOnce(&dyn ScreenHandler, &ItemStack) -> bool,
    ) -> Option<(Place, ItemStack)> {
        let place = self.place(screen_handler, info)?;
        let stack = self.stack(screen_handler, place);
        if stack.is_empty()
            || !self.can_take(screen_handler, place)
            || !can_craft(screen_handler, &stack)
        {
            return None;
        }
        let Place::Result(slot) = place else {
            return Some((place, stack));
        };
        if !self.take_result(screen_handler, slot) {
            return None;
        }
        let stack = self.stack(screen_handler, Place::Created);
        Some((Place::Created, stack))
    }

    fn record(
        &mut self,
        screen_handler: &dyn ScreenHandler,
        info: &ItemStackRequestSlotInfo,
        place: Place,
    ) {
        let stack = self.stack(screen_handler, place);
        let name = info.container_name.clone();
        record_update(&mut self.updates, name, info.slot_id, &stack);
    }

    /// Records what the slot of a consume action holds. The craft of the request used the
    /// ingredient up already, or does it when the player takes the result.
    pub(super) fn record_ingredient(
        &mut self,
        screen_handler: &dyn ScreenHandler,
        info: &ItemStackRequestSlotInfo,
    ) {
        if let Some(place) = self.place(screen_handler, info) {
            self.record(screen_handler, info, place);
        }
    }

    /// Moves `count` items. Returns `false`, without a change, when the request is not valid.
    pub(super) fn transfer(
        &mut self,
        screen_handler: &mut dyn ScreenHandler,
        count: u8,
        source: &ItemStackRequestSlotInfo,
        destination: &ItemStackRequestSlotInfo,
    ) -> bool {
        let Some(target) = self.place(screen_handler, destination) else {
            return false;
        };
        if self.place(screen_handler, source) == Some(target) {
            return false;
        }
        let held = self.stack(screen_handler, target);
        let fits = |screen_handler: &dyn ScreenHandler, stack: &ItemStack| {
            Self::room(screen_handler, target, stack, &held) >= count.min(stack.item_count)
        };
        let Some((place, stack)) = self.source(screen_handler, source, fits) else {
            return false;
        };
        let moving = self.take(screen_handler, place, &stack, count);
        self.put(screen_handler, target, moving);
        self.record(screen_handler, source, place);
        self.record(screen_handler, destination, target);
        true
    }

    /// Swaps two stacks. Returns `false`, without a change, when the request is not valid.
    pub(super) fn swap(
        &mut self,
        screen_handler: &mut dyn ScreenHandler,
        first: &ItemStackRequestSlotInfo,
        second: &ItemStackRequestSlotInfo,
    ) -> bool {
        let places = [first, second].map(|info| {
            self.place(screen_handler, info)
                .filter(|place| matches!(place, Place::Cursor | Place::Slot(_)))
        });
        let [Some(first_place), Some(second_place)] = places else {
            return false;
        };
        if first_place == second_place {
            return false;
        }
        let first_stack = self.stack(screen_handler, first_place);
        let second_stack = self.stack(screen_handler, second_place);
        let fits = |place: Place, stack: &ItemStack| {
            stack.is_empty()
                || Self::room(screen_handler, place, stack, ItemStack::EMPTY) >= stack.item_count
        };
        if !self.can_take(screen_handler, first_place)
            || !self.can_take(screen_handler, second_place)
            || !fits(first_place, &second_stack)
            || !fits(second_place, &first_stack)
        {
            return false;
        }
        let from_first = self.take(screen_handler, first_place, &first_stack, u8::MAX);
        let from_second = self.take(screen_handler, second_place, &second_stack, u8::MAX);
        self.put(screen_handler, first_place, from_second);
        self.put(screen_handler, second_place, from_first);
        self.record(screen_handler, first, first_place);
        self.record(screen_handler, second, second_place);
        true
    }

    /// Takes `count` items out of a slot for a drop, or to destroy them. `None`, without a change,
    /// when the request is not valid.
    pub(super) fn remove(
        &mut self,
        screen_handler: &mut dyn ScreenHandler,
        count: u8,
        source: &ItemStackRequestSlotInfo,
        can_craft: bool,
    ) -> Option<ItemStack> {
        if !can_craft && matches!(self.place(screen_handler, source), Some(Place::Result(_))) {
            return None;
        }
        let (place, stack) = self.source(screen_handler, source, |_, _| count > 0)?;
        let removed = self.take(screen_handler, place, &stack, count);
        self.record(screen_handler, source, place);
        Some(removed)
    }
}
