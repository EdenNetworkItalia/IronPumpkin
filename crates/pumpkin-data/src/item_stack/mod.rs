use crate::damage::DamageType;
use crate::data_component::DataComponent;
use crate::data_component_impl::{
    BlocksAttacksImpl, ConsumableImpl, CustomDataImpl, DamageImpl, DamageResistantImpl,
    DataComponentImpl, EnchantmentGlintOverrideImpl, EnchantmentsImpl, IDSet,
    MAX_ENCHANTMENT_LEVEL, MaxDamageImpl, MaxStackSizeImpl, Rarity, RarityImpl, SwingAnimationImpl,
    ToolImpl, UnbreakableImpl, UseCooldownImpl, get, get_mut, read_data,
};

use crate::data_component_impl::partly_read::PartlyRead;
use crate::dynamic::{DynamicTaggable, namespaced_name};
use crate::item::Item;
use crate::recipes::RecipeResultStruct;
use crate::tag::Taggable;
use crate::{Block, Enchantment};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_nbt::unread::Unread;
use pumpkin_util::GameMode;
use rand;
use std::borrow::Cow;
use std::cmp::{max, min};
use std::num::NonZero;
use std::sync::atomic::{AtomicU32, Ordering};

mod categories;
pub mod nesting;
pub mod partial;

mod ironpumpkin;
mod unread;

pub(crate) use unread::for_save;
pub use unread::{client_item_name, for_client, is_for_client};

pub use crate::data_component_impl::{ATTACHMENTS_NBT_KEY, CLIENT_ATTACHMENT, REPLACED_NBT_KEY};
pub use ironpumpkin::{
    AttributeModifiersHook, EnchantmentLevelHook, EnchantmentLevels, set_attribute_modifiers_hook,
    set_enchantment_level_hook,
};

/// The outcome of a [`ItemStack::damage_item`] call.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DamageResult {
    /// No damage was applied (zero/negative amount, not damageable, unbreakable,
    /// or Unbreaking negated every point).
    Untouched,
    /// Damage was applied and the item is still alive.
    Damaged,
    /// The item broke: one item was consumed from the stack (durability reset to 0),
    /// or the stack is now empty if it had only one item. Callers should always
    /// broadcast the break status — the client handles both cases correctly.
    Broken,
}

/// An entry of `DataComponentPatch`: a value, or `None` for a removal.
pub type PatchEntry = (DataComponent, Option<Box<dyn DataComponentImpl>>);

#[derive(Clone)]
pub struct ItemStack {
    pub item_count: u8,
    pub item: &'static Item,
    pub patch: Vec<PatchEntry>,
    /// The values of mod data component types, keyed by their id in
    /// [`crate::dynamic_registries`], in the NBT form of their codec. A mod component has no
    /// default on the item, so the stack only adds values.
    pub custom_components: Vec<(u16, NbtTag)>,
    /// The parts of the saved stack that the server cannot use, see [`Self::is_unknown`].
    unread: Unread<NbtCompound>,

    // unique ID for Bedrock network; don't serialize
    // Should always be a positive value for non-empty stacks
    pub uid: NonZero<i32>,
}

// impl Hash for ItemStack {
//     fn hash<H: std::hash::Hasher>(&self, state: &mut H) {
//         self.item_count.hash(state);
//         self.item.id.hash(state);
//         self.patch.hash(state);
//     }
// }

/*
impl PartialEq for ItemStack {
    fn eq(&self, other: &Self) -> bool {
        self.item.id == other.item.id
    }
} */

pub struct ItemStackIdGenerator {
    counter: AtomicU32,
}

impl ItemStackIdGenerator {
    pub const fn new() -> Self {
        Self {
            counter: AtomicU32::new(1),
        }
    }

    pub fn next_id(&self) -> NonZero<i32> {
        // Wraps on overflow, which is what we want.
        let value = self.counter.fetch_add(1, Ordering::Relaxed);

        // Negative values are invalid; cycle through the positives
        let masked = value & 0x7FFFFFFF;

        if let Some(id) = NonZero::new(masked as i32) {
            id
        } else {
            // If we fetched 0 or 0x80000000, that's masked out as 0
            // Zero is invalid, so we just ask for the next ID to keep things simple/correct.
            self.next_id()
        }
    }
}

impl Default for ItemStackIdGenerator {
    fn default() -> Self {
        Self::new()
    }
}

/// Vanilla `ItemStack.CODEC` count range `1..=99`.
pub const MAX_NBT_COUNT: u8 = 99;

static ITEM_STACK_ID_GEN: ItemStackIdGenerator = ItemStackIdGenerator::new();

impl ItemStack {
    /// A stack of `item`, or [`Self::EMPTY`] for a count of 0.
    #[must_use]
    pub fn new(item_count: u8, item: &'static Item) -> Self {
        if item_count == 0 {
            return Self::EMPTY.clone();
        }
        Self {
            item_count,
            item,
            patch: Vec::new(),
            custom_components: Vec::new(),
            unread: Unread::new(),

            uid: ITEM_STACK_ID_GEN.next_id(),
        }
    }

    /// Vanilla `ItemStack(Item, int, DataComponentPatch)`: the patch goes through
    /// [`apply_patch`], as `PatchedDataComponentMap.fromPatch` does.
    #[must_use]
    pub fn new_with_component(
        item_count: u8,
        item: &'static Item,
        component: Vec<(DataComponent, Option<Box<dyn DataComponentImpl>>)>,
    ) -> Self {
        if item_count == 0 {
            return Self::EMPTY.clone();
        }
        Self {
            item_count,
            item,
            patch: apply_patch(item, component),
            custom_components: Vec::new(),
            unread: Unread::new(),

            uid: ITEM_STACK_ID_GEN.next_id(),
        }
    }

    /// Ignore the Bedrock UID for this `ItemStack`.
    /// This constructor is intended for Java-only item stacks, where the network UID
    /// is not required.
    #[must_use]
    pub const fn static_new_java(item_count: u8, item: &'static Item) -> Self {
        Self {
            item_count,
            item,
            patch: Vec::new(),
            custom_components: Vec::new(),
            unread: Unread::new(),

            uid: match NonZero::new(1) {
                Some(v) => v,
                None => panic!("1 is non-zero"),
            },
        }
    }

    /// Vanilla `ItemStack.get`: an empty stack has no components, also not the ones of its item
    /// (`ItemStack.getComponents`).
    #[must_use]
    pub fn get_data_component<T: DataComponentImpl + 'static>(&self) -> Option<&T> {
        if self.is_empty() {
            return None;
        }
        let to_get_id = &T::get_enum();
        for (id, component) in &self.patch {
            if id == to_get_id {
                return component
                    .as_ref()
                    .map(|component| get::<T>(component.as_ref()));
            }
        }
        for (id, component) in self.item.components {
            if id == to_get_id {
                return Some(get::<T>(*component));
            }
        }
        None
    }

    #[must_use]
    pub fn get_data_component_by_id(
        &self,
        to_get_id: DataComponent,
    ) -> Option<&dyn DataComponentImpl> {
        if self.is_empty() {
            return None;
        }
        for (id, component) in &self.patch {
            if *id == to_get_id {
                return component.as_deref();
            }
        }
        for (id, component) in self.item.components {
            if *id == to_get_id {
                return Some(*component);
            }
        }
        None
    }

    /// Vanilla `ItemStack.transmuteCopy(ItemLike, count)`: creates a new stack of `target_item`
    /// with `count` and the patch of this stack, cleaned against the new item.
    #[must_use]
    pub fn transmute_copy(&self, target_item: &'static Item, count: u8) -> Self {
        if self.is_empty() || count == 0 {
            return Self::EMPTY.clone();
        }
        Self {
            item_count: count,
            item: target_item,
            patch: apply_patch(target_item, self.patch.clone()),
            custom_components: self.custom_components.clone(),
            unread: self.unread_components(),
            uid: ITEM_STACK_ID_GEN.next_id(),
        }
    }

    /// The stack as a client has it after it decodes and cleans the patch: without an entry that
    /// the patch keeps only for its saved form. The components themselves write what a client
    /// gets of their value.
    #[must_use]
    pub fn client_form(&self) -> Cow<'_, Self> {
        let only_saved = |(id, value): &PatchEntry| {
            value.as_deref().is_some_and(|value| {
                default_component(self.item, *id).is_some_and(|default| value.equal(default))
                    && value.saved_form().is_some()
            })
        };
        let mut stack = Cow::Borrowed(self);
        if self.patch.iter().any(only_saved) {
            stack.to_mut().patch.retain(|entry| !only_saved(entry));
        }
        stack
    }

    /// Vanilla `ItemStackTemplate.create`: the stack built from a template has its patch cleaned
    /// against the item, while the template keeps the patch as read.
    #[must_use]
    pub fn create(mut self) -> Self {
        self.patch = apply_patch(self.item, std::mem::take(&mut self.patch));
        self
    }

    /// Runs `edit` on a component in place and returns its result, or `None` when the stack has
    /// no such component. A component that the item has by default is copied into the patch for
    /// the edit, and the patch drops it again when the edit leaves it equal to the default.
    pub fn edit_data_component<T: DataComponentImpl + 'static, R>(
        &mut self,
        edit: impl FnOnce(&mut T) -> R,
    ) -> Option<R> {
        if self.is_empty() {
            return None;
        }
        let id = T::get_enum();
        let entry = self.patch.iter().position(|(entry, _)| *entry == id);
        let index = if let Some(index) = entry {
            index
        } else {
            let default = default_component(self.item, id)?;
            self.patch.push((id, Some(default.clone_dyn())));
            self.patch.len() - 1
        };
        let component = self.patch[index].1.as_mut()?;
        let result = edit(get_mut::<T>(component.as_mut()));
        let is_default = is_redundant(self.item, id, Some(component.as_ref()));
        if is_default {
            self.patch.remove(index);
        }
        if entry.is_some() || !is_default {
            self.forget_unread(id.to_name());
        }
        Some(result)
    }

    #[must_use]
    pub fn has_data_component(&self, to_get_id: DataComponent) -> bool {
        if self.is_empty() {
            return false;
        }
        for (id, component) in &self.patch {
            if *id == to_get_id {
                return component.is_some();
            }
        }
        for (id, _) in self.item.components {
            if *id == to_get_id {
                return true;
            }
        }
        false
    }

    #[must_use]
    pub fn has_enchantments(&self) -> bool {
        self.get_data_component::<EnchantmentsImpl>()
            .is_some_and(|e| !e.enchantment.is_empty())
    }

    /// Vanilla `ItemStack.hasFoil`.
    #[must_use]
    pub fn has_foil(&self) -> bool {
        self.get_data_component::<EnchantmentGlintOverrideImpl>()
            .map_or_else(
                || self.has_enchantments(),
                |override_glint| override_glint.glint,
            )
    }

    pub fn add_enchantment(&mut self, enchantment: &'static Enchantment, level: u16) {
        let entry = (enchantment, i32::from(level));
        let edited = self.edit_data_component(|enchantments: &mut EnchantmentsImpl| {
            enchantments.enchantment.to_mut().push(entry);
        });
        if edited.is_none() {
            self.set_data_component(EnchantmentsImpl {
                enchantment: Cow::Owned(vec![entry]),
            });
        }
    }

    pub fn set_lore(&mut self, lines: Vec<pumpkin_util::text::TextComponent>) {
        self.set_data_component(crate::data_component_impl::LoreImpl { lines });
    }

    /// Vanilla `PatchedDataComponentMap.set`: a value equal to the default of the item leaves no
    /// patch entry.
    pub fn set_data_component<T: DataComponentImpl + 'static>(&mut self, component: T) {
        self.set_data_component_dyn(T::get_enum(), Box::new(component));
    }

    /// [`Self::set_data_component`] for a value that is already boxed.
    pub fn set_data_component_dyn(
        &mut self,
        id: DataComponent,
        component: Box<dyn DataComponentImpl>,
    ) {
        self.forget_unread(id.to_name());
        put_patch_entry(self.item, &mut self.patch, id, Some(component));
    }

    /// The saved form of the component `id`, when it did not load in full or at all.
    #[must_use]
    pub fn saved_component(&self, id: DataComponent) -> Option<Cow<'_, NbtTag>> {
        match self.patch.iter().find(|(entry, _)| *entry == id) {
            Some((_, value)) => value.as_deref()?.saved_form(),
            None => self.unread_component(id).map(Cow::Borrowed),
        }
    }

    /// The saved component `id` that does not load.
    fn unread_component(&self, id: DataComponent) -> Option<&NbtTag> {
        // The store of an unknown item holds its whole record.
        if self.is_unknown() {
            return None;
        }
        let name = id.to_name();
        self.unread.get(name).or_else(|| {
            self.unread
                .get(name.strip_prefix("minecraft:").unwrap_or(name))
        })
    }

    /// Sets the component `id` from its saved form. The stack keeps the form when it does not load
    /// in full.
    pub fn set_saved_component(&mut self, id: DataComponent, saved: &NbtTag) {
        if let Some(value) = read_saved_component(self.item.registry_key, id, saved) {
            self.set_data_component_dyn(id, value);
        } else {
            self.reset_data_component(id);
            self.keep_unread(id.to_name(), saved);
        }
    }

    /// Sets a value that the game computed from the value that the stack has, as
    /// `EnchantmentHelper.updateEnchantments` does. The saved entries that did not load stay.
    pub fn change_data_component<T: DataComponentImpl + 'static>(&mut self, component: T) {
        let mut component = Some(component);
        self.edit_data_component(|value: &mut T| {
            if let Some(component) = component.take() {
                *value = component;
            }
        });
        if let Some(component) = component {
            self.set_data_component(component);
        }
    }

    /// Vanilla `PatchedDataComponentMap.remove`: the patch records a removal only for a
    /// component that the item has by default.
    pub fn remove_data_component(&mut self, to_remove_id: DataComponent) {
        self.forget_unread(to_remove_id.to_name());
        put_patch_entry(self.item, &mut self.patch, to_remove_id, None);
    }

    pub fn add_lore(&mut self, line: pumpkin_util::text::TextComponent) {
        let mut lines = self
            .get_data_component::<crate::data_component_impl::LoreImpl>()
            .map_or_else(Vec::new, |lore| lore.lines.clone());
        lines.push(line);
        self.change_data_component(crate::data_component_impl::LoreImpl { lines });
    }

    pub const EMPTY: &'static Self = &Self {
        item_count: 0,
        item: &Item::AIR,
        patch: Vec::new(),
        custom_components: Vec::new(),
        unread: Unread::new(),

        uid: NonZero::<i32>::MIN, // white lie - Bedrock `uid` is never sent if the stack is empty
    };

    #[must_use]
    pub fn split_off(&mut self, amount: u8) -> Self {
        self.split(amount)
    }

    #[must_use]
    pub fn get_max_stack_size(&self) -> u8 {
        self.get_data_component::<MaxStackSizeImpl>()
            .map_or(1, |value| value.size)
    }

    /// The stack returned to the crafting input after one item is consumed.
    #[must_use]
    pub fn crafting_remainder(&self) -> Option<Self> {
        self.item.crafting_remainder.map(|item| Self::new(1, item))
    }

    #[must_use]
    pub fn get_max_damage(&self) -> Option<i32> {
        self.get_data_component::<MaxDamageImpl>()
            .map(|value| value.max_damage)
    }

    #[must_use]
    pub fn get_use_cooldown(&self) -> Option<&UseCooldownImpl> {
        self.get_data_component::<UseCooldownImpl>()
    }

    #[must_use]
    pub fn get_damage(&self) -> i32 {
        self.get_data_component::<DamageImpl>()
            .map_or(0, |value| value.damage)
    }

    #[must_use]
    pub fn has_enchantment_tag(&self, tag: &'static crate::tag::Tag) -> bool {
        let Some(data) = self.get_all_enchantments() else {
            return false;
        };
        data.enchantment
            .iter()
            .any(|(enc, level)| *level > 0 && enc.has_tag(tag))
    }

    /// Vanilla `EnchantmentHelper.has(stack, EnchantmentEffectComponents.PREVENT_ARMOR_CHANGE)`.
    #[must_use]
    pub fn has_prevent_armor_change(&self) -> bool {
        let Some(data) = self.get_all_enchantments() else {
            return false;
        };
        data.enchantment
            .iter()
            .any(|(enc, level)| *level > 0 && enc.effects.prevent_armor_change)
    }

    #[must_use]
    pub fn is_unbreakable(&self) -> bool {
        self.get_data_component::<UnbreakableImpl>().is_some()
    }

    pub fn set_damage(&mut self, damage: i32) {
        let damage = damage.max(0);
        if damage == 0 && default_component(self.item, DataComponent::Damage).is_none() {
            self.remove_data_component(DataComponent::Damage);
            return;
        }
        self.set_data_component(DamageImpl { damage });
    }

    #[must_use]
    pub fn is_damageable(&self) -> bool {
        self.get_max_damage().unwrap_or(0) > 0
    }

    #[must_use]
    pub fn is_broken(&self) -> bool {
        self.is_damageable()
            && !self.is_unbreakable()
            && self.get_damage() >= self.get_max_damage().unwrap_or(0)
    }

    /// Vanilla `nextDamageWillBreak`
    #[must_use]
    pub fn next_damage_will_break(&self) -> bool {
        self.is_damageable()
            && !self.is_unbreakable()
            && self.get_damage() >= self.get_max_damage().unwrap_or(0) - 1
    }

    #[must_use]
    pub fn can_be_hurt_by(&self, damage_type: DamageType) -> bool {
        self.get_data_component::<DamageResistantImpl>()
            .is_none_or(|res| !res.types.contains(&damage_type))
    }

    pub fn repair_item(&mut self, amount: i32) -> i32 {
        if amount <= 0 {
            return 0;
        }
        let damage = self.get_damage();
        if damage <= 0 {
            return 0;
        }
        let repaired = amount.min(damage);
        self.set_damage(damage - repaired);
        repaired
    }

    /// Core logic: apply Unbreaking chance with precomputed armor category and level.
    /// Extracted for use in damage_item where these values are hoisted outside the loop.
    /// Private to prevent incorrect usage; only call through damage_item.
    fn should_apply_durability_damage_with(is_armor: bool, unbreaking_level: i32) -> bool {
        if unbreaking_level <= 0 {
            return true;
        }

        let mut damage = 1.0f32;
        Enchantment::UNBREAKING.modify_durability_damage(unbreaking_level, is_armor, &mut damage);
        damage > 0.0
    }

    fn compute_durability_damage_applied(&self, amount: i32) -> Option<(i32, i32)> {
        if amount <= 0 || !self.is_damageable() || self.is_unbreakable() {
            return None;
        }

        let max_damage = self.get_max_damage().unwrap_or(0);
        if max_damage <= 0 {
            return None;
        }

        // Hoist armor check and enchantment level outside loop to avoid repeated lookups.
        let is_armor = self.is_armor();
        let unbreaking_level = self.get_enchantment_level(&Enchantment::UNBREAKING);
        let mut applied = 0;
        // TODO: Short-circuit once applied >= (max_damage - current_damage) to avoid
        // iterating the full amount for high-damage hits on high-durability items.
        for _ in 0..amount {
            if Self::should_apply_durability_damage_with(is_armor, unbreaking_level) {
                applied += 1;
            }
        }

        (applied > 0).then_some((applied, max_damage))
    }

    /// Apply durability damage to this item and return the outcome.
    /// Callers must check the return value to handle break broadcasts and item stack updates.
    /// TODO: Restore `#[must_use]` once all callsites (esp. tool/mob block-hit/damage sites)
    /// implement proper `DamageResult::Broken` handling instead of suppressing with `let _ =`.
    /// Without this enforcement, the fix is incomplete vs vanilla break behavior.
    #[must_use]
    pub fn damage_item(&mut self, amount: i32) -> DamageResult {
        let Some((applied, max_damage)) = self.compute_durability_damage_applied(amount) else {
            return DamageResult::Untouched;
        };

        let new_damage = self.get_damage().saturating_add(applied);
        if new_damage >= max_damage {
            // Vanilla behavior: breaking consumes one item from the stack and resets
            // durability to 0. A single damage call never breaks more than one item,
            // regardless of the damage amount. This matches vanilla item stack behavior.
            if self.item_count > 1 {
                self.decrement(1);
                self.set_damage(0);
            } else {
                self.clear();
            }
            return DamageResult::Broken;
        }

        self.set_damage(new_damage);
        DamageResult::Damaged
    }

    /// Vanilla `ItemStack.hurtWithoutBreaking`: applies durability damage after Unbreaking,
    /// clamping at `max_damage - 1` so the item never breaks from this call.
    #[must_use]
    pub fn damage_item_without_breaking(&mut self, amount: i32) -> DamageResult {
        let Some((applied, max_damage)) = self.compute_durability_damage_applied(amount) else {
            return DamageResult::Untouched;
        };

        let old_damage = self.get_damage();
        let new_damage = old_damage
            .saturating_add(applied)
            .min((max_damage - 1).max(0));
        if new_damage == old_damage {
            return DamageResult::Untouched;
        }
        self.set_damage(new_damage);
        DamageResult::Damaged
    }

    #[must_use]
    pub fn get_max_use_time(&self) -> i32 {
        if let Some(value) = self.get_data_component::<ConsumableImpl>() {
            return value.consume_ticks();
        }
        if self.get_data_component::<BlocksAttacksImpl>().is_some()
            || self
                .get_data_component::<crate::data_component_impl::KineticWeaponImpl>()
                .is_some()
        {
            return 72000;
        }
        if let Some(inst) = self.get_data_component::<crate::data_component_impl::InstrumentImpl>()
            && let Some(instrument) = crate::instrument::Instrument::from_name(&inst.instrument)
        {
            return i32::try_from(instrument.use_duration_ticks()).unwrap_or(i32::MAX);
        }
        0
    }

    #[must_use]
    pub const fn get_item(&self) -> &'static Item {
        if self.is_empty() {
            &Item::AIR
        } else {
            self.item
        }
    }

    #[must_use]
    pub fn is_stackable(&self) -> bool {
        self.get_max_stack_size() > 1 // TODO: && (!this.isDamageable() || !this.isDamaged());
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.item_count == 0 || self.item.id == Item::AIR.id
    }

    pub fn set_custom_name(&mut self, name: String) {
        use crate::data_component_impl::CustomNameImpl;
        self.set_data_component(CustomNameImpl {
            name: pumpkin_util::text::TextComponent::text(name),
        });
    }

    #[must_use]
    pub fn has_custom_name(&self) -> bool {
        self.get_data_component::<crate::data_component_impl::CustomNameImpl>()
            .is_some()
    }

    #[must_use]
    pub fn get_custom_name(&self) -> Option<&pumpkin_util::text::TextComponent> {
        self.get_data_component::<crate::data_component_impl::CustomNameImpl>()
            .map(|c| &c.name)
    }

    pub fn remove_custom_name(&mut self) {
        self.remove_data_component(DataComponent::CustomName);
    }

    #[must_use]
    pub fn translated_name(&self) -> pumpkin_util::text::TextComponent {
        self.get_custom_name()
            .cloned()
            .or_else(|| self.named_player_head())
            .unwrap_or_else(|| self.item.translated_name())
    }

    #[allow(deprecated, reason = "pumpkin-data cannot depend on pumpkin-macros")]
    fn named_player_head(&self) -> Option<pumpkin_util::text::TextComponent> {
        use pumpkin_util::text::TextComponent;

        if self.item != &Item::PLAYER_HEAD {
            return None;
        }
        let profile = self.get_data_component::<crate::data_component_impl::ProfileImpl>()?;
        let key = crate::translation::java::BLOCK_MINECRAFT_PLAYER_HEAD_NAMED;
        Some(TextComponent::translate_cross(
            key,
            key,
            [TextComponent::text(profile.name.clone()?)],
        ))
    }

    #[must_use]
    pub fn get_hover_name(&self) -> String {
        if let Some(custom_name) =
            self.get_data_component::<crate::data_component_impl::CustomNameImpl>()
        {
            return custom_name.name.clone().get_text();
        }
        if let Some(name) = self.named_player_head() {
            return name.get_text();
        }
        if let Some(item_name) =
            self.get_data_component::<crate::data_component_impl::ItemNameImpl>()
        {
            return item_name.component.as_ref().map_or_else(
                || item_name.name.to_string(),
                |component| component.as_ref().clone().get_text(),
            );
        }
        self.item.registry_key.to_string()
    }

    #[must_use]
    pub fn get_repair_cost(&self) -> i32 {
        self.get_data_component::<crate::data_component_impl::RepairCostImpl>()
            .map_or(0, |value| value.cost)
    }

    pub fn set_repair_cost(&mut self, cost: i32) {
        self.set_data_component(crate::data_component_impl::RepairCostImpl { cost: cost.max(0) });
    }

    #[must_use]
    pub fn is_valid_repair_item(&self, repair_item: &ItemStack) -> bool {
        let repairable = self.get_data_component::<crate::data_component_impl::RepairableImpl>();
        repairable.is_some_and(|r| r.is_valid_repair_item(repair_item))
    }

    #[must_use]
    pub fn get_swing_animation(&self) -> SwingAnimationImpl {
        self.get_data_component::<SwingAnimationImpl>()
            .copied()
            .unwrap_or(SwingAnimationImpl::DEFAULT)
    }

    #[must_use]
    pub fn get_rarity(&self) -> Rarity {
        let base = self
            .get_data_component::<RarityImpl>()
            .map_or(Rarity::Common, |r| r.rarity);
        if !self.has_enchantments() {
            return base;
        }
        match base {
            Rarity::Common | Rarity::Uncommon => Rarity::Rare,
            Rarity::Rare => Rarity::Epic,
            Rarity::Epic => Rarity::Epic,
        }
    }

    #[must_use]
    pub fn custom_data_compound(&self) -> Option<&NbtCompound> {
        self.get_data_component::<CustomDataImpl>()
            .map(|custom_data| &custom_data.data)
    }

    pub fn set_custom_data(&mut self, namespace: &str, key: &str, value: NbtTag) {
        let mut custom_data = self
            .get_data_component::<CustomDataImpl>()
            .map_or_else(NbtCompound::new, |custom_data| custom_data.data.clone());

        let mut namespace_data = custom_data
            .child_tags
            .remove(namespace)
            .and_then(|tag| match tag {
                NbtTag::Compound(compound) => Some(compound),
                _ => None,
            })
            .unwrap_or_default();

        namespace_data.child_tags.insert(key.into(), value);
        custom_data
            .child_tags
            .insert(namespace.into(), NbtTag::Compound(namespace_data));

        self.set_custom_data_component(custom_data);
    }

    fn set_custom_data_component(&mut self, custom_data: NbtCompound) {
        self.set_data_component(CustomDataImpl { data: custom_data });
    }

    pub fn get_custom_data(&self, namespace: &str, key: &str) -> Option<NbtTag> {
        self.custom_data_compound()?
            .get(namespace)?
            .extract_compound()?
            .get(key)
            .cloned()
    }

    pub fn remove_custom_data(&mut self, namespace: &str, key: &str) {
        let Some(mut custom_data) = self
            .get_data_component::<CustomDataImpl>()
            .map(|custom_data| custom_data.data.clone())
        else {
            return;
        };

        let Some(NbtTag::Compound(mut namespace_data)) = custom_data.child_tags.remove(namespace)
        else {
            return;
        };

        namespace_data.child_tags.remove(key);
        if !namespace_data.is_empty() {
            custom_data
                .child_tags
                .insert(namespace.into(), NbtTag::Compound(namespace_data));
        }

        if custom_data.is_empty() {
            self.remove_data_component(DataComponent::CustomData);
        } else {
            self.set_custom_data_component(custom_data);
        }
    }

    #[must_use]
    pub fn has_custom_data(&self, namespace: &str, key: &str) -> bool {
        self.get_custom_data(namespace, key).is_some()
    }

    /// Takes up to `amount` items out of the stack. A stack that gives its last item is
    /// [`Self::EMPTY`] after the call.
    #[must_use]
    pub fn split(&mut self, amount: u8) -> Self {
        let stack = self.copy_with_count(amount.min(self.item_count));
        self.decrement(amount);
        stack
    }

    #[must_use]
    pub fn split_unless_creative(&mut self, gamemode: GameMode, amount: u8) -> Self {
        if gamemode == GameMode::Creative {
            self.copy_with_count(amount.min(self.item_count))
        } else {
            self.split(amount)
        }
    }

    /// Vanilla `ItemStack.copyWithCount`: [`Self::EMPTY`] for an empty stack or a count of 0.
    #[must_use]
    pub fn copy_with_count(&self, count: u8) -> Self {
        if self.is_empty() || count == 0 {
            return Self::EMPTY.clone();
        }
        let mut stack = self.clone();
        stack.uid = ITEM_STACK_ID_GEN.next_id();
        stack.item_count = count;
        stack
    }

    /// Sets the number of items. A count of 0 leaves [`Self::EMPTY`], so that nothing of the last
    /// item stays behind, and an empty stack stays empty.
    ///
    /// Each write of `item_count` outside this type goes through here, [`Self::decrement`] or
    /// [`Self::increment`].
    pub fn set_count(&mut self, count: u8) {
        if count == 0 {
            self.clear();
        } else if !self.is_empty() {
            self.item_count = count;
        }
    }

    pub fn decrement_unless_creative(&mut self, gamemode: GameMode, amount: u8) {
        if gamemode != GameMode::Creative {
            self.decrement(amount);
        }
    }

    pub fn decrement(&mut self, amount: u8) {
        self.set_count(self.item_count.saturating_sub(amount));
    }

    pub fn increment(&mut self, amount: u8) {
        self.set_count(self.item_count.saturating_add(amount));
    }

    /// Completely resets the stack to air
    pub fn clear(&mut self) {
        *self = Self::EMPTY.clone();
    }

    pub fn enchant(&mut self, enchantment: &'static Enchantment, level: i32) {
        if level <= 0 {
            return;
        }
        let level = min(level, MAX_ENCHANTMENT_LEVEL);
        let edited = self.edit_data_component(|data: &mut EnchantmentsImpl| {
            let enchantments = data.enchantment.to_mut();
            match enchantments.iter_mut().find(|(enc, _)| *enc == enchantment) {
                Some((_, old_level)) => *old_level = max(*old_level, level),
                None => enchantments.push((enchantment, level)),
            }
        });
        if edited.is_none() {
            self.set_data_component(EnchantmentsImpl {
                enchantment: Cow::Owned(vec![(enchantment, level)]),
            });
        }
    }

    /// Vanilla `ItemStack.isSameItemSameComponents`: an empty stack reads as air, whatever id is left on it.
    #[must_use]
    pub fn are_items_and_components_equal(&self, other: &Self) -> bool {
        if self.is_empty() || other.is_empty() {
            return self.is_empty() && other.is_empty();
        }
        if self.item != other.item || self.unread != other.unread {
            return false;
        }

        if self.custom_components.len() != other.custom_components.len()
            || self
                .custom_components
                .iter()
                .any(|(id, value)| other.get_custom_component(*id) != Some(value))
        {
            return false;
        }

        if self.patch.len() != other.patch.len() {
            return false;
        }

        for (id, data) in &self.patch {
            let mut not_found = true;
            'out: for (other_id, other_data) in &other.patch {
                if id == other_id {
                    if let (Some(data), Some(other_data)) = (data, other_data) {
                        if !data.equal(other_data.as_ref())
                            || data.saved_form() != other_data.saved_form()
                        {
                            return false;
                        }
                        not_found = false;
                        break 'out;
                    } else if data.is_none() && other_data.is_none() {
                        not_found = false;
                        break 'out;
                    }
                    return false;
                }
            }
            if not_found {
                return false;
            }
        }

        true
    }

    /// Vanilla `ItemStack.matches`: every empty stack is equal to every other empty stack, as
    /// `getCount` is 0 for an empty stack.
    #[must_use]
    pub fn are_equal(&self, other: &Self) -> bool {
        (self.is_empty() && other.is_empty())
            || (self.item_count == other.item_count && self.are_items_and_components_equal(other))
    }

    /// Determines the mining speed for a block based on tool rules.
    /// Direct matches return immediately, tagged blocks are checked separately.
    /// If no match is found, returns the tool's default mining speed or `1.0`.
    #[must_use]
    pub fn get_speed(&self, block: &'static Block) -> f32 {
        // No tool? Use default speed
        if let Some(tool) = self.get_data_component::<ToolImpl>() {
            for rule in tool.rules.iter() {
                // Skip if speed is not set
                let Some(speed) = rule.speed else {
                    continue;
                };
                if rule.blocks.contains(block) {
                    return speed;
                }
            }
            tool.default_mining_speed
        } else {
            1.0
        }
    }

    /// Determines if a tool is valid for block drops based on tool rules.
    /// Direct matches return immediately, while tagged blocks are checked separately.
    #[must_use]
    pub fn is_correct_for_drops(&self, block: &'static Block) -> bool {
        if let Some(tool) = self.get_data_component::<ToolImpl>() {
            for rule in tool.rules.iter() {
                // Skip if speed is not set
                let Some(correct) = rule.correct_for_drops else {
                    continue;
                };
                if rule.blocks.contains(block) {
                    return correct;
                }
            }
        }
        false
    }

    /// Vanilla `ItemStack.CODEC`. `None` for an empty stack or a count outside `1..=99`.
    #[must_use]
    pub fn to_nbt(&self) -> Option<NbtCompound> {
        if self.is_empty() {
            return None;
        }
        if self.item_count > MAX_NBT_COUNT {
            // Vanilla: encode error logged, stack not saved.
            tracing::error!(
                "Not saving {} x{}: count outside 1..={MAX_NBT_COUNT}",
                self.item.registry_key,
                self.item_count
            );
            return None;
        }
        if let Some(record) = self.unknown_record() {
            return Some(record);
        }
        let mut compound = NbtCompound::new();
        compound.put_string("id", self.written_id());
        compound.put_int("count", i32::from(self.item_count));

        let mut tag = NbtCompound::new();
        for (id, data) in &self.patch {
            if !id.is_persistent() {
                continue;
            }
            if let Some(data) = data {
                tag.put(id.to_name(), data.write_data());
            } else {
                let name = '!'.to_string() + id.to_name();
                tag.put(name.as_str(), NbtCompound::new());
            }
        }
        for (id, value) in &self.custom_components {
            if let Some(entry) = crate::dynamic_registries::data_component_type(*id)
                && entry.persistent
            {
                tag.put(entry.name, value.clone());
            }
        }
        self.write_unread_components(&mut tag);
        compound.put_compound("components", tag);
        Some(compound)
    }

    /// Vanilla `ItemStack.CODEC`: the patch is cleaned against the item, as `fromPatch` does.
    #[must_use]
    pub fn read_item_stack(compound: &NbtCompound) -> Option<Self> {
        Self::read_item_stack_with(compound, true)
    }

    /// Vanilla `ItemStackTemplate.MAP_CODEC`: the stack keeps its patch as saved. Only
    /// `ItemStackTemplate.create` cleans a patch, when it builds the stack.
    #[must_use]
    pub fn read_item_stack_raw(compound: &NbtCompound) -> Option<Self> {
        Self::read_item_stack_with(compound, false)
    }

    fn read_item_stack_with(compound: &NbtCompound, clean: bool) -> Option<Self> {
        debug_assert!(
            !is_for_client(),
            "a reader must not see the form of a client"
        );
        let level = nesting::NestingGuard::enter()?;
        let stack = Self::read_item_stack_level(compound, clean);
        if level.is_outermost() && nesting::take_dropped_levels() {
            tracing::warn!(
                "A saved {} holds item stacks nested deeper than {} levels, which do not load",
                compound.get_string("id").unwrap_or("item stack"),
                nesting::MAX_ITEM_NESTING
            );
        }
        stack
    }

    /// [`Self::read_item_stack`] without a partial result: `None` when a component does not load.
    #[must_use]
    pub fn read_whole_item_stack(compound: &NbtCompound) -> Option<Self> {
        partial::whole(|| Self::read_item_stack(compound))
    }

    /// One level of [`Self::read_item_stack_with`]. The stack has the components that load, as the
    /// partial result of vanilla `DataComponentPatch.CODEC`, and keeps the others for the next save.
    fn read_item_stack_level(compound: &NbtCompound, clean: bool) -> Option<Self> {
        // Get ID, which is a string like "minecraft:diamond_sword"
        let Some(full_id) = compound.get_string("id").filter(|id| !id.is_empty()) else {
            // Nothing to keep in an empty compound, which some holders save for an empty slot.
            return compound
                .has("components")
                .then(|| Self::read_unknown(compound))
                .flatten();
        };

        // Remove the "minecraft:" prefix if present
        let registry_key = full_id.strip_prefix("minecraft:").unwrap_or(full_id);

        // Try to get item by registry key
        // The placeholder is not an item that a save can name: such a record stays as it is.
        let item = Item::from_registry_key(registry_key)
            .filter(|item| item.registry_key != crate::dynamic::UNKNOWN_ITEM);
        let Some(item) = item else {
            return Self::read_unknown(compound);
        };
        let components = match compound.get("components") {
            Some(NbtTag::Compound(components)) => Some(components),
            Some(_) => return Self::read_unknown(compound),
            None => None,
        };

        // Vanilla `ItemStack.CODEC`: `count` is within 1..=99, and an absent or invalid one is 1.
        let count = partial::field(compound, "count", |tag| {
            u8::try_from(tag.as_numeric_int()?)
                .ok()
                .filter(|count| (1..=MAX_NBT_COUNT).contains(count))
        })
        .unwrap_or(1);

        // Create the item stack
        let mut item_stack = Self::new(count, item);
        let mut patch = Vec::new();

        // Process any additional data in the components compound
        if let Some(tag) = components {
            for (name, data) in &tag.child_tags {
                let read = |id: DataComponent| {
                    let value = read_saved_component(item.registry_key, id, data)?;
                    Some((id, Some(value)))
                };
                if is_custom_component_name(name) {
                    if !item_stack.read_custom_component(name, data) {
                        item_stack.keep_unread(name, data);
                    }
                    continue;
                }
                // 26.3 has no such component. Vanilla data fixers rewrite these keys before the
                // stack codec runs.
                match &**name {
                    // `MapColorComponentRemovalFix`.
                    "minecraft:map_color" | "!minecraft:map_color" => continue,
                    // `SwingAnimationComponentSplitFix`.
                    "minecraft:swing_animation" | "!minecraft:swing_animation" => {
                        for id in [
                            DataComponent::AttackAnimation,
                            DataComponent::InteractAnimation,
                        ] {
                            if name.starts_with('!') {
                                patch.push((id, None));
                            } else if let Some(entry) = read(id) {
                                patch.push(entry);
                            } else {
                                // Under the new name, which the game replaces.
                                item_stack.keep_unread(id.to_name(), data);
                            }
                        }
                        continue;
                    }
                    _ => {}
                }
                let removed = name.strip_prefix('!');
                let Some(id) = DataComponent::try_from_name(removed.unwrap_or(name)) else {
                    item_stack.keep_unread(name, data);
                    continue;
                };
                if !id.is_persistent() {
                    item_stack.keep_unread(name, data);
                } else if removed.is_some() {
                    patch.push((id, None));
                } else if let Some(entry) = read(id) {
                    patch.push(entry);
                } else {
                    item_stack.keep_unread(name, data);
                }
            }
        }
        item_stack.patch = if clean {
            apply_patch(item, patch)
        } else {
            last_entry_wins(patch)
        };

        Some(item_stack)
    }

    /// Encodes a non-empty stack as vanilla `ItemStackTemplate.MAP_CODEC`.
    #[must_use]
    pub fn write_item_stack_template(&self) -> NbtTag {
        if let Some(record) = self.unknown_record() {
            return NbtTag::Compound(record);
        }
        let mut compound = NbtCompound::new();
        compound.put_string("id", self.written_id());
        if self.item_count != 1 {
            compound.put_int("count", i32::from(self.item_count));
        }

        let mut tag = NbtCompound::new();
        for (id, data) in &self.patch {
            if !id.is_persistent() {
                continue;
            }
            if let Some(data) = data {
                tag.put(id.to_name(), data.write_data());
            } else {
                let name = '!'.to_string() + id.to_name();
                tag.put(name.as_str(), NbtCompound::new());
            }
        }
        for (id, value) in &self.custom_components {
            if let Some(entry) = crate::dynamic_registries::data_component_type(*id)
                && entry.persistent
            {
                tag.put(entry.name, value.clone());
            }
        }
        self.write_unread_components(&mut tag);
        if !tag.child_tags.is_empty() {
            compound.put_compound("components", tag);
        }

        NbtTag::Compound(compound)
    }

    /// Decodes a non-empty stack from vanilla `ItemStackTemplate.CODEC` (compound or item string).
    #[must_use]
    pub fn read_item_stack_template(tag: &NbtTag) -> Option<Self> {
        match tag {
            NbtTag::String(full_id) => {
                let registry_key = full_id.strip_prefix("minecraft:").unwrap_or(full_id);
                let item = Item::from_registry_key(registry_key)
                    .filter(|item| item.registry_key != crate::dynamic::UNKNOWN_ITEM);
                let Some(item) = item else {
                    let mut record = NbtCompound::new();
                    record.put_string("id", full_id.to_string());
                    return Self::read_unknown(&record);
                };
                if item == &Item::AIR {
                    return None;
                }
                Some(Self::new(1, item))
            }
            NbtTag::Compound(compound) => {
                let stack = Self::read_item_stack_raw(compound)?;
                if stack.is_empty() || stack.item_count > 99 {
                    return None;
                }
                Some(stack)
            }
            _ => None,
        }
    }
}

/// The value of a component in the prototype of `item`, vanilla `Item.components()`.
fn default_component(item: &Item, id: DataComponent) -> Option<&'static dyn DataComponentImpl> {
    item.components
        .iter()
        .find_map(|(default_id, value)| (*default_id == id).then_some(*value))
}

/// Whether vanilla `PatchedDataComponentMap` keeps no entry for this value or removal: a value
/// equal to the default of the item, or the removal of a component that the item does not have.
///
/// A value that did not load in full is kept, also when the part that did load is the default:
/// the entry holds the saved form that the next save writes back.
fn is_redundant(item: &Item, id: DataComponent, value: Option<&dyn DataComponentImpl>) -> bool {
    match (default_component(item, id), value) {
        (Some(default), Some(value)) => value.equal(default) && value.saved_form().is_none(),
        (None, None) => true,
        _ => false,
    }
}

/// Reads the saved component `id` of `holder`, which names it in the log. A value that does not
/// load in full keeps its saved form, see [`DataComponentImpl::saved_form`].
#[must_use]
pub fn read_saved_component(
    holder: &'static str,
    id: DataComponent,
    saved: &NbtTag,
) -> Option<Box<dyn DataComponentImpl>> {
    let (value, lost_a_part, entries) =
        partial::in_component(holder, id.to_name(), || read_data(id, saved));
    let value = value?;
    Some(if lost_a_part {
        PartlyRead::new(value, saved.clone(), entries).to_dyn()
    } else {
        value
    })
}

/// Puts one entry into a patch of `item`, as vanilla `PatchedDataComponentMap.applyPatch`: it
/// replaces an earlier entry of the type, and a redundant one only drops the earlier entry.
///
/// A value equal to an earlier one that did not load in full changes nothing, so the earlier
/// entry stays with its saved form.
fn put_patch_entry(
    item: &Item,
    patch: &mut Vec<PatchEntry>,
    id: DataComponent,
    value: Option<Box<dyn DataComponentImpl>>,
) {
    let index = patch.iter().position(|(entry, _)| *entry == id);
    if let (Some(index), Some(new)) = (index, value.as_deref())
        && let Some(old) = patch[index].1.as_deref()
        && new.equal(old)
        && old.saved_form().is_some()
        && new.saved_form().is_none()
    {
        return;
    }
    match (index, is_redundant(item, id, value.as_deref())) {
        (Some(index), false) => patch[index].1 = value,
        (Some(index), true) => {
            patch.remove(index);
        }
        (None, false) => patch.push((id, value)),
        (None, true) => {}
    }
}

/// Vanilla `PatchedDataComponentMap.fromPatch`: `patch` cleaned against the components of `item`.
#[must_use]
pub fn apply_patch(item: &Item, patch: Vec<PatchEntry>) -> Vec<PatchEntry> {
    let mut cleaned = Vec::with_capacity(patch.len());
    for (id, value) in patch {
        put_patch_entry(item, &mut cleaned, id, value);
    }
    cleaned
}

/// A decoded `DataComponentPatch` is a map, so a later entry for a type replaces an earlier one.
fn last_entry_wins(patch: Vec<PatchEntry>) -> Vec<PatchEntry> {
    let mut kept: Vec<PatchEntry> = Vec::with_capacity(patch.len());
    for (id, value) in patch {
        match kept.iter_mut().find(|(entry_id, _)| *entry_id == id) {
            Some(entry) => entry.1 = value,
            None => kept.push((id, value)),
        }
    }
    kept
}

/// Whether a component name of a save is outside `minecraft`, so it names a mod component type.
pub(crate) fn is_custom_component_name(name: &str) -> bool {
    let name = name.strip_prefix('!').unwrap_or(name);
    name.split_once(':')
        .is_some_and(|(namespace, _)| namespace != "minecraft")
}

impl From<&RecipeResultStruct> for ItemStack {
    fn from(value: &RecipeResultStruct) -> Self {
        Self::new(
            value.count,
            Item::from_registry_key(value.id.strip_prefix("minecraft:").unwrap_or(value.id))
                .unwrap_or(&Item::AIR),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::data_component::DataComponent;
    use crate::data_component_impl::{
        CustomDataImpl, CustomNameImpl, DamageImpl, DataComponentImpl, EnchantmentsImpl,
        ItemNameImpl, LoreImpl, MapDecorationsImpl, UnbreakableImpl,
    };
    use pumpkin_nbt::Nbt;
    use pumpkin_nbt::deserializer::NbtReadHelperJava;
    use std::io::Cursor;

    /// Helper: creates a fresh Iron Sword (max_damage 250, damage 0).
    fn iron_sword() -> ItemStack {
        ItemStack::new(1, &Item::IRON_SWORD)
    }

    fn stack_nbt(count: Option<NbtTag>) -> NbtCompound {
        let mut nbt = NbtCompound::new();
        nbt.put_string("id", "minecraft:stone".to_string());
        if let Some(count) = count {
            nbt.put("count", count);
        }
        nbt
    }

    /// Vanilla `ItemStack.CODEC`: `/summon item ~ ~ ~ {Item:{id:"stone"}}` is one stone.
    #[test]
    fn missing_count_reads_as_one() {
        let stack = ItemStack::read_item_stack(&stack_nbt(None));
        assert_eq!(stack.map(|stack| stack.item_count), Some(1));
    }

    #[test]
    fn count_accepts_any_numeric_tag() {
        let stack = ItemStack::read_item_stack(&stack_nbt(Some(NbtTag::Byte(5))));
        assert_eq!(stack.map(|stack| stack.item_count), Some(5));
    }

    /// The partial result of vanilla `ItemStack.CODEC` leaves out the count.
    #[test]
    fn count_outside_one_to_ninety_nine_reads_as_one() {
        for count in [0, 100, 300, -1] {
            let nbt = stack_nbt(Some(NbtTag::Int(count)));
            assert!(
                ItemStack::read_whole_item_stack(&nbt).is_none(),
                "count {count} was accepted"
            );
            let stack = ItemStack::read_item_stack(&nbt);
            assert_eq!(stack.map(|stack| stack.item_count), Some(1));
        }
    }

    #[test]
    fn count_outside_one_to_ninety_nine_is_not_saved() {
        assert!(ItemStack::new(100, &Item::STONE).to_nbt().is_none());
        assert!(ItemStack::new(0, &Item::STONE).to_nbt().is_none());
        assert!(ItemStack::EMPTY.to_nbt().is_none());
        let nbt = ItemStack::new(99, &Item::STONE).to_nbt().expect("99 saves");
        assert_eq!(
            ItemStack::read_item_stack(&nbt).map(|stack| stack.item_count),
            Some(99)
        );
    }

    #[test]
    fn items_with_different_components_are_not_equal_in_either_direction() {
        let plain = ItemStack::new(1, &Item::COAL);

        let mut customized = ItemStack::new(1, &Item::COAL);
        customized
            .patch
            .push((DataComponent::Unbreakable, Some(UnbreakableImpl.to_dyn())));

        assert!(!plain.are_items_and_components_equal(&customized));
        assert!(!customized.are_items_and_components_equal(&plain));
        assert!(customized.are_items_and_components_equal(&customized.clone()));
    }

    /// Vanilla reads a stack with the count 0 as air, whatever id is left on it.
    #[test]
    fn empty_stack_with_a_leftover_id_is_air() {
        let mut used_up = ItemStack::new(1, &Item::COAL);
        used_up.item_count = 0;
        let coal = ItemStack::new(1, &Item::COAL);

        assert!(!used_up.are_items_and_components_equal(&coal));
        assert!(!coal.are_items_and_components_equal(&used_up));
        assert!(used_up.are_items_and_components_equal(ItemStack::EMPTY));
        assert_eq!(used_up.get_item(), &Item::AIR);
        assert!(!used_up.has_data_component(DataComponent::MaxStackSize));
        assert!(
            used_up
                .get_data_component::<crate::data_component_impl::MaxStackSizeImpl>()
                .is_none()
        );
    }

    /// Nothing of the item, its components or its raw parts stays when the last item leaves.
    #[test]
    fn a_stack_that_gives_its_last_item_is_the_empty_stack() {
        let filled = || {
            let mut stack = ItemStack::new(3, &Item::DIAMOND_SWORD);
            stack.set_custom_name("blade".to_owned());
            stack.set_custom_component(9, NbtTag::Int(1));
            stack.unread.keep("gone:charge", NbtTag::Int(1));
            stack
        };
        type Take = fn(&mut ItemStack) -> u8;
        let ways: [(&str, Take); 9] = [
            ("split", |stack| stack.split(3).item_count),
            ("split above the count", |stack| stack.split(64).item_count),
            ("split_off", |stack| stack.split_off(3).item_count),
            ("split_unless_creative", |stack| {
                stack
                    .split_unless_creative(GameMode::Survival, 3)
                    .item_count
            }),
            ("decrement", |stack| {
                stack.decrement(3);
                3
            }),
            ("decrement above the count", |stack| {
                stack.decrement(64);
                3
            }),
            ("decrement_unless_creative", |stack| {
                stack.decrement_unless_creative(GameMode::Survival, 3);
                3
            }),
            ("set_count", |stack| {
                stack.set_count(0);
                3
            }),
            ("copy_with_count", |stack| {
                *stack = stack.copy_with_count(0);
                3
            }),
        ];
        for (name, take) in ways {
            let mut stack = filled();
            assert_eq!(take(&mut stack), 3, "{name}");
            assert_eq!(stack.item_count, 0, "{name}");
            assert_eq!(stack.item, &Item::AIR, "{name}");
            assert!(stack.patch.is_empty(), "{name}");
            assert!(stack.custom_components.is_empty(), "{name}");
            assert!(stack.unread.is_empty(), "{name}");

            stack.increment(2);
            stack.set_count(5);
            assert_eq!(stack.item_count, 0, "{name}: an empty stack does not grow");
        }
        assert_eq!(ItemStack::new(0, &Item::COAL).item, &Item::AIR);
        let transmuted = filled().transmute_copy(&Item::IRON_SWORD, 0);
        assert_eq!(transmuted.item, &Item::AIR);
    }

    #[test]
    fn a_split_keeps_the_components_on_both_parts() {
        let mut stack = ItemStack::new(5, &Item::DIAMOND);
        stack.set_custom_name("gem".to_owned());
        let part = stack.split(2);
        assert_eq!((part.item_count, stack.item_count), (2, 3));
        assert!(part.has_custom_name() && stack.has_custom_name());
        assert_ne!(part.uid, stack.uid);
    }

    #[test]
    fn custom_data_sets_and_reads_typed_values() {
        let mut stack = ItemStack::new(1, &Item::WOODEN_AXE);

        stack.set_custom_data("test_plugin", "marker", NbtTag::Byte(1));
        stack.set_custom_data("test_plugin", "mode", NbtTag::String("pos1".into()));
        stack.set_custom_data(
            "test_plugin",
            "payload",
            NbtTag::ByteArray(vec![0, 1, 127, -128, -1].into()),
        );

        assert_eq!(
            stack.get_custom_data("test_plugin", "marker"),
            Some(NbtTag::Byte(1))
        );
        assert_eq!(
            stack.get_custom_data("test_plugin", "mode"),
            Some(NbtTag::String("pos1".into()))
        );
        assert_eq!(
            stack.get_custom_data("test_plugin", "payload"),
            Some(NbtTag::ByteArray(vec![0, 1, 127, -128, -1].into()))
        );
        assert!(stack.has_custom_data("test_plugin", "marker"));
    }

    #[test]
    fn custom_data_sets_and_reads_full_nbt_tags() {
        let mut stack = ItemStack::new(1, &Item::WOODEN_AXE);
        let mut compound = NbtCompound::new();
        compound.child_tags.insert("byte".into(), NbtTag::Byte(1));
        compound.child_tags.insert("short".into(), NbtTag::Short(2));
        compound.child_tags.insert("int".into(), NbtTag::Int(3));
        compound.child_tags.insert("long".into(), NbtTag::Long(4));
        compound
            .child_tags
            .insert("float".into(), NbtTag::Float(5.0));
        compound
            .child_tags
            .insert("double".into(), NbtTag::Double(6.0));
        compound
            .child_tags
            .insert("string".into(), NbtTag::String("value".into()));
        compound.child_tags.insert(
            "list".into(),
            NbtTag::List(vec![NbtTag::Int(1), NbtTag::Int(2)]),
        );
        compound
            .child_tags
            .insert("byte_array".into(), NbtTag::ByteArray(vec![1, 2].into()));
        compound
            .child_tags
            .insert("int_array".into(), NbtTag::IntArray(vec![3, 4]));
        compound
            .child_tags
            .insert("long_array".into(), NbtTag::LongArray(vec![5, 6]));

        let tag = NbtTag::Compound(compound);
        stack.set_custom_data("test_plugin", "full", tag.clone());

        assert_eq!(stack.get_custom_data("test_plugin", "full"), Some(tag));
    }

    #[test]
    fn custom_data_preserves_sibling_namespaces_and_keys() {
        let mut stack = ItemStack::new(1, &Item::WOODEN_AXE);

        stack.set_custom_data("test_plugin", "marker", NbtTag::Byte(1));
        stack.set_custom_data("test_plugin", "mode", NbtTag::String("pos1".into()));
        stack.set_custom_data("other_plugin", "flag", NbtTag::Byte(1));
        stack.set_custom_data("test_plugin", "marker", NbtTag::Byte(0));

        assert_eq!(
            stack.get_custom_data("test_plugin", "marker"),
            Some(NbtTag::Byte(0))
        );
        assert_eq!(
            stack.get_custom_data("test_plugin", "mode"),
            Some(NbtTag::String("pos1".into()))
        );
        assert_eq!(
            stack.get_custom_data("other_plugin", "flag"),
            Some(NbtTag::Byte(1))
        );
    }

    #[test]
    fn remove_custom_data_removes_only_target_key_and_cleans_empty_component() {
        let mut stack = ItemStack::new(1, &Item::WOODEN_AXE);

        stack.set_custom_data("test_plugin", "marker", NbtTag::Byte(1));
        stack.set_custom_data("test_plugin", "mode", NbtTag::String("pos1".into()));
        stack.set_custom_data("other_plugin", "flag", NbtTag::Byte(1));

        stack.remove_custom_data("test_plugin", "marker");
        assert!(!stack.has_custom_data("test_plugin", "marker"));
        assert_eq!(
            stack.get_custom_data("test_plugin", "mode"),
            Some(NbtTag::String("pos1".into()))
        );
        assert_eq!(
            stack.get_custom_data("other_plugin", "flag"),
            Some(NbtTag::Byte(1))
        );
        assert!(stack.get_data_component::<CustomDataImpl>().is_some());

        stack.remove_custom_data("test_plugin", "mode");
        stack.remove_custom_data("other_plugin", "flag");
        assert!(stack.get_data_component::<CustomDataImpl>().is_none());
    }

    #[test]
    fn custom_data_preserves_other_item_components() {
        let mut stack = ItemStack::new(1, &Item::WOODEN_AXE);
        stack.patch.push((
            DataComponent::CustomName,
            Some(
                CustomNameImpl {
                    name: pumpkin_util::text::TextComponent::text("Marked Item"),
                }
                .to_dyn(),
            ),
        ));
        stack
            .patch
            .push((DataComponent::Unbreakable, Some(UnbreakableImpl.to_dyn())));

        stack.set_custom_data("test_plugin", "marker", NbtTag::Byte(1));
        stack.remove_custom_data("test_plugin", "missing");

        assert!(stack.get_data_component::<CustomNameImpl>().is_some());
        assert!(stack.get_data_component::<UnbreakableImpl>().is_some());
        assert_eq!(
            stack.get_custom_data("test_plugin", "marker"),
            Some(NbtTag::Byte(1))
        );
    }

    #[test]
    fn lore_can_be_set_and_appended() {
        let mut stack = ItemStack::new(1, &Item::WOODEN_AXE);
        stack.set_lore(vec![pumpkin_util::text::TextComponent::text("First line")]);
        stack.add_lore(pumpkin_util::text::TextComponent::text("Second line"));

        let lore = stack
            .get_data_component::<LoreImpl>()
            .expect("lore component should be present");
        assert_eq!(lore.lines.len(), 2);
        assert_eq!(lore.lines[0].clone().get_text(), "First line");
        assert_eq!(lore.lines[1].clone().get_text(), "Second line");
    }

    #[test]
    fn custom_data_survives_item_stack_nbt_roundtrip() {
        let mut stack = ItemStack::new(1, &Item::WOODEN_AXE);
        stack.set_custom_data("test_plugin", "marker", NbtTag::Byte(1));
        stack.set_custom_data("test_plugin", "mode", NbtTag::String("pos1".into()));
        stack
            .patch
            .push((DataComponent::Unbreakable, Some(UnbreakableImpl.to_dyn())));

        let compound = stack.to_nbt().expect("stack saves");
        let decoded = ItemStack::read_item_stack(&compound).expect("stack should decode");

        assert_eq!(
            decoded.get_custom_data("test_plugin", "marker"),
            Some(NbtTag::Byte(1))
        );
        assert_eq!(
            decoded.get_custom_data("test_plugin", "mode"),
            Some(NbtTag::String("pos1".into()))
        );
        assert!(decoded.get_data_component::<UnbreakableImpl>().is_some());
    }

    #[test]
    fn translated_item_name_survives_item_stack_nbt_roundtrip() {
        let mut stack = ItemStack::new(1, &Item::FILLED_MAP);
        stack.patch.push((
            DataComponent::ItemName,
            Some(ItemNameImpl::translatable(Cow::Borrowed("filled_map.mansion")).to_dyn()),
        ));

        let compound = stack.to_nbt().expect("stack saves");
        let decoded = ItemStack::read_item_stack(&compound).expect("stack should decode");

        assert_eq!(
            decoded
                .get_data_component::<ItemNameImpl>()
                .expect("item name should decode")
                .name,
            "filled_map.mansion"
        );
    }

    #[test]
    fn map_decorations_survives_item_stack_nbt_roundtrip() {
        let mut stack = ItemStack::new(1, &Item::FILLED_MAP);
        stack.patch.push((
            DataComponent::MapDecorations,
            Some(MapDecorationsImpl.to_dyn()),
        ));

        let compound = stack.to_nbt().expect("stack saves");
        let bytes = Nbt::new(String::new(), compound).try_write().unwrap();
        let mut reader = NbtReadHelperJava::new(Cursor::new(bytes.as_ref()));
        let decoded = Nbt::read(&mut reader).expect("written item stack should re-read");
        let components = decoded
            .root_tag
            .get_compound("components")
            .expect("components compound should survive");

        assert!(matches!(
            components.get("minecraft:map_decorations"),
            Some(NbtTag::Compound(_))
        ));
    }

    // ── damage_item ───────────────────────────────────────────────

    #[test]
    fn damage_zero_amount_is_noop() {
        let mut stack = iron_sword();
        assert_eq!(stack.damage_item(0), DamageResult::Untouched);
        assert_eq!(stack.get_damage(), 0);
    }

    #[test]
    fn damage_negative_amount_is_noop() {
        let cases: &[i32] = &[-1, -5, -10, -100];
        for &amount in cases {
            let mut stack = iron_sword();
            assert_eq!(
                stack.damage_item(amount),
                DamageResult::Untouched,
                "expected no damage for amount={amount}"
            );
            assert_eq!(stack.get_damage(), 0, "damage mismatch for amount={amount}");
        }
    }

    #[test]
    fn damage_non_damageable_item_is_noop() {
        // AIR has no MaxDamage component.
        let mut stack = ItemStack::new(1, &Item::AIR);
        assert_eq!(stack.damage_item(1), DamageResult::Untouched);
    }

    #[test]
    fn damage_unbreakable_item_is_noop() {
        let cases: &[i32] = &[1, 5, 10, 100, 250];
        for &amount in cases {
            let mut stack = iron_sword();
            stack
                .patch
                .push((DataComponent::Unbreakable, Some(UnbreakableImpl.to_dyn())));
            assert_eq!(
                stack.damage_item(amount),
                DamageResult::Untouched,
                "expected no damage for unbreakable item, amount={amount}"
            );
            assert_eq!(
                stack.get_damage(),
                0,
                "damage mismatch for unbreakable item, amount={amount}"
            );
        }
    }

    #[test]
    fn damage_increases_damage_value() {
        // Without Unbreaking, every point of damage is applied.
        // Each sub-array is (amount, expected_damage); each case gets a fresh iron_sword.
        let cases: &[(i32, i32)] = &[(1, 1), (5, 5), (10, 10), (100, 100), (249, 249)];
        for &(amount, expected) in cases {
            let mut stack = iron_sword();
            assert_eq!(
                stack.damage_item(amount),
                DamageResult::Damaged,
                "expected damage_item to return Damaged for amount={amount}"
            );
            assert_eq!(
                stack.get_damage(),
                expected,
                "damage mismatch for amount={amount}"
            );
        }
    }

    #[test]
    fn damage_accumulates() {
        // Each entry: (first_amount, second_amount, expected_total)
        let cases: &[(i32, i32, i32)] = &[(100, 50, 150), (10, 20, 30), (1, 1, 2), (50, 100, 150)];
        for &(first, second, expected) in cases {
            let mut stack = iron_sword();
            let _ = stack.damage_item(first);
            let _ = stack.damage_item(second);
            assert_eq!(
                stack.get_damage(),
                expected,
                "accumulated damage mismatch for first={first}, second={second}"
            );
        }
    }

    #[test]
    fn damage_breaks_item_when_exceeding_max() {
        // Iron Sword max_damage = 250; any amount >= 250 should destroy it.
        let cases: &[i32] = &[250, 260, 300, 1000];
        for &amount in cases {
            let mut stack = iron_sword();
            assert_eq!(
                stack.damage_item(amount),
                DamageResult::Broken,
                "expected item to break for amount={amount}"
            );
            assert!(
                stack.is_empty(),
                "item should be destroyed for amount={amount}"
            );
        }
    }

    #[test]
    fn damage_item_changes_component_equality() {
        let mut stack = iron_sword();
        let original = stack.clone();
        assert_eq!(stack.damage_item(1), DamageResult::Damaged);
        assert!(
            !stack.are_equal(&original),
            "durability patch must differ so inventory sync sends SET_SLOT"
        );
        assert_eq!(stack.get_damage(), 1);
    }

    /// `MutableDataComponentHolder` on `ItemStack`: `get`, `set`, `remove` and `has` of a
    /// component, over the default of the item.
    #[test]
    fn a_component_is_set_read_and_removed_over_the_default_of_the_item() {
        let damage = |stack: &ItemStack| stack.get_data_component::<DamageImpl>().map(|d| d.damage);
        let mut stack = iron_sword();
        assert_eq!(damage(&stack), Some(0));

        stack.set_data_component(DamageImpl { damage: 7 });
        assert_eq!(damage(&stack), Some(7));
        assert!(stack.has_data_component(DataComponent::Damage));

        // The removal hides the default of the item.
        stack.remove_data_component(DataComponent::Damage);
        assert_eq!(damage(&stack), None);
        assert!(!stack.has_data_component(DataComponent::Damage));

        // A value equal to the default drops the override, as `ItemStack#set` does.
        stack.set_data_component(DamageImpl { damage: 0 });
        assert_eq!(damage(&stack), Some(0));
        assert!(stack.patch.is_empty());
    }

    #[test]
    fn damage_breaks_single_item_to_empty() {
        let mut stack = iron_sword();
        let _ = stack.damage_item(300);
        assert!(stack.is_empty());
        assert_eq!(stack.item_count, 0);
    }

    // ── repair_item ──────────────────────────────────────────────────

    #[test]
    fn repair_zero_amount_is_noop() {
        let initial_damages: &[i32] = &[1, 5, 10, 100, 249];
        for &initial in initial_damages {
            let mut stack = iron_sword();
            stack.set_damage(initial);
            assert_eq!(
                stack.repair_item(0),
                0,
                "repair(0) should return 0 for initial={initial}"
            );
            assert_eq!(
                stack.get_damage(),
                initial,
                "damage should be unchanged for initial={initial}"
            );
        }
    }

    #[test]
    fn repair_negative_amount_is_noop() {
        let cases: &[i32] = &[-1, -5, -10, -100];
        for &amount in cases {
            let mut stack = iron_sword();
            stack.set_damage(10);
            assert_eq!(
                stack.repair_item(amount),
                0,
                "repair({amount}) should return 0"
            );
            assert_eq!(
                stack.get_damage(),
                10,
                "damage should be unchanged for repair({amount})"
            );
        }
    }

    #[test]
    fn repair_undamaged_item_is_noop() {
        let amounts: &[i32] = &[1, 5, 10, 100];
        for &amount in amounts {
            let mut stack = iron_sword();
            assert_eq!(
                stack.repair_item(amount),
                0,
                "repair({amount}) on undamaged item should return 0"
            );
            assert_eq!(
                stack.get_damage(),
                0,
                "undamaged item should remain at 0 after repair({amount})"
            );
        }
    }

    #[test]
    fn repair_partial() {
        // Each entry: (initial_damage, repair_amount, expected_repaired, expected_remaining)
        let cases: &[(i32, i32, i32, i32)] = &[
            (20, 8, 8, 12),
            (50, 25, 25, 25),
            (100, 30, 30, 70),
            (249, 1, 1, 248),
        ];
        for &(initial, repair, exp_repaired, exp_remaining) in cases {
            let mut stack = iron_sword();
            stack.set_damage(initial);
            let repaired = stack.repair_item(repair);
            assert_eq!(
                repaired, exp_repaired,
                "repaired amount mismatch for initial={initial}, repair={repair}"
            );
            assert_eq!(
                stack.get_damage(),
                exp_remaining,
                "remaining damage mismatch for initial={initial}, repair={repair}"
            );
        }
    }

    #[test]
    fn repair_capped_at_current_damage() {
        // Each entry: (initial_damage, repair_amount); repair exceeds damage, so repaired == initial.
        let cases: &[(i32, i32)] = &[(5, 6), (5, 100), (10, 11), (100, 200)];
        for &(initial, repair) in cases {
            let mut stack = iron_sword();
            stack.set_damage(initial);
            let repaired = stack.repair_item(repair);
            assert_eq!(
                repaired, initial,
                "repaired amount mismatch for initial={initial}, repair={repair}"
            );
            assert_eq!(
                stack.get_damage(),
                0,
                "damage should be 0 after over-repair for initial={initial}"
            );
        }
    }

    #[test]
    fn repair_fully_clears_damage_component() {
        let mut stack = iron_sword();
        stack.set_damage(10);
        stack.repair_item(10);
        assert_eq!(stack.get_damage(), 0);
        // set_damage(0) removes the Damage patch entry.
        assert!(
            !stack
                .patch
                .iter()
                .any(|(id, _)| *id == DataComponent::Damage)
        );
    }

    // ── stacked item breaking ────────────────────────────────────────

    #[test]
    fn damage_stacked_item_breaks_one_and_resets_durability() {
        // Two Iron Swords (max_damage 250) at damage 249 — one hit away from breaking.
        // Without Unbreaking the damage roll is always applied, so this is deterministic.
        let mut stack = ItemStack::new(2, &Item::IRON_SWORD);
        stack.set_damage(249);

        let result = stack.damage_item(1);

        assert_eq!(
            result,
            DamageResult::Broken,
            "stacked item at max damage should return Broken"
        );
        assert_eq!(stack.item_count, 1, "stack count should drop from 2 to 1");
        assert_eq!(
            stack.get_damage(),
            0,
            "remaining sword's durability should reset to 0 after breaking"
        );
        assert!(
            !stack.is_empty(),
            "one sword should still remain in the stack"
        );
    }

    // ── weapon category predicates ───────────────────────────────────

    /// 2-durability combat weapons (axes/pickaxes/shovels/hoes) must match their category predicate.
    #[test]
    fn weapon_categories_identify_2_cost_items() {
        // Items that should have is_axe / is_pickaxe / is_shovel / is_hoe = true.
        let axes: &[&Item] = &[
            &Item::WOODEN_AXE,
            &Item::STONE_AXE,
            &Item::IRON_AXE,
            &Item::GOLDEN_AXE,
            &Item::DIAMOND_AXE,
            &Item::NETHERITE_AXE,
        ];
        let pickaxes: &[&Item] = &[
            &Item::WOODEN_PICKAXE,
            &Item::STONE_PICKAXE,
            &Item::IRON_PICKAXE,
            &Item::GOLDEN_PICKAXE,
            &Item::DIAMOND_PICKAXE,
            &Item::NETHERITE_PICKAXE,
        ];
        let shovels: &[&Item] = &[
            &Item::WOODEN_SHOVEL,
            &Item::STONE_SHOVEL,
            &Item::IRON_SHOVEL,
            &Item::GOLDEN_SHOVEL,
            &Item::DIAMOND_SHOVEL,
            &Item::NETHERITE_SHOVEL,
        ];
        let hoes: &[&Item] = &[
            &Item::WOODEN_HOE,
            &Item::STONE_HOE,
            &Item::IRON_HOE,
            &Item::GOLDEN_HOE,
            &Item::DIAMOND_HOE,
            &Item::NETHERITE_HOE,
        ];

        for item in axes {
            let stack = ItemStack::new(1, item);
            assert!(stack.is_axe(), "{} should be an axe", item.registry_key);
            assert!(
                !stack.is_sword(),
                "{} should not be a sword",
                item.registry_key
            );
        }
        for item in pickaxes {
            let stack = ItemStack::new(1, item);
            assert!(
                stack.is_pickaxe(),
                "{} should be a pickaxe",
                item.registry_key
            );
        }
        for item in shovels {
            let stack = ItemStack::new(1, item);
            assert!(
                stack.is_shovel(),
                "{} should be a shovel",
                item.registry_key
            );
        }
        for item in hoes {
            let stack = ItemStack::new(1, item);
            assert!(stack.is_hoe(), "{} should be a hoe", item.registry_key);
        }

        // Swords should cost 1, so they must NOT match any 2-cost predicate.
        let swords: &[&Item] = &[
            &Item::IRON_SWORD,
            &Item::DIAMOND_SWORD,
            &Item::NETHERITE_SWORD,
        ];
        for item in swords {
            let stack = ItemStack::new(1, item);
            assert!(stack.is_sword(), "{} should be a sword", item.registry_key);
            assert!(
                !stack.is_axe(),
                "{} should not be an axe",
                item.registry_key
            );
            assert!(
                !stack.is_pickaxe(),
                "{} should not be a pickaxe",
                item.registry_key
            );
        }
    }

    // ── Unbreaking (statistical) ─────────────────────────────────────

    /// Helper: iron sword with Unbreaking at `level`.
    fn with_unbreaking(item: &'static Item, level: i32) -> ItemStack {
        let mut s = ItemStack::new(1, item);
        s.patch.push((
            DataComponent::Enchantments,
            Some(
                EnchantmentsImpl {
                    enchantment: std::borrow::Cow::Owned(vec![(&Enchantment::UNBREAKING, level)]),
                }
                .to_dyn(),
            ),
        ));
        s
    }

    /// Unbreaking III tool: 25% apply probability. 4 000 trials, expect ~1 000 hits (window 865–1135).
    /// ±5σ confidence window ensures regressions are caught; CI-safe and statistically meaningful.
    /// Note: uses thread-local rand::random().
    /// Could be made fully deterministic by refactoring should_apply_durability_damage_with to accept RNG parameter.
    #[test]
    fn unbreaking_iii_tool_applies_roughly_25_percent_of_hits() {
        let mut stack = with_unbreaking(&Item::NETHERITE_PICKAXE, 3);
        let mut applied: u32 = 0;
        for _ in 0..4_000 {
            if stack.damage_item(1) != DamageResult::Untouched {
                applied += 1;
            }
        }
        assert!(
            (865..=1_135).contains(&applied),
            "Unbreaking III tool: expected ~1 000 applications in 4 000 trials, got {applied}"
        );
    }

    /// Unbreaking III armor: 70% apply probability. 500 trials, expect ~350 hits (window 300–400).
    /// See tool test notes on thread-local RNG; refactor would allow full determinism via seeded RNG parameter.
    #[test]
    fn unbreaking_iii_armor_applies_roughly_70_percent_of_hits() {
        let mut stack = with_unbreaking(&Item::DIAMOND_CHESTPLATE, 3);
        let mut applied: u32 = 0;
        for _ in 0..500 {
            if stack.damage_item(1) != DamageResult::Untouched {
                applied += 1;
            }
        }
        // ~350 expected with 70% probability, ±5σ confidence (300–400 window, ~99.7% non-flaky).
        assert!(
            (300..=400).contains(&applied),
            "Unbreaking III armor: expected ~350 applications in 500 trials, got {applied}"
        );
    }

    // ── enchant ──────────────────────────────────────────────────────

    fn enchantments_entry_count(stack: &ItemStack) -> usize {
        stack
            .patch
            .iter()
            .filter(|(id, _)| *id == DataComponent::Enchantments)
            .count()
    }

    fn held_enchantments(stack: &ItemStack) -> Vec<(&'static str, i32)> {
        stack
            .get_data_component::<EnchantmentsImpl>()
            .expect("the removed component must have been replaced")
            .enchantment
            .iter()
            .map(|(enchantment, level)| (enchantment.registry_key, *level))
            .collect()
    }

    #[test]
    fn enchanting_over_a_removed_enchantments_component_replaces_it() {
        let mut stack = iron_sword();
        stack.enchant(&Enchantment::SHARPNESS, 1);
        stack.remove_data_component(DataComponent::Enchantments);

        stack.enchant(&Enchantment::SHARPNESS, 3);
        stack.enchant(&Enchantment::UNBREAKING, 2);

        assert_eq!(
            enchantments_entry_count(&stack),
            1,
            "enchanting must not push a second entry"
        );
        assert_eq!(
            held_enchantments(&stack),
            vec![
                (Enchantment::SHARPNESS.registry_key, 3),
                (Enchantment::UNBREAKING.registry_key, 2)
            ]
        );
        assert!(stack.has_enchantments());
    }

    #[test]
    fn adding_an_enchantment_over_a_removed_component_replaces_it() {
        let mut stack = iron_sword();
        stack.add_enchantment(&Enchantment::SHARPNESS, 1);
        stack.remove_data_component(DataComponent::Enchantments);

        stack.add_enchantment(&Enchantment::SHARPNESS, 3);
        stack.add_enchantment(&Enchantment::UNBREAKING, 2);

        assert_eq!(
            enchantments_entry_count(&stack),
            1,
            "adding an enchantment must not push a second entry"
        );
        assert_eq!(
            held_enchantments(&stack),
            vec![
                (Enchantment::SHARPNESS.registry_key, 3),
                (Enchantment::UNBREAKING.registry_key, 2)
            ]
        );
        assert!(stack.has_enchantments());
    }

    // ── set_damage ───────────────────────────────────────────────────

    #[test]
    fn set_damage_negative_clamps_to_zero() {
        let cases: &[i32] = &[-1, -10, -100, i32::MIN];
        for &amount in cases {
            let mut stack = iron_sword();
            stack.set_damage(amount);
            assert_eq!(
                stack.get_damage(),
                0,
                "damage should clamp to 0 for set_damage({amount})"
            );
        }
    }

    #[test]
    fn data_component_metadata_matches_vanilla_26_3() {
        // In vanilla 26.3, only minecraft:damage ignores swap animation
        assert!(DataComponent::Damage.ignore_swap_animation());
        assert!(!DataComponent::MaxDamage.ignore_swap_animation());
        assert!(!DataComponent::CustomData.ignore_swap_animation());

        // In vanilla 26.3, exactly 3 components are transient:
        // creative_slot_lock, additional_trade_cost, and map_post_processing
        assert!(DataComponent::CreativeSlotLock.is_transient());
        assert!(!DataComponent::CreativeSlotLock.is_persistent());

        assert!(DataComponent::AdditionalTradeCost.is_transient());
        assert!(!DataComponent::AdditionalTradeCost.is_persistent());

        assert!(DataComponent::MapPostProcessing.is_transient());
        assert!(!DataComponent::MapPostProcessing.is_persistent());

        // Other components must be persistent
        assert!(DataComponent::Damage.is_persistent());
        assert!(DataComponent::CustomName.is_persistent());
        assert!(DataComponent::Enchantments.is_persistent());
    }

    #[test]
    fn transient_components_are_omitted_from_nbt_saving() {
        let mut stack = ItemStack::new(1, &Item::DIAMOND_SWORD);
        // Add a transient component and a persistent component
        stack.patch.push((
            DataComponent::AdditionalTradeCost,
            Some(crate::data_component_impl::AdditionalTradeCostImpl { cost: 0 }.to_dyn()),
        ));
        stack.patch.push((
            DataComponent::Damage,
            Some(DamageImpl { damage: 10 }.to_dyn()),
        ));

        let compound = stack.to_nbt().expect("stack saves");

        let components = compound
            .get_compound("components")
            .expect("components compound missing");

        assert!(
            !components.has("minecraft:additional_trade_cost"),
            "transient component must not be saved to NBT"
        );
        assert!(
            components.has("minecraft:damage"),
            "persistent component must be saved to NBT"
        );

        // Verify round-trip does not contain transient component
        let loaded = ItemStack::read_item_stack(&compound).expect("failed to load item stack");
        assert_eq!(loaded.patch.len(), 1);
        assert_eq!(loaded.patch[0].0, DataComponent::Damage);
    }

    #[test]
    fn damage_item_without_breaking_clamps_before_break() {
        let mut trident = ItemStack::new(1, &Item::TRIDENT);
        assert_eq!(trident.get_max_damage(), Some(250));

        assert_eq!(
            trident.damage_item_without_breaking(300),
            DamageResult::Damaged
        );
        assert_eq!(trident.get_damage(), 249);
        assert_eq!(trident.item_count, 1);
        assert!(trident.next_damage_will_break());

        assert_eq!(
            trident.damage_item_without_breaking(1),
            DamageResult::Untouched
        );
        assert_eq!(trident.get_damage(), 249);
    }
}

#[cfg(test)]
#[path = "ironpumpkin_tests.rs"]
mod ironpumpkin_tests;
