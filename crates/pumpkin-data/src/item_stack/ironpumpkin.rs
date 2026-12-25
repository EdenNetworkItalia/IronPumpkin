use std::sync::OnceLock;

use super::*;
use crate::data_component_impl::{
    AttributeModifiersImpl, BeesImpl, BlockEntityDataImpl, BucketEntityDataImpl,
    BundleContentsImpl, ChargedProjectilesImpl, ContainerImpl, EntityDataImpl, PotDecorationsImpl,
    SulfurCubeContentImpl, UseRemainderImpl, get,
};

/// The key of the saved `NeoForge` attachments of a holder.
pub const ATTACHMENTS_NBT_KEY: &str = "neoforge:attachments";

/// The key, beside [`ATTACHMENTS_NBT_KEY`], of the saved entries that did not read and that the
/// game then replaced or removed. They are never read as attachments again.
pub const REPLACED_NBT_KEY: &str = "ironpumpkin:replaced_attachments";

/// Whether an attachment type of this name is registered with a serializer. The host sets it at
/// the freeze of the attachment types. Without it, no attachment reaches a client in an item.
pub static CLIENT_ATTACHMENT: OnceLock<fn(&str) -> bool> = OnceLock::new();

/// Whether the saved data of a holder can have entries that the server keeps unused.
fn holds_attachments(nbt: &NbtCompound) -> bool {
    nbt.child_tags.iter().any(|(key, tag)| {
        &**key == ATTACHMENTS_NBT_KEY || &**key == REPLACED_NBT_KEY || tag_holds_attachments(tag)
    })
}

fn tag_holds_attachments(tag: &NbtTag) -> bool {
    match tag {
        NbtTag::Compound(nbt) => holds_attachments(nbt),
        NbtTag::List(list) => list.iter().any(tag_holds_attachments),
        _ => false,
    }
}

/// Removes the entries that no type reads from saved holder data, at any depth: a bee in a hive
/// in a chest, for example.
fn strip_kept(nbt: &mut NbtCompound) {
    nbt.child_tags.remove(REPLACED_NBT_KEY);
    if let Some(NbtTag::Compound(mut entries)) = nbt.child_tags.remove(ATTACHMENTS_NBT_KEY) {
        let known = CLIENT_ATTACHMENT.get();
        entries
            .child_tags
            .retain(|name, _| known.is_some_and(|known| known(name)));
        if !entries.child_tags.is_empty() {
            nbt.put_compound(ATTACHMENTS_NBT_KEY, entries);
        }
    }
    for tag in nbt.child_tags.values_mut() {
        strip_kept_tag(tag);
    }
}

fn strip_kept_tag(tag: &mut NbtTag) {
    match tag {
        NbtTag::Compound(nbt) => strip_kept(nbt),
        NbtTag::List(list) => list.iter_mut().for_each(strip_kept_tag),
        _ => {}
    }
}

fn stripped(nbt: &NbtCompound) -> NbtCompound {
    let mut nbt = nbt.clone();
    strip_kept(&mut nbt);
    nbt
}

/// The stack with the components that a client may get, `None` when none of them, nested
/// stacks included, has a saved attachment.
fn client_stack(stack: &ItemStack) -> Option<ItemStack> {
    let mut client = None;
    for (index, (_, value)) in stack.patch.iter().enumerate() {
        if let Some(value) = value.as_deref().and_then(client_component) {
            client.get_or_insert_with(|| stack.clone()).patch[index].1 = Some(value);
        }
    }
    client
}

/// The client form of each stack, `None` when no stack changes.
fn client_stacks<'a>(stacks: impl Iterator<Item = &'a ItemStack>) -> Option<Vec<ItemStack>> {
    let stacks: Vec<_> = stacks.map(|stack| (stack, client_stack(stack))).collect();
    stacks.iter().any(|(_, client)| client.is_some()).then(|| {
        stacks
            .into_iter()
            .map(|(stack, client)| client.unwrap_or_else(|| stack.clone()))
            .collect()
    })
}

/// The component with the saved holder data that a client may get, `None` when the value has
/// no saved attachment. The nested stacks change in the value itself, so the hash that the
/// server computes of it is the hash of the client.
pub(super) fn client_component(
    value: &dyn DataComponentImpl,
) -> Option<Box<dyn DataComponentImpl>> {
    match value.get_self_enum() {
        DataComponent::BlockEntityData => {
            let data = get::<BlockEntityDataImpl>(value);
            holds_attachments(&data.nbt).then(|| {
                BlockEntityDataImpl {
                    nbt: stripped(&data.nbt),
                }
                .to_dyn()
            })
        }
        DataComponent::EntityData => {
            let data = get::<EntityDataImpl>(value);
            let nbt = data.nbt.as_ref().filter(|nbt| holds_attachments(nbt))?;
            Some(
                EntityDataImpl {
                    entity_type: data.entity_type,
                    nbt: Some(stripped(nbt)),
                }
                .to_dyn(),
            )
        }
        DataComponent::BucketEntityData => {
            let data = get::<BucketEntityDataImpl>(value);
            let nbt = data.nbt.as_ref().filter(|nbt| holds_attachments(nbt))?;
            Some(
                BucketEntityDataImpl {
                    nbt: Some(stripped(nbt)),
                }
                .to_dyn(),
            )
        }
        DataComponent::Bees => {
            let mut bees = get::<BeesImpl>(value).bees.clone();
            bees.iter().any(tag_holds_attachments).then(|| {
                bees.iter_mut().for_each(strip_kept_tag);
                BeesImpl { bees }.to_dyn()
            })
        }
        DataComponent::Container => {
            let data = get::<ContainerImpl>(value);
            let stacks = client_stacks(data.items.iter().map(|(_, stack)| stack))?;
            let slots = data.items.iter().map(|(slot, _)| *slot);
            Some(
                ContainerImpl {
                    items: slots.zip(stacks).collect(),
                }
                .to_dyn(),
            )
        }
        DataComponent::BundleContents => {
            let mut data = get::<BundleContentsImpl>(value).clone();
            data.items = client_stacks(data.items.iter())?;
            Some(data.to_dyn())
        }
        DataComponent::ChargedProjectiles => {
            let mut data = get::<ChargedProjectilesImpl>(value).clone();
            data.projectiles = client_stacks(data.projectiles.iter())?;
            Some(data.to_dyn())
        }
        DataComponent::UseRemainder => {
            let data = get::<UseRemainderImpl>(value);
            let remainder = client_stack(data.remainder.as_ref()?)?;
            let mut data = data.clone();
            data.remainder = Some(remainder);
            Some(data.to_dyn())
        }
        DataComponent::SulfurCubeContent => {
            let data = get::<SulfurCubeContentImpl>(value);
            let item = client_stack(&data.item)?;
            let mut data = data.clone();
            data.item = item;
            Some(data.to_dyn())
        }
        DataComponent::PotDecorations => {
            let data = get::<PotDecorationsImpl>(value);
            let sides = [&data.back, &data.left, &data.right, &data.front];
            let client = sides.map(|side| side.as_ref().and_then(client_stack));
            client.iter().any(Option::is_some).then(|| {
                let [back, left, right, front] = client;
                let mut data = data.clone();
                data.back = back.or(data.back.take());
                data.left = left.or(data.left.take());
                data.right = right.or(data.right.take());
                data.front = front.or(data.front.take());
                data.to_dyn()
            })
        }
        _ => None,
    }
}

/// The enchantment levels of a stack that a hook may change.
pub type EnchantmentLevels = Vec<(&'static Enchantment, i32)>;

/// The hook of [`ItemStack::get_enchantment_level`] and [`ItemStack::get_all_enchantments`].
#[derive(Clone, Copy)]
pub struct EnchantmentLevelHook {
    /// Whether a handler listens now. It must not allocate: each lookup calls it once the hook
    /// is set.
    pub active: fn() -> bool,
    /// Called with the stack, the enchantment that the caller asks for (`None` for all) and the
    /// levels of the stack. Returns the levels that the caller sees.
    pub apply: fn(&ItemStack, Option<&'static Enchantment>, EnchantmentLevels) -> EnchantmentLevels,
}

/// The hook of [`ItemStack::get_attribute_modifiers`].
#[derive(Clone, Copy)]
pub struct AttributeModifiersHook {
    /// Whether a handler listens now. It must not allocate.
    pub active: fn() -> bool,
    /// Called with the stack and its default modifiers. Returns the modifiers that the caller
    /// sees, or `None` for the default ones.
    pub apply: fn(&ItemStack, &AttributeModifiersImpl) -> Option<AttributeModifiersImpl>,
}

/// A lookup with no hook set costs one atomic load: the hook is set once, when the first handler
/// of `GetEnchantmentLevelEvent` registers. A lookup with a hook set and no live handler costs
/// the `active` call and allocates nothing.
static ENCHANTMENT_LEVEL_HOOK: OnceLock<EnchantmentLevelHook> = OnceLock::new();

/// Set once, when the first handler of `ItemAttributeModifierEvent` registers.
static ATTRIBUTE_MODIFIERS_HOOK: OnceLock<AttributeModifiersHook> = OnceLock::new();

/// Sets the hook of the enchantment level reads. Only the first call has an effect.
pub fn set_enchantment_level_hook(hook: EnchantmentLevelHook) {
    let _ = ENCHANTMENT_LEVEL_HOOK.set(hook);
}

/// Sets the hook of the attribute modifier reads. Only the first call has an effect.
pub fn set_attribute_modifiers_hook(hook: AttributeModifiersHook) {
    let _ = ATTRIBUTE_MODIFIERS_HOOK.set(hook);
}

impl ItemStack {
    /// The level of `enchantment` in the enchantments component, with no hook. Use
    /// [`Self::get_enchantment_level`] for gameplay.
    #[must_use]
    pub fn get_tag_enchantment_level(&self, enchantment: &'static Enchantment) -> i32 {
        self.get_data_component::<EnchantmentsImpl>()
            .and_then(|data| {
                data.enchantment
                    .iter()
                    .find(|(enc, _)| *enc == enchantment)
                    .map(|(_, level)| *level)
            })
            .unwrap_or(0)
    }

    /// The gameplay level of `enchantment`: the level of the component, changed by the hook of
    /// `GetEnchantmentLevelEvent` (`ItemStack.getEnchantmentLevel` of `NeoForge`).
    #[must_use]
    pub fn get_enchantment_level(&self, enchantment: &'static Enchantment) -> i32 {
        let level = self.get_tag_enchantment_level(enchantment);
        let Some(hook) = ENCHANTMENT_LEVEL_HOOK.get().filter(|hook| (hook.active)()) else {
            return level;
        };
        let levels = if level > 0 {
            vec![(enchantment, level)]
        } else {
            Vec::new()
        };
        (hook.apply)(self, Some(enchantment), levels)
            .iter()
            .find(|(enc, _)| *enc == enchantment)
            .map_or(0, |(_, level)| (*level).max(0))
    }

    /// Vanilla `EnchantmentHelper.modifyDurabilityToRepairFromXp`: the durability that `durability`
    /// points of experience repair, after the `repair_with_xp` effects of the enchantments of the
    /// stack (mending doubles it).
    #[must_use]
    pub fn modify_durability_to_repair_from_xp(&self, durability: i32) -> i32 {
        let mut repaired = durability as f32;
        if let Some(enchantments) = self.get_all_enchantments() {
            for (enchantment, level) in enchantments.enchantment.iter() {
                for effect in enchantment.effects.repair_with_xp {
                    repaired = effect.effect.process(*level, repaired);
                }
            }
        }
        (repaired as i32).max(0)
    }

    /// The gameplay enchantments: the component, changed by the hook of `GetEnchantmentLevelEvent`
    /// (`ItemStack.getAllEnchantments` of `NeoForge`). Borrows the component when no hook is set.
    #[must_use]
    pub fn get_all_enchantments(&self) -> Option<Cow<'_, EnchantmentsImpl>> {
        let tag = self.get_data_component::<EnchantmentsImpl>();
        let Some(hook) = ENCHANTMENT_LEVEL_HOOK.get().filter(|hook| (hook.active)()) else {
            return tag.map(Cow::Borrowed);
        };
        let levels = tag.map_or_else(Vec::new, |tag| tag.enchantment.to_vec());
        let levels = (hook.apply)(self, None, levels);
        if levels.is_empty() && tag.is_none() {
            return None;
        }
        Some(Cow::Owned(EnchantmentsImpl {
            enchantment: Cow::Owned(levels),
        }))
    }

    /// The gameplay attribute modifiers: the modifiers of the component, changed by the hook of
    /// `ItemAttributeModifierEvent` (`ItemStack.getAttributeModifiers` of `NeoForge`). Borrows the
    /// component when no hook is set.
    #[must_use]
    pub fn get_attribute_modifiers(&self) -> Option<Cow<'_, AttributeModifiersImpl>> {
        let default = self.get_data_component::<AttributeModifiersImpl>();
        let Some(hook) = ATTRIBUTE_MODIFIERS_HOOK
            .get()
            .filter(|hook| (hook.active)())
        else {
            return default.map(Cow::Borrowed);
        };
        let empty = AttributeModifiersImpl {
            attribute_modifiers: Cow::Borrowed(&[]),
        };
        match (hook.apply)(self, default.unwrap_or(&empty)) {
            Some(modifiers) => Some(Cow::Owned(modifiers)),
            None => default.map(Cow::Borrowed),
        }
    }

    /// The value of the mod data component type `id`, in NBT form.
    #[must_use]
    pub fn get_custom_component(&self, id: u16) -> Option<&NbtTag> {
        self.custom_components
            .iter()
            .find(|(component, _)| *component == id)
            .map(|(_, value)| value)
    }

    /// Sets the value of the mod data component type `id`, in NBT form.
    pub fn set_custom_component(&mut self, id: u16, value: NbtTag) {
        self.forget_unread_custom(id);
        if let Some((_, old)) = self
            .custom_components
            .iter_mut()
            .find(|(component, _)| *component == id)
        {
            *old = value;
        } else {
            self.custom_components.push((id, value));
        }
    }

    /// Removes the value of the mod data component type `id` and returns it.
    pub fn remove_custom_component(&mut self, id: u16) -> Option<NbtTag> {
        self.forget_unread_custom(id);
        let index = self
            .custom_components
            .iter()
            .position(|(component, _)| *component == id)?;
        Some(self.custom_components.swap_remove(index).1)
    }

    fn forget_unread_custom(&mut self, id: u16) {
        if let Some(entry) = crate::dynamic_registries::data_component_type(id) {
            self.forget_unread(entry.name);
        }
    }

    /// Whether a client in mode `ids` sees this stack differently, and `incoming` is the stack it
    /// sees: the shown item with the same count and the components the client gets. A client that
    /// sends a stack back unchanged (creative mode does) sends this, and the server keeps its own
    /// stack. A `Display` client sees every custom item as its display item and no mod
    /// components, a `Real` client only placeholders as their display items.
    #[must_use]
    pub fn is_displayed_as(&self, incoming: &Self, ids: crate::dynamic::ContentIds) -> bool {
        let display = self.item.to_java_network_id(ids);
        let hides_components =
            ids == crate::dynamic::ContentIds::Display && !self.custom_components.is_empty();
        if display == self.item.id && !hides_components {
            return false;
        }
        let Some(item) = Item::from_id(display) else {
            return false;
        };
        let mut shown = self.clone();
        shown.item = item;
        shown.unread = Unread::new();
        if hides_components {
            shown.custom_components.clear();
        }
        shown.are_equal(incoming)
    }
}
