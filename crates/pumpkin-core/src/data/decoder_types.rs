//! The decoder registries of the data pack elements whose `type` a mod can name, and the traits
//! of the behaviours that the decoders return.
//!
//! A decoder gets the whole JSON object of the element, `type` included. The host reads the common
//! fields of vanilla, which each trait names; the decoder reads the rest.
//!
//! The registries close with the content registries, after the last `RegisterEvent`.

use std::{
    any::Any,
    sync::{Arc, LazyLock},
};

use pumpkin_data::item_stack::ItemStack;
use pumpkin_util::{decoder_registry::DecoderRegistry, math::vector3::Vector3};

use crate::{
    entity::EntityBase,
    world::{World, loot::modifiers::LootContext},
};

/// The criterion conditions of a mod trigger (`CriterionTriggerInstance`). The fire call of the
/// trigger hands the instance to a closure of the mod, which downcasts it.
///
/// The host reads `player`.
pub trait TriggerInstance: Any + Send + Sync {}

impl dyn TriggerInstance {
    /// The instance as a `T`, when it is one.
    #[must_use]
    pub fn downcast_ref<T: TriggerInstance>(&self) -> Option<&T> {
        (self as &dyn Any).downcast_ref()
    }
}

/// A mod loot condition (`LootItemCondition`).
pub trait LootCondition: Send + Sync + 'static {
    /// `LootItemCondition.test`.
    fn test(&self, context: &mut LootContext<'_, '_>) -> bool;
}

/// A mod loot function (`LootItemFunction`).
///
/// The host reads `condition` and runs the function only when it passes.
pub trait LootFunction: Send + Sync + 'static {
    /// `LootItemFunction.apply`: `stack` itself, changed, or another stack.
    fn apply(&self, stack: ItemStack, context: &mut LootContext<'_, '_>) -> ItemStack;
}

/// A mod loot pool entry. It is a singleton (`LootPoolSingletonContainer`): a composite entry of a
/// mod is not supported.
///
/// The host reads `condition`, `modifier`, `weight` and `quality`, and applies them.
pub trait LootPoolEntry: Send + Sync + 'static {
    /// `LootPoolSingletonContainer.createItemStack`: adds the stacks of the entry to `out`.
    fn create_items(&self, context: &mut LootContext<'_, '_>, out: &mut Vec<ItemStack>);
}

/// A mod data component predicate (`DataComponentPredicate`).
pub trait DataComponentPredicate: Send + Sync + 'static {
    /// Whether the components of `stack` match.
    fn matches(&self, stack: &ItemStack) -> bool;
}

/// A mod entity sub predicate (`EntitySubPredicate`).
pub trait EntitySubPredicate: Send + Sync + 'static {
    /// `EntitySubPredicate.matches`: `position` is the origin of the check, when it has one.
    fn matches(
        &self,
        entity: &dyn EntityBase,
        world: &Arc<World>,
        position: Option<Vector3<f64>>,
    ) -> bool;
}

/// A mod context number provider (`ContextIntProvider` and `ContextFloatProvider`).
pub trait NumberProvider: Send + Sync + 'static {
    /// The number for this roll. An integer use site rounds it as it rounds a vanilla provider.
    fn value(&self, context: &mut LootContext<'_, '_>) -> f64;
}

impl dyn NumberProvider {
    /// [`value`](NumberProvider::value), with 0 for a number that is not finite, as
    /// `ContextIntProvider.getInt` and `ContextFloatProvider.getFloat` give.
    pub fn finite_value(&self, context: &mut LootContext<'_, '_>) -> f64 {
        let value = self.value(context);
        if value.is_finite() { value } else { 0.0 }
    }
}

macro_rules! decoder_types {
    ($($(#[$doc:meta])* $name:ident: $kind:ident = $registry:literal;)*) => {
        $(
            $(#[$doc])*
            pub static $name: LazyLock<DecoderRegistry<dyn $kind>> =
                LazyLock::new(|| DecoderRegistry::new($registry));
        )*

        /// Ends the registration phase of the eight registries.
        pub fn close() {
            $($name.close();)*
        }
    };
}

decoder_types! {
    /// The mod entries of `trigger_type`.
    TRIGGER_TYPES: TriggerInstance = "trigger_type";
    /// The mod entries of `loot_condition_type`.
    LOOT_CONDITION_TYPES: LootCondition = "loot_condition_type";
    /// The mod entries of `loot_function_type`.
    LOOT_FUNCTION_TYPES: LootFunction = "loot_function_type";
    /// The mod entries of `loot_pool_entry_type`.
    LOOT_POOL_ENTRY_TYPES: LootPoolEntry = "loot_pool_entry_type";
    /// The mod entries of `data_component_predicate_type`.
    DATA_COMPONENT_PREDICATE_TYPES: DataComponentPredicate = "data_component_predicate_type";
    /// The mod entries of `entity_sub_predicate_type`.
    ENTITY_SUB_PREDICATE_TYPES: EntitySubPredicate = "entity_sub_predicate_type";
    /// The mod entries of `context_int_provider_type`.
    CONTEXT_INT_PROVIDER_TYPES: NumberProvider = "context_int_provider_type";
    /// The mod entries of `context_float_provider_type`.
    CONTEXT_FLOAT_PROVIDER_TYPES: NumberProvider = "context_float_provider_type";
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world::loot::{LootContextParameters, RollRandom};

    struct Constant(f64);

    impl NumberProvider for Constant {
        fn value(&self, _context: &mut LootContext<'_, '_>) -> f64 {
            self.0
        }
    }

    /// `ContextIntProvider.getInt` and `ContextFloatProvider.getFloat`.
    #[test]
    fn a_number_that_is_not_finite_counts_as_zero() {
        let params = LootContextParameters::default();
        let mut random = RollRandom::seeded(1);
        let mut context = LootContext::new(&params, "test:table", &mut random);
        for (value, counted) in [
            (2.5, 2.5),
            (f64::NAN, 0.0),
            (f64::INFINITY, 0.0),
            (f64::NEG_INFINITY, 0.0),
        ] {
            let provider: Box<dyn NumberProvider> = Box::new(Constant(value));
            assert!((provider.finite_value(&mut context) - counted).abs() < f64::EPSILON);
        }
    }

    #[test]
    fn a_trigger_instance_downcasts_to_its_type_only() {
        struct First(u8);
        impl TriggerInstance for First {}
        struct Second;
        impl TriggerInstance for Second {}

        let instance: Box<dyn TriggerInstance> = Box::new(First(7));
        assert_eq!(
            instance.downcast_ref::<First>().map(|first| first.0),
            Some(7)
        );
        assert!(instance.downcast_ref::<Second>().is_none());
    }
}
