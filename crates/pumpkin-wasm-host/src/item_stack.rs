use super::{AccessorExt, run_blocking};
use crate::pumpkin::plugin::item_stack::HostItemStackWithStore;

use crate::pumpkin::plugin::attributes::{
    Attribute as WitAttribute, AttributeModifier as WitAttributeModifier,
    ModifierOperation as WitModifierOperation,
};
use crate::pumpkin::plugin::data_components::DataComponent as WitDataComponent;
use crate::pumpkin::plugin::enchantments::Enchantment as WitEnchantment;
use crate::pumpkin::plugin::item_stack::{
    CustomEnchantmentValue as WitCustomEnchantmentValue,
    DataComponentValue as WitDataComponentValue, EnchantmentValue as WitEnchantmentValue,
    Host as ItemStackInterfaceHost, HostItemStack,
    ItemAttributeModifier as WitItemAttributeModifier, ItemStack as ItemStackHandle,
};
use crate::pumpkin::plugin::text::TextComponent as WitTextComponent;
use crate::state::PluginHostState;
use std::sync::Arc;
use tokio::sync::Mutex;
use wasmtime::component::{Accessor, HasSelf, Resource};

use super::common::{WitNbtTree, from_wit_nbt_tree, to_wit_nbt_tree};
use pumpkin_data::Enchantment;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::combat::{Modifier, Operation};
use pumpkin_data::data_component_impl::{
    AttributeModifiersImpl, CustomNameImpl, EnchantmentsImpl, LoreImpl, MAX_ENCHANTMENT_LEVEL,
};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_protocol::codec::data_component::{deserialize, serialize};
use std::borrow::Cow;

pub(crate) fn to_wit_data_component(id: DataComponent) -> WitDataComponent {
    // SAFETY: WIT enum is generated in the same order as the internal enum
    unsafe { std::mem::transmute(id as u8) }
}

pub(crate) fn from_wit_data_component(id: WitDataComponent) -> DataComponent {
    // SAFETY: WIT enum is generated in the same order as the internal enum
    unsafe { std::mem::transmute(id as u8) }
}

pub(crate) fn to_wit_enchantment(id: &Enchantment) -> WitEnchantment {
    // SAFETY: WIT enum is generated in the same order as the internal enum
    unsafe { std::mem::transmute(id.id) }
}

pub(crate) fn from_wit_enchantment(id: WitEnchantment) -> &'static Enchantment {
    // Safety: WIT enum is generated in the same order as the internal enum
    Enchantment::from_id(id as u8).expect("valid enchantment ID")
}

#[must_use]
pub fn to_wit_attribute(attr: &Attributes) -> WitAttribute {
    // SAFETY: WIT enum is generated in the same order as the internal ID
    unsafe { std::mem::transmute(attr.id) }
}

#[must_use]
pub const fn from_wit_item_operation(op: WitModifierOperation) -> Operation {
    match op {
        WitModifierOperation::Add => Operation::AddValue,
        WitModifierOperation::MultiplyBase => Operation::AddMultipliedBase,
        WitModifierOperation::MultiplyTotal => Operation::AddMultipliedTotal,
    }
}

#[must_use]
pub const fn to_wit_item_operation(op: Operation) -> WitModifierOperation {
    match op {
        Operation::AddValue => WitModifierOperation::Add,
        Operation::AddMultipliedBase => WitModifierOperation::MultiplyBase,
        Operation::AddMultipliedTotal => WitModifierOperation::MultiplyTotal,
    }
}

impl ItemStackInterfaceHost for PluginHostState {
    fn is_item_in_tag(&mut self, item_name: String, tag: String) -> wasmtime::Result<bool> {
        use pumpkin_data::tag::Taggable;
        let key = item_name.strip_prefix("minecraft:").unwrap_or(&item_name);
        let Some(item) = pumpkin_data::item::Item::from_registry_key(key) else {
            return Ok(false);
        };
        Ok(item.is_tagged_with(&tag).unwrap_or(false))
    }

    fn get_items_in_tag(&mut self, tag: String) -> wasmtime::Result<Vec<String>> {
        use pumpkin_data::tag::Taggable;
        Ok(pumpkin_data::item::Item::get_tag_values(&tag)
            .map(|vals| vals.iter().map(|s| (*s).to_string()).collect())
            .unwrap_or_default())
    }

    fn get_item_tags(&mut self, item_name: String) -> wasmtime::Result<Vec<String>> {
        let key = item_name.strip_prefix("minecraft:").unwrap_or(&item_name);
        let Some(item) = pumpkin_data::item::Item::from_registry_key(key) else {
            return Ok(Vec::new());
        };
        let item_id = item.id;
        Ok(
            pumpkin_data::tag::get_latest_map(pumpkin_data::tag::RegistryKey::Item)
                .entries()
                .filter(|(_, tag)| tag.1.contains(&item_id))
                .map(|(name, _)| (*name).to_string())
                .collect(),
        )
    }
}

impl HostItemStack for PluginHostState {
    fn new(
        &mut self,
        registry_key: String,
        count: u8,
    ) -> wasmtime::Result<Resource<ItemStackHandle>> {
        let item = pumpkin_data::item::Item::from_registry_key(
            registry_key
                .strip_prefix("minecraft:")
                .unwrap_or(&registry_key),
        )
        .unwrap_or(&pumpkin_data::item::Item::AIR);
        let stack = pumpkin_data::item_stack::ItemStack::new(count, item);
        self.add(Arc::new(Mutex::new(stack)))
    }

    fn from_nbt(
        &mut self,
        nbt_data: WitNbtTree,
    ) -> wasmtime::Result<Option<Resource<ItemStackHandle>>> {
        let Ok(NbtTag::Compound(compound)) = from_wit_nbt_tree(&nbt_data) else {
            return Ok(None);
        };
        let Some(stack) = pumpkin_data::item_stack::ItemStack::read_item_stack(&compound) else {
            return Ok(None);
        };
        Ok(Some(self.add(Arc::new(Mutex::new(stack)))?))
    }

    fn drop(&mut self, rep: Resource<ItemStackHandle>) -> wasmtime::Result<()> {
        self.drop(rep)
    }
}

impl HostItemStackWithStore<PluginHostState> for HasSelf<PluginHostState> {
    async fn get_registry_key(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<String> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack.item.registry_key.to_string())
    }

    async fn get_count(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<u8> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack.item_count)
    }

    async fn set_count(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        count: u8,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        stack.item_count = count;
        Ok(())
    }

    async fn get_max_count(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<u8> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack.get_max_stack_size())
    }

    async fn clone(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<Resource<ItemStackHandle>> {
        let cloned = accessor.get_res(&res)?.lock().await.clone();
        accessor.add_res(Arc::new(Mutex::new(cloned)))
    }

    async fn with_count(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        count: u8,
    ) -> wasmtime::Result<Resource<ItemStackHandle>> {
        let cloned = accessor.get_res(&res)?.lock().await.copy_with_count(count);
        accessor.add_res(Arc::new(Mutex::new(cloned)))
    }

    async fn is_similar(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        other: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<bool> {
        let other_stack = accessor.take_res(other)?.lock().await.clone();
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack.are_items_and_components_equal(&other_stack))
    }

    async fn get_damage(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<i32> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack.get_damage())
    }

    async fn set_damage(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        damage: i32,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        stack.set_damage(damage);
        Ok(())
    }

    async fn damage_item(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        amount: i32,
    ) -> wasmtime::Result<bool> {
        let stack = accessor.get_res(&res)?;
        // The stack stays unlocked while the damage runs, so a handler can read it. The write-back
        // overwrites a change that a handler made to this stack in the meantime.
        let mut copy = stack.lock().await.clone();
        // The unbreaking read of `damage_item` fires `GetEnchantmentLevelEvent`: a handler of
        // this plugin must run while this call waits, and may read the stack.
        let (result, copy) = run_blocking(accessor, move || {
            let result = copy.damage_item(amount);
            (result, copy)
        })
        .await?;
        *stack.lock().await = copy;
        Ok(result == pumpkin_data::item_stack::DamageResult::Broken)
    }

    async fn get_max_damage(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<i32> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack.get_max_damage().unwrap_or(0))
    }

    async fn is_damageable(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<bool> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack.is_damageable())
    }

    async fn is_unbreakable(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<bool> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack.is_unbreakable())
    }

    async fn set_unbreakable(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        unbreakable: bool,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        if unbreakable {
            stack.set_data_component(pumpkin_data::data_component_impl::UnbreakableImpl);
        } else {
            stack.remove_data_component(pumpkin_data::data_component::DataComponent::Unbreakable);
        }
        Ok(())
    }

    async fn has_tag(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        tag: String,
    ) -> wasmtime::Result<bool> {
        use pumpkin_data::tag::Taggable;
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack.item.is_tagged_with(&tag).unwrap_or(false))
    }

    async fn get_tags(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<Vec<String>> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        let item_id = stack.item.id;
        Ok(
            pumpkin_data::tag::get_latest_map(pumpkin_data::tag::RegistryKey::Item)
                .entries()
                .filter(|(_, tag)| tag.1.contains(&item_id))
                .map(|(name, _)| (*name).to_string())
                .collect(),
        )
    }

    async fn is_correct_for_drops(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        block_name: String,
    ) -> wasmtime::Result<bool> {
        let Some(block) = pumpkin_data::Block::from_name(&block_name) else {
            return Ok(false);
        };
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack.is_correct_for_drops(block))
    }

    async fn get_mining_speed(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        block_name: String,
    ) -> wasmtime::Result<f32> {
        let Some(block) = pumpkin_data::Block::from_name(&block_name) else {
            return Ok(1.0);
        };
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack.get_speed(block))
    }

    async fn get_repair_cost(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<i32> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack.get_repair_cost())
    }

    async fn set_repair_cost(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        cost: i32,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        stack.set_repair_cost(cost);
        Ok(())
    }

    async fn get_item_model(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<Option<String>> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack
            .get_data_component::<pumpkin_data::data_component_impl::ItemModelImpl>()
            .map(|m| m.id.to_string()))
    }

    async fn set_item_model(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        model: Option<String>,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        if let Some(model) = model {
            stack.set_data_component(pumpkin_data::data_component_impl::ItemModelImpl {
                id: model.into(),
            });
        } else {
            stack.remove_data_component(pumpkin_data::data_component::DataComponent::ItemModel);
        }
        Ok(())
    }

    async fn get_enchantment_glint_override(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<Option<bool>> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack
            .get_data_component::<pumpkin_data::data_component_impl::EnchantmentGlintOverrideImpl>()
            .map(|g| g.glint))
    }

    async fn set_enchantment_glint_override(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        glint: Option<bool>,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        if let Some(glint) = glint {
            stack.set_data_component(
                pumpkin_data::data_component_impl::EnchantmentGlintOverrideImpl { glint },
            );
        } else {
            stack.remove_data_component(
                pumpkin_data::data_component::DataComponent::EnchantmentGlintOverride,
            );
        }
        Ok(())
    }

    async fn get_enchantments(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<Vec<WitEnchantmentValue>> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        let mut enchantments = Vec::new();
        if let Some((_, Some(data))) = stack
            .patch
            .iter()
            .find(|(id, _)| *id == DataComponent::Enchantments)
            && let Some(enc_impl) = data.as_any().downcast_ref::<EnchantmentsImpl>()
        {
            for (enc, level) in enc_impl.enchantment.iter() {
                enchantments.push(WitEnchantmentValue {
                    enchantment: to_wit_enchantment(enc),
                    level: *level as u32,
                });
            }
        }
        Ok(enchantments)
    }

    async fn add_enchantment(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        enchantment: WitEnchantment,
        level: u32,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        let enc = from_wit_enchantment(enchantment);

        let mut current_encs = if let Some((_, Some(data))) = stack
            .patch
            .iter()
            .find(|(id, _)| *id == DataComponent::Enchantments)
        {
            data.as_any()
                .downcast_ref::<EnchantmentsImpl>()
                .map(|e| e.enchantment.clone().into_owned())
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        current_encs.retain(|(e, _)| e.id != enc.id);
        if level > 0 {
            current_encs.push((enc, level.min(MAX_ENCHANTMENT_LEVEL as u32) as i32));
        }

        stack.change_data_component(EnchantmentsImpl {
            enchantment: Cow::from(current_encs),
        });
        Ok(())
    }

    async fn remove_enchantment(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        enchantment: WitEnchantment,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        let enc = from_wit_enchantment(enchantment);

        stack.edit_data_component(|data: &mut EnchantmentsImpl| {
            data.enchantment.to_mut().retain(|(e, _)| e.id != enc.id);
        });
        Ok(())
    }

    async fn get_custom_enchantments(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<Vec<WitCustomEnchantmentValue>> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        let mut result = Vec::new();

        if let Some(compound) = stack.custom_data_compound()
            && let Some(pumpkin_encs) = compound
                .get("pumpkin:enchantments")
                .and_then(NbtTag::extract_compound)
        {
            for (k, v) in &pumpkin_encs.child_tags {
                if let Some(lvl) = v.extract_int() {
                    result.push(WitCustomEnchantmentValue {
                        enchantment_id: k.to_string(),
                        level: (lvl.max(1)) as u32,
                    });
                }
            }
        }

        if let Some((_, Some(data))) = stack
            .patch
            .iter()
            .find(|(id, _)| *id == DataComponent::Enchantments)
            && let Some(enc_impl) = data.as_any().downcast_ref::<EnchantmentsImpl>()
        {
            for (enc, level) in enc_impl.enchantment.iter() {
                if !result.iter().any(|e| e.enchantment_id == enc.name) {
                    result.push(WitCustomEnchantmentValue {
                        enchantment_id: enc.name.to_string(),
                        level: (*level).max(1) as u32,
                    });
                }
            }
        }

        Ok(result)
    }

    async fn add_custom_enchantment(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        enchantment_id: String,
        level: u32,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;

        if level == 0 {
            stack.remove_custom_data("pumpkin:enchantments", &enchantment_id);
        } else {
            stack.set_custom_data(
                "pumpkin:enchantments",
                &enchantment_id,
                NbtTag::Int(level as i32),
            );
        }

        if let Some(vanilla) = super::enchantment::find_vanilla_enchantment(&enchantment_id) {
            let mut current_encs = if let Some((_, Some(data))) = stack
                .patch
                .iter()
                .find(|(id, _)| *id == DataComponent::Enchantments)
            {
                data.as_any()
                    .downcast_ref::<EnchantmentsImpl>()
                    .map(|e| e.enchantment.clone().into_owned())
                    .unwrap_or_default()
            } else {
                Vec::new()
            };

            current_encs.retain(|(e, _)| e.id != vanilla.id);
            if level > 0 {
                current_encs.push((vanilla, level.min(MAX_ENCHANTMENT_LEVEL as u32) as i32));
            }

            stack.change_data_component(EnchantmentsImpl {
                enchantment: Cow::from(current_encs),
            });
        }

        Ok(())
    }

    async fn remove_custom_enchantment(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        enchantment_id: String,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;

        stack.remove_custom_data("pumpkin:enchantments", &enchantment_id);

        if let Some(vanilla) = super::enchantment::find_vanilla_enchantment(&enchantment_id) {
            stack.edit_data_component(|data: &mut EnchantmentsImpl| {
                data.enchantment
                    .to_mut()
                    .retain(|(e, _)| e.id != vanilla.id);
            });
        }

        Ok(())
    }

    async fn get_custom_enchantment_level(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        enchantment_id: String,
    ) -> wasmtime::Result<Option<u32>> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;

        if let Some(NbtTag::Int(level)) =
            stack.get_custom_data("pumpkin:enchantments", &enchantment_id)
        {
            return Ok(Some(level.max(1) as u32));
        }

        if let Some(vanilla) = super::enchantment::find_vanilla_enchantment(&enchantment_id)
            && let Some((_, Some(data))) = stack
                .patch
                .iter()
                .find(|(id, _)| *id == DataComponent::Enchantments)
            && let Some(enc_impl) = data.as_any().downcast_ref::<EnchantmentsImpl>()
            && let Some((_, level)) = enc_impl
                .enchantment
                .iter()
                .find(|(e, _)| e.id == vanilla.id)
        {
            return Ok(Some((*level).max(1) as u32));
        }

        Ok(None)
    }

    async fn has_custom_enchantment(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        enchantment_id: String,
    ) -> wasmtime::Result<bool> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;

        if stack.has_custom_data("pumpkin:enchantments", &enchantment_id) {
            return Ok(true);
        }

        if let Some(vanilla) = super::enchantment::find_vanilla_enchantment(&enchantment_id)
            && let Some((_, Some(data))) = stack
                .patch
                .iter()
                .find(|(id, _)| *id == DataComponent::Enchantments)
            && let Some(enc_impl) = data.as_any().downcast_ref::<EnchantmentsImpl>()
        {
            return Ok(enc_impl.enchantment.iter().any(|(e, _)| e.id == vanilla.id));
        }

        Ok(false)
    }

    async fn get_attribute_modifiers(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<Vec<WitItemAttributeModifier>> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        let mut modifiers = Vec::new();
        if let Some(comp) = stack.get_data_component::<AttributeModifiersImpl>() {
            for m in comp.attribute_modifiers.iter() {
                modifiers.push(WitItemAttributeModifier {
                    attribute: to_wit_attribute(m.r#type),
                    modifier: WitAttributeModifier {
                        id: m.id.to_string(),
                        amount: m.amount,
                        operation: to_wit_item_operation(m.operation),
                    },
                    slot: super::enchantment::to_wit_slot(&m.slot),
                });
            }
        }
        Ok(modifiers)
    }

    async fn add_attribute_modifier(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        modifier: WitItemAttributeModifier,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        let attr = super::living_entity::from_wit_attribute(modifier.attribute);
        let slot = super::enchantment::to_data_slot(modifier.slot);
        let op = from_wit_item_operation(modifier.modifier.operation);
        let mod_id = modifier.modifier.id;

        let mut current_mods = stack
            .get_data_component::<AttributeModifiersImpl>()
            .map_or_else(Vec::new, |comp| {
                comp.attribute_modifiers.clone().into_owned()
            });

        current_mods.retain(|m| !(m.r#type == attr && m.id.as_ref() == mod_id && m.slot == slot));
        current_mods.push(Modifier {
            r#type: attr,
            id: Cow::Owned(mod_id),
            amount: modifier.modifier.amount,
            operation: op,
            slot,
            display: pumpkin_data::data_component_impl::ModifierDisplay::Default,
        });

        stack.change_data_component(AttributeModifiersImpl {
            attribute_modifiers: Cow::Owned(current_mods),
        });

        Ok(())
    }

    async fn remove_attribute_modifiers(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        attribute: WitAttribute,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        let attr = super::living_entity::from_wit_attribute(attribute);

        stack.edit_data_component(|data: &mut AttributeModifiersImpl| {
            data.attribute_modifiers
                .to_mut()
                .retain(|m| m.r#type != attr);
        });

        Ok(())
    }

    async fn clear_attribute_modifiers(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        stack.reset_data_component(DataComponent::AttributeModifiers);
        Ok(())
    }

    async fn get_lore(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<Vec<Resource<WitTextComponent>>> {
        let stack = accessor.get_res(&res)?;
        let lines = {
            let stack = stack.lock().await;
            stack
                .get_data_component::<LoreImpl>()
                .map_or_else(Vec::new, |lore| lore.lines.clone())
        };

        lines
            .into_iter()
            .map(|line| accessor.add_res(line))
            .collect()
    }

    async fn set_lore(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        lore: Vec<Resource<WitTextComponent>>,
    ) -> wasmtime::Result<()> {
        let lore = lore
            .into_iter()
            .map(|line| accessor.take_res(line))
            .collect::<Result<_, _>>()?;
        let stack = accessor.get_res(&res)?;
        stack.lock().await.set_lore(lore);
        Ok(())
    }

    async fn add_lore(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        line: Resource<WitTextComponent>,
    ) -> wasmtime::Result<()> {
        let line = accessor.take_res(line)?;
        let stack = accessor.get_res(&res)?;
        stack.lock().await.add_lore(line);
        Ok(())
    }

    async fn get_custom_name(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<Option<Resource<WitTextComponent>>> {
        let stack = accessor.get_res(&res)?.clone();
        let stack = stack.lock().await;
        if let Some((_, Some(data))) = stack
            .patch
            .iter()
            .find(|(id, _)| *id == DataComponent::CustomName)
            && let Some(name_impl) = data.as_any().downcast_ref::<CustomNameImpl>()
        {
            return Ok(Some(accessor.add_res(name_impl.name.clone())?));
        }
        Ok(None)
    }

    async fn set_custom_name(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        name: Option<Resource<WitTextComponent>>,
    ) -> wasmtime::Result<()> {
        let name = name.map(|r| accessor.take_res(r)).transpose()?;
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        if let Some(name) = name {
            stack.set_data_component(CustomNameImpl { name });
        } else {
            stack.remove_data_component(DataComponent::CustomName);
        }
        Ok(())
    }

    async fn set_custom_data(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        namespace: String,
        key: String,
        value: WitNbtTree,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        let value = from_wit_nbt_tree(&value).map_err(wasmtime::Error::msg)?;
        stack.set_custom_data(&namespace, &key, value);
        Ok(())
    }

    async fn get_custom_data(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        namespace: String,
        key: String,
    ) -> wasmtime::Result<Option<WitNbtTree>> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack.get_custom_data(&namespace, &key).map(to_wit_nbt_tree))
    }

    async fn remove_custom_data(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        namespace: String,
        key: String,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        stack.remove_custom_data(&namespace, &key);
        Ok(())
    }

    async fn has_custom_data(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        namespace: String,
        key: String,
    ) -> wasmtime::Result<bool> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack.has_custom_data(&namespace, &key))
    }

    async fn get_components(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<Vec<WitDataComponentValue>> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        let mut components = Vec::new();
        for (id, data) in &stack.patch {
            if let Some(data) = data {
                let mut buf = Vec::new();
                if serialize(
                    *id,
                    data.as_ref(),
                    &mut buf,
                    pumpkin_data::dynamic::ContentIds::Display,
                )
                .is_ok()
                {
                    components.push(WitDataComponentValue {
                        component: to_wit_data_component(*id),
                        value: buf,
                    });
                }
            }
        }
        Ok(components)
    }

    async fn set_component(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        component: WitDataComponent,
        value: Vec<u8>,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        let id = from_wit_data_component(component);
        let mut cursor = std::io::Cursor::new(value);

        if let Ok(component_impl) = deserialize(id, &mut cursor) {
            stack.set_data_component_dyn(id, component_impl);
        }
        Ok(())
    }

    async fn remove_component(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        component: WitDataComponent,
    ) -> wasmtime::Result<()> {
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        let id = from_wit_data_component(component);
        stack.remove_data_component(id);
        Ok(())
    }

    async fn to_nbt(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<Result<Option<WitNbtTree>, String>> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        if stack.is_empty() {
            return Ok(Ok(None));
        }
        let Some(compound) = stack.to_nbt() else {
            return Ok(Err(
                "Failed to serialize non-empty item stack to NBT".to_string()
            ));
        };
        Ok(Ok(Some(to_wit_nbt_tree(NbtTag::Compound(compound)))))
    }

    async fn get_raw_custom_data(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
    ) -> wasmtime::Result<Option<WitNbtTree>> {
        let stack = accessor.get_res(&res)?;
        let stack = stack.lock().await;
        Ok(stack
            .get_data_component::<pumpkin_data::data_component_impl::CustomDataImpl>()
            .map(|c| to_wit_nbt_tree(NbtTag::Compound(c.data.clone()))))
    }

    async fn set_raw_custom_data(
        accessor: &Accessor<PluginHostState, Self>,
        res: Resource<ItemStackHandle>,
        nbt_data: WitNbtTree,
    ) -> wasmtime::Result<Result<(), String>> {
        let tag = match from_wit_nbt_tree(&nbt_data) {
            Ok(tag) => tag,
            Err(e) => return Ok(Err(format!("Invalid NBT tree: {e}"))),
        };
        let NbtTag::Compound(compound) = tag else {
            return Ok(Err(
                "Expected a root NBT compound tag for custom data".to_string()
            ));
        };
        let stack = accessor.get_res(&res)?;
        let mut stack = stack.lock().await;
        stack.set_data_component(pumpkin_data::data_component_impl::CustomDataImpl::new(
            compound,
        ));
        Ok(Ok(()))
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::item::Item;
    use pumpkin_data::item_stack::ItemStack;
    use wasmtime::{Config, Engine, Store};

    type Host = HasSelf<PluginHostState>;
    type Stack = Arc<Mutex<ItemStack>>;

    /// Runs `guest` with the accessor that a guest call of an async import gets.
    async fn call(
        stack: &Stack,
        guest: impl AsyncFnOnce(
            &Accessor<PluginHostState>,
            &dyn Fn() -> Resource<ItemStackHandle>,
        ) -> wasmtime::Result<()>,
    ) -> wasmtime::Result<()> {
        let mut config = Config::new();
        config.wasm_component_model_async(true);
        config.concurrency_support(true);
        let mut store = Store::new(&Engine::new(&config)?, PluginHostState::new());
        let handle: Resource<ItemStackHandle> = store.data_mut().add(stack.clone())?;
        let handle = || Resource::new_borrow(handle.rep());
        store
            .run_concurrent(async |accessor| guest(accessor, &handle).await)
            .await?
    }

    fn stack(item: &'static Item) -> Stack {
        Arc::new(Mutex::new(ItemStack::new(1, item)))
    }

    /// `PatchedDataComponentMap.remove`: a removal for a component that the item has by default,
    /// and no entry for another one.
    #[tokio::test]
    async fn remove_component_records_the_removal_of_a_default_component() -> wasmtime::Result<()> {
        let sword = stack(&Item::IRON_SWORD);
        call(&sword, async |guest, handle| {
            let name = guest.add_res(pumpkin_util::text::TextComponent::text("blade"))?;
            Host::set_custom_name(guest, handle(), Some(name)).await?;
            for component in [
                WitDataComponent::Tool,
                WitDataComponent::CustomName,
                WitDataComponent::DyedColor,
            ] {
                Host::remove_component(guest, handle(), component).await?;
            }
            Ok(())
        })
        .await?;
        let sword = sword.lock().await;
        assert_eq!(sword.patch.len(), 1);
        assert!(matches!(sword.patch[0], (DataComponent::Tool, None)));
        assert!(!sword.has_data_component(DataComponent::Tool));
        Ok(())
    }

    /// The last enchantment leaves no empty entry, so the stack equals a new one. The last
    /// attribute modifier leaves an empty list, not the modifiers that the item has by default.
    #[tokio::test]
    async fn the_removal_of_the_last_entry_leaves_the_patch_clean() -> wasmtime::Result<()> {
        let sword = stack(&Item::IRON_SWORD);
        call(&sword, async |guest, handle| {
            let sharpness = WitEnchantment::Sharpness;
            Host::add_enchantment(guest, handle(), sharpness, 2).await?;
            Host::remove_enchantment(guest, handle(), sharpness).await?;
            Host::add_enchantment(guest, handle(), sharpness, 2).await?;
            Host::remove_custom_enchantment(guest, handle(), "minecraft:sharpness".into()).await
        })
        .await?;
        assert!(sword.lock().await.patch.is_empty());

        call(&sword, async |guest, handle| {
            for attribute in [WitAttribute::AttackDamage, WitAttribute::AttackSpeed] {
                Host::remove_attribute_modifiers(guest, handle(), attribute).await?;
            }
            let left = Host::get_attribute_modifiers(guest, handle()).await?;
            assert!(left.is_empty());
            Ok(())
        })
        .await
    }

    /// A plugin that stores a stack as NBT and reads it back, as a vault does, loses nothing of an
    /// absent mod.
    #[tokio::test]
    async fn a_plugin_can_store_a_stack_with_data_that_does_not_load() -> wasmtime::Result<()> {
        // An unknown item reads as a placeholder, which exists after the freeze.
        let _ = pumpkin_data::dynamic::freeze();
        for saved in [
            r#"{id:"minecraft:stone",count:5,components:{"gone:charge":1,"minecraft:damage":-1}}"#,
            r#"{id:"gone:backpack",count:3,components:{"gone:charge":1}}"#,
        ] {
            let saved = pumpkin_nbt::snbt::parse_snbt(saved);
            let saved = saved.as_ref().and_then(NbtTag::extract_compound);
            let stored = saved.and_then(ItemStack::read_item_stack);
            let stored = stored.ok_or_else(|| wasmtime::Error::msg("no stack"))?;
            let mut given = None;
            call(&Arc::new(Mutex::new(stored)), async |guest, handle| {
                given = Host::to_nbt(guest, handle()).await?.ok().flatten();
                Ok(())
            })
            .await?;

            let given = given.ok_or_else(|| wasmtime::Error::msg("no NBT"))?;
            let mut state = PluginHostState::new();
            let read = HostItemStack::from_nbt(&mut state, given)?;
            let read = read.ok_or_else(|| wasmtime::Error::msg("the stack is lost"))?;
            let read = state.get(&read)?.lock().await.to_nbt();
            assert_eq!(read.as_ref(), saved);
        }
        Ok(())
    }
}
