//! The Wasm conversions of the `NeoForge` 26.3 item, enchantment and brewing events.
//!
//! The events are `ItemAttributeModifierEvent`, `ItemStackedOnOtherEvent`,
//! `GetEnchantmentLevelEvent`, `EnchantedBlockLootEvent`, `EnchantedEntityLootEvent` and
//! `PlayerBrewedPotionEvent`.
//!
//! A blocking handler writes back only the settable fields; the other fields keep the native
//! values, as `NeoForge` has no setter for them.

use std::borrow::Cow;

use crate::state::PluginHostState;
use pumpkin_core::plugin::{
    enchantment::{EnchantedBlockLootEvent, EnchantedEntityLootEvent, GetEnchantmentLevelEvent},
    inventory::{
        ClickAction, ItemAttributeModifierEvent, ItemStackedOnOtherEvent, PlayerBrewedPotionEvent,
    },
};
use pumpkin_data::data_component_impl::Modifier;

use crate::{
    events::{
        CleanupEvent, ToFromWasmEvent,
        neoforge_living::{discard_damage_source, to_wasm_damage_source},
        neoforge_support::{
            add, add_item_stack, discard, from_wit_attribute, from_wit_enchantment,
            from_wit_item_operation, take_item_stack, to_data_slot, to_wasm_block_position,
            to_wit_attribute, to_wit_enchantment, to_wit_item_operation, to_wit_slot,
        },
    },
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

/// `None` for a modifier of a mod attribute, which a plugin cannot name.
fn to_wit_modifier(modifier: &Modifier) -> Option<WitItemAttributeModifier> {
    Some(WitItemAttributeModifier {
        attribute: to_wit_attribute(modifier.r#type)?,
        modifier: WitAttributeModifier {
            id: modifier.id.to_string(),
            amount: modifier.amount,
            operation: to_wit_item_operation(modifier.operation),
        },
        slot: to_wit_slot(&modifier.slot),
    })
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

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<ItemAttributeModifierEventData> {
        Ok(ItemAttributeModifierEventData {
            item: add_item_stack(state, &self.item_stack)?,
            default_modifiers: self
                .default_modifiers
                .iter()
                .filter_map(to_wit_modifier)
                .collect(),
            modifiers: self.modifiers.iter().filter_map(to_wit_modifier).collect(),
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: ItemAttributeModifierEventData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        discard(state, &data.item);
        // The handler did not get the modifiers of mod attributes, so they stay.
        self.modifiers
            .retain(|modifier| to_wit_attribute(modifier.r#type).is_none());
        let returned = data
            .modifiers
            .into_iter()
            .map(|modifier| from_wit_modifier(modifier, &self.default_modifiers));
        self.modifiers.splice(..0, returned);

        Ok(())
    }
}

impl ToFromWasmEvent for ItemStackedOnOtherEvent {
    type Wit = ItemStackedOnOtherEventData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<ItemStackedOnOtherEventData> {
        Ok(ItemStackedOnOtherEventData {
            player: add(state, self.player.clone())?,
            carried_item: add_item_stack(state, &self.carried_item)?,
            stacked_on_item: add_item_stack(state, &self.stacked_on_item)?,
            slot: u32::try_from(self.slot).unwrap_or(u32::MAX),
            click_action: match self.click_action {
                ClickAction::Primary => WitClickAction::Primary,
                ClickAction::Secondary => WitClickAction::Secondary,
            },
            cancelled: self.cancelled,
            cancellation_result: self.cancellation_result,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: ItemStackedOnOtherEventData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        discard(state, &data.player);
        if let Some(carried) = take_item_stack(state, data.carried_item) {
            self.carried_item = carried;
        }
        if let Some(stacked_on) = take_item_stack(state, data.stacked_on_item) {
            self.stacked_on_item = stacked_on;
        }
        self.cancelled = data.cancelled;
        self.cancellation_result = data.cancellation_result;

        Ok(())
    }
}

impl ToFromWasmEvent for GetEnchantmentLevelEvent {
    type Wit = GetEnchantmentLevelEventData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<GetEnchantmentLevelEventData> {
        Ok(GetEnchantmentLevelEventData {
            item: add_item_stack(state, &self.stack)?,
            enchantments: self
                .enchantments
                .iter()
                .map(|(enchantment, level)| EnchantmentValue {
                    enchantment: to_wit_enchantment(enchantment),
                    level: u32::try_from(*level).unwrap_or(0),
                })
                .collect(),
            target_enchant: self.target_enchant.map(to_wit_enchantment),
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: GetEnchantmentLevelEventData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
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

        Ok(())
    }
}

impl ToFromWasmEvent for EnchantedBlockLootEvent {
    type Wit = EnchantedBlockLootEventData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<EnchantedBlockLootEventData> {
        Ok(EnchantedBlockLootEventData {
            target_world: add(state, self.world.clone())?,
            block_pos: to_wasm_block_position(self.pos),
            state_id: self.state.id.as_u16(),
            tool: add_item_stack(state, &self.tool)?,
            enchantment: to_wit_enchantment(self.enchantment),
            enchantment_level: self.enchantment_level,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: EnchantedBlockLootEventData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);
        if data.enchantment_level >= 0 {
            self.enchantment_level = data.enchantment_level;
        }

        Ok(())
    }
}

impl ToFromWasmEvent for EnchantedEntityLootEvent {
    type Wit = EnchantedEntityLootEventData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<EnchantedEntityLootEventData> {
        Ok(EnchantedEntityLootEventData {
            entity: add(state, self.entity.clone())?,
            damage_source: to_wasm_damage_source(state, &self.damage_source)?,
            enchantment: to_wit_enchantment(self.enchantment),
            enchantment_level: self.enchantment_level,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: EnchantedEntityLootEventData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);
        if data.enchantment_level >= 0 {
            self.enchantment_level = data.enchantment_level;
        }

        Ok(())
    }
}

impl ToFromWasmEvent for PlayerBrewedPotionEvent {
    type Wit = PlayerBrewedPotionEventData;

    fn to_wasm_event(
        &self,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<PlayerBrewedPotionEventData> {
        Ok(PlayerBrewedPotionEventData {
            player: add(state, self.player.clone())?,
            stack: add_item_stack(state, &self.stack)?,
        })
    }

    fn apply_wasm_event(
        &mut self,
        data: PlayerBrewedPotionEventData,
        state: &mut PluginHostState,
    ) -> wasmtime::Result<()> {
        data.cleanup_event(state);

        Ok(())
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
