//! The v0.2 conversions of the `NeoForge` 26.3 item, enchantment and brewing events.
//!
//! The events are `ItemAttributeModifierEvent`, `ItemStackedOnOtherEvent`,
//! `GetEnchantmentLevelEvent`, `EnchantedBlockLootEvent`, `EnchantedEntityLootEvent` and
//! `PlayerBrewedPotionEvent`.
//!
//! A blocking handler writes back only the settable fields; the other fields keep the native
//! values, as `NeoForge` has no setter for them.

use std::borrow::Cow;

use pumpkin_core::plugin::{
    enchantment::{EnchantedBlockLootEvent, EnchantedEntityLootEvent, GetEnchantmentLevelEvent},
    inventory::{
        ClickAction, ItemAttributeModifierEvent, ItemStackedOnOtherEvent, PlayerBrewedPotionEvent,
    },
};
use pumpkin_data::data_component_impl::Modifier;
use pumpkin_wasm_host_common::state::PluginHostState;

use crate::{
    enchantment::{to_data_slot, to_wit_slot},
    events::{
        CleanupEvent, ToFromWasmEvent,
        neoforge::{add, add_item_stack, discard, take_item_stack},
        neoforge_living::{discard_damage_source, to_wasm_damage_source},
        to_wasm_block_position,
    },
    item_stack::{
        from_wit_enchantment, from_wit_item_operation, to_wit_attribute, to_wit_enchantment,
        to_wit_item_operation,
    },
    living_entity::from_wit_attribute,
    pumpkin::plugin::{
        attributes::AttributeModifier as WitAttributeModifier,
        item_stack::{EnchantmentValue, ItemAttributeModifier as WitItemAttributeModifier},
        neoforge_events::{
            ClickAction as WitClickAction, EnchantedBlockLootEventData,
            EnchantedEntityLootEventData, GetEnchantmentLevelEventData,
            ItemAttributeModifierEventData, ItemStackedOnOtherEventData,
            PlayerBrewedPotionEventData,
        },
    },
};

fn to_wit_modifier(modifier: &Modifier) -> WitItemAttributeModifier {
    WitItemAttributeModifier {
        attribute: to_wit_attribute(modifier.r#type),
        modifier: WitAttributeModifier {
            id: modifier.id.to_string(),
            amount: modifier.amount,
            operation: to_wit_item_operation(modifier.operation),
        },
        slot: to_wit_slot(&modifier.slot),
    }
}

/// The modifier that a handler returned. It keeps the display of the default modifier with the
/// same attribute and id.
fn from_wit_modifier(modifier: WitItemAttributeModifier, defaults: &[Modifier]) -> Modifier {
    let attribute = from_wit_attribute(modifier.attribute);
    let display = defaults
        .iter()
        .find(|default| default.r#type == attribute && default.id == modifier.modifier.id)
        .map(|default| default.display.clone())
        .unwrap_or_default();
    Modifier {
        r#type: attribute,
        id: Cow::Owned(modifier.modifier.id),
        amount: modifier.modifier.amount,
        operation: from_wit_item_operation(modifier.modifier.operation),
        slot: to_data_slot(modifier.slot),
        display,
    }
}

impl ToFromWasmEvent for ItemAttributeModifierEvent {
    type Wit = ItemAttributeModifierEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> ItemAttributeModifierEventData {
        ItemAttributeModifierEventData {
            item: add_item_stack(state, &self.item_stack),
            default_modifiers: self.default_modifiers.iter().map(to_wit_modifier).collect(),
            modifiers: self.modifiers.iter().map(to_wit_modifier).collect(),
        }
    }

    fn apply_wasm_event(
        &mut self,
        data: ItemAttributeModifierEventData,
        state: &mut PluginHostState,
    ) {
        discard(state, &data.item);
        self.modifiers = data
            .modifiers
            .into_iter()
            .map(|modifier| from_wit_modifier(modifier, &self.default_modifiers))
            .collect();
    }

    fn from_wasm_event(
        _data: ItemAttributeModifierEventData,
        _state: &mut PluginHostState,
    ) -> Self {
        panic!("Cannot construct ItemAttributeModifierEvent from WASM")
    }
}

impl ToFromWasmEvent for ItemStackedOnOtherEvent {
    type Wit = ItemStackedOnOtherEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> ItemStackedOnOtherEventData {
        ItemStackedOnOtherEventData {
            player: add(state, self.player.clone()),
            carried_item: add_item_stack(state, &self.carried_item),
            stacked_on_item: add_item_stack(state, &self.stacked_on_item),
            slot: u32::try_from(self.slot).unwrap_or(u32::MAX),
            click_action: match self.click_action {
                ClickAction::Primary => WitClickAction::Primary,
                ClickAction::Secondary => WitClickAction::Secondary,
            },
            cancelled: self.cancelled,
            cancellation_result: self.cancellation_result,
        }
    }

    fn apply_wasm_event(&mut self, data: ItemStackedOnOtherEventData, state: &mut PluginHostState) {
        discard(state, &data.player);
        if let Some(carried) = take_item_stack(state, data.carried_item) {
            self.carried_item = carried;
        }
        if let Some(stacked_on) = take_item_stack(state, data.stacked_on_item) {
            self.stacked_on_item = stacked_on;
        }
        self.cancelled = data.cancelled;
        self.cancellation_result = data.cancellation_result;
    }

    fn from_wasm_event(_data: ItemStackedOnOtherEventData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct ItemStackedOnOtherEvent from WASM")
    }
}

impl ToFromWasmEvent for GetEnchantmentLevelEvent {
    type Wit = GetEnchantmentLevelEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> GetEnchantmentLevelEventData {
        GetEnchantmentLevelEventData {
            item: add_item_stack(state, &self.stack),
            enchantments: self
                .enchantments
                .iter()
                .map(|(enchantment, level)| EnchantmentValue {
                    enchantment: to_wit_enchantment(enchantment),
                    level: u32::try_from(*level).unwrap_or(0),
                })
                .collect(),
            target_enchant: self.target_enchant.map(to_wit_enchantment),
        }
    }

    fn apply_wasm_event(
        &mut self,
        data: GetEnchantmentLevelEventData,
        state: &mut PluginHostState,
    ) {
        data.cleanup_event(state);
        self.enchantments = data
            .enchantments
            .into_iter()
            .map(|value| {
                (
                    from_wit_enchantment(value.enchantment),
                    i32::try_from(value.level).unwrap_or(i32::MAX),
                )
            })
            .collect();
    }

    fn from_wasm_event(_data: GetEnchantmentLevelEventData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct GetEnchantmentLevelEvent from WASM")
    }
}

impl ToFromWasmEvent for EnchantedBlockLootEvent {
    type Wit = EnchantedBlockLootEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> EnchantedBlockLootEventData {
        EnchantedBlockLootEventData {
            target_world: add(state, self.world.clone()),
            block_pos: to_wasm_block_position(self.pos),
            state_id: self.state.id.as_u16(),
            tool: add_item_stack(state, &self.tool),
            enchantment: to_wit_enchantment(self.enchantment),
            enchantment_level: self.enchantment_level,
        }
    }

    fn apply_wasm_event(&mut self, data: EnchantedBlockLootEventData, state: &mut PluginHostState) {
        data.cleanup_event(state);
        if data.enchantment_level >= 0 {
            self.enchantment_level = data.enchantment_level;
        }
    }

    fn from_wasm_event(_data: EnchantedBlockLootEventData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct EnchantedBlockLootEvent from WASM")
    }
}

impl ToFromWasmEvent for EnchantedEntityLootEvent {
    type Wit = EnchantedEntityLootEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> EnchantedEntityLootEventData {
        EnchantedEntityLootEventData {
            entity: add(state, self.entity.clone()),
            damage_source: to_wasm_damage_source(state, &self.damage_source),
            enchantment: to_wit_enchantment(self.enchantment),
            enchantment_level: self.enchantment_level,
        }
    }

    fn apply_wasm_event(
        &mut self,
        data: EnchantedEntityLootEventData,
        state: &mut PluginHostState,
    ) {
        data.cleanup_event(state);
        if data.enchantment_level >= 0 {
            self.enchantment_level = data.enchantment_level;
        }
    }

    fn from_wasm_event(_data: EnchantedEntityLootEventData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct EnchantedEntityLootEvent from WASM")
    }
}

impl ToFromWasmEvent for PlayerBrewedPotionEvent {
    type Wit = PlayerBrewedPotionEventData;

    fn to_wasm_event(&self, state: &mut PluginHostState) -> PlayerBrewedPotionEventData {
        PlayerBrewedPotionEventData {
            player: add(state, self.player.clone()),
            stack: add_item_stack(state, &self.stack),
        }
    }

    fn apply_wasm_event(&mut self, data: PlayerBrewedPotionEventData, state: &mut PluginHostState) {
        data.cleanup_event(state);
    }

    fn from_wasm_event(_data: PlayerBrewedPotionEventData, _state: &mut PluginHostState) -> Self {
        panic!("Cannot construct PlayerBrewedPotionEvent from WASM")
    }
}

neoforge_cleanup!(ItemAttributeModifierEventData { item });
neoforge_cleanup!(ItemStackedOnOtherEventData {
    player,
    carried_item,
    stacked_on_item
});
neoforge_cleanup!(GetEnchantmentLevelEventData { item });
neoforge_cleanup!(EnchantedBlockLootEventData { target_world, tool });
neoforge_cleanup!(PlayerBrewedPotionEventData { player, stack });

impl CleanupEvent for EnchantedEntityLootEventData {
    fn cleanup_event(&self, state: &mut PluginHostState) {
        discard(state, &self.entity);
        discard_damage_source(state, &self.damage_source);
    }
}
