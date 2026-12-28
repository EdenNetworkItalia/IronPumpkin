//! Conversions and macros that the modules of the `NeoForge` events share.

use std::sync::Arc;

use pumpkin_data::{
    Enchantment,
    attributes::Attributes,
    data_component_impl::{EquipmentSlot, Operation},
    enchantment::AttributeModifierSlot,
    game_rules::{GameRule, GameRuleValue},
    item_stack::ItemStack,
};
use pumpkin_util::{
    Hand, PermissionLvl,
    math::{position::BlockPos, vector3::Vector3},
};
use tokio::sync::Mutex;
use wasmtime::component::Resource;

use crate::{
    pumpkin::plugin::{
        attributes::{Attribute as WitAttribute, ModifierOperation as WitModifierOperation},
        common::{BlockPos as WitBlockPos, Hand as WitHand, Position},
        damage_types::DamageType as WitDamageType,
        enchantments::{
            AttributeModifierSlot as WitAttributeModifierSlot, Enchantment as WitEnchantment,
        },
        game_rules::{GameRule as WitGameRule, GameRuleValue as WitGameRuleValue},
        item_stack::ItemStack as WitItemStack,
        permission::PermissionLevel as WitPermissionLevel,
        sounds::SoundCategory as WitSoundCategory,
        world::{BlockDirection as WitBlockDirection, EquipmentSlot as WitEquipmentSlot},
    },
    state::{FromResource, PluginHostState},
};

/// Implements [`ToFromWasmEvent`] for a `NeoForge` event: `to` builds the record, `apply` writes the
/// settable fields of the returned record back. The record's resources are released first.
macro_rules! neoforge_event {
    ($event:ty, $wit:ty, |$this:ident, $state:ident| $to:expr, |$target:ident, $data:ident| $apply:block) => {
        impl $crate::events::ToFromWasmEvent for $event {
            type Wit = $wit;

            fn to_wasm_event(
                &self,
                $state: &mut $crate::state::PluginHostState,
            ) -> wasmtime::Result<$wit> {
                let $this = self;
                Ok($to)
            }

            #[allow(unused_variables)]
            fn apply_wasm_event(
                &mut self,
                $data: $wit,
                state: &mut $crate::state::PluginHostState,
            ) -> wasmtime::Result<()> {
                $crate::events::CleanupEvent::cleanup_event(&$data, state);
                let $target = self;
                $apply
                Ok(())
            }
        }
    };
}

/// Implements [`CleanupEvent`] for a `NeoForge` record: each listed field holds host resources (a
/// resource, an `Option` or a `Vec` of them) and is discarded.
macro_rules! neoforge_cleanup {
    ($record:ty { $($field:ident),* $(,)? }) => {
        impl $crate::events::CleanupEvent for $record {
            #[allow(unused_variables)]
            fn cleanup_event(&self, state: &mut $crate::state::PluginHostState) {
                $($crate::events::CleanupEvent::cleanup_event(&self.$field, state);)*
            }
        }
    };
}

pub(super) fn add<T: FromResource>(
    state: &mut PluginHostState,
    item: T::Internal,
) -> wasmtime::Result<Resource<T>> {
    Ok(state.add(item)?)
}

pub(super) fn add_item_stack(
    state: &mut PluginHostState,
    item: &ItemStack,
) -> wasmtime::Result<Resource<WitItemStack>> {
    add(state, Arc::new(Mutex::new(item.clone())))
}

/// The stack of an item-stack resource that the guest hands back, its own or a new one.
pub(super) fn take_item_stack(
    state: &mut PluginHostState,
    res: Resource<WitItemStack>,
) -> Option<ItemStack> {
    let stack = state.take(res).ok()?;
    stack.try_lock().ok().map(|stack| stack.clone())
}

pub(super) fn discard<T: FromResource>(state: &mut PluginHostState, res: &Resource<T>) {
    super::CleanupEvent::cleanup_event(res, state);
}

pub(super) const fn to_wasm_position(position: Vector3<f64>) -> Position {
    (position.x, position.y, position.z)
}

pub(super) const fn from_wasm_position(position: Position) -> Vector3<f64> {
    Vector3::new(position.0, position.1, position.2)
}

pub(super) fn to_wasm_block_position(position: BlockPos) -> WitBlockPos {
    position.into()
}

pub(super) fn from_wasm_block_position(position: WitBlockPos) -> BlockPos {
    position.into()
}

pub(super) fn to_wasm_hand(hand: Hand) -> WitHand {
    hand.into()
}

pub(super) fn to_wit_block_direction(direction: pumpkin_data::BlockDirection) -> WitBlockDirection {
    direction.into()
}

pub(super) fn to_wit_damage_type(damage_type: &pumpkin_data::damage::DamageType) -> WitDamageType {
    (*damage_type).into()
}

pub(super) fn to_wit_enchantment(enchantment: &'static Enchantment) -> WitEnchantment {
    enchantment.into()
}

pub(super) fn from_wit_enchantment(enchantment: WitEnchantment) -> &'static Enchantment {
    enchantment.into()
}

pub(super) fn to_wit_attribute(attribute: &'static Attributes) -> WitAttribute {
    attribute.into()
}

pub(super) fn from_wit_attribute(attribute: WitAttribute) -> &'static Attributes {
    attribute.into()
}

pub(super) fn to_wit_slot(slot: &AttributeModifierSlot) -> WitAttributeModifierSlot {
    slot.clone().into()
}

pub(super) fn to_data_slot(slot: WitAttributeModifierSlot) -> AttributeModifierSlot {
    slot.into()
}

pub(super) fn to_wit_sound_category(
    category: pumpkin_data::sound::SoundCategory,
) -> WitSoundCategory {
    category.into()
}

pub(super) fn from_wit_sound_category(
    category: WitSoundCategory,
) -> pumpkin_data::sound::SoundCategory {
    category.into()
}

pub(super) fn to_wit_game_rule(rule: &GameRule) -> WitGameRule {
    // SAFETY: the WIT enum and `GameRule` have the same variant order, see `world.rs`.
    unsafe { std::mem::transmute(rule.clone()) }
}

pub(super) fn to_wit_game_rule_value(value: &GameRuleValue<i64, bool>) -> WitGameRuleValue {
    match *value {
        GameRuleValue::Int(value) => GameRuleValue::Int(value),
        GameRuleValue::Bool(value) => GameRuleValue::Bool(value),
    }
    .into()
}

pub(super) const fn from_wit_item_operation(op: WitModifierOperation) -> Operation {
    match op {
        WitModifierOperation::Add => Operation::AddValue,
        WitModifierOperation::MultiplyBase => Operation::AddMultipliedBase,
        WitModifierOperation::MultiplyTotal => Operation::AddMultipliedTotal,
    }
}

pub(super) const fn to_wit_item_operation(op: Operation) -> WitModifierOperation {
    match op {
        Operation::AddValue => WitModifierOperation::Add,
        Operation::AddMultipliedBase => WitModifierOperation::MultiplyBase,
        Operation::AddMultipliedTotal => WitModifierOperation::MultiplyTotal,
    }
}

pub(super) const fn to_wit_equipment_slot(slot: &EquipmentSlot) -> WitEquipmentSlot {
    match slot {
        EquipmentSlot::MainHand(_) => WitEquipmentSlot::MainHand,
        EquipmentSlot::OffHand(_) => WitEquipmentSlot::OffHand,
        EquipmentSlot::Feet(_) => WitEquipmentSlot::Feet,
        EquipmentSlot::Legs(_) => WitEquipmentSlot::Legs,
        EquipmentSlot::Chest(_) => WitEquipmentSlot::Chest,
        EquipmentSlot::Head(_) => WitEquipmentSlot::Head,
        EquipmentSlot::Body(_) => WitEquipmentSlot::Body,
        EquipmentSlot::Saddle(_) => WitEquipmentSlot::Saddle,
    }
}

pub(super) const fn to_wit_permission_level(level: PermissionLvl) -> WitPermissionLevel {
    match level {
        PermissionLvl::Zero => WitPermissionLevel::Zero,
        PermissionLvl::One => WitPermissionLevel::One,
        PermissionLvl::Two => WitPermissionLevel::Two,
        PermissionLvl::Three => WitPermissionLevel::Three,
        PermissionLvl::Four => WitPermissionLevel::Four,
    }
}
