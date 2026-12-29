//! Decoder types: the `type` names of data pack elements that a mod decodes into its own behaviour.
//!
//! `NeoForge`: the entries that a mod registers in `trigger_type`, `loot_condition_type`,
//! `loot_function_type`, `loot_pool_entry_type`, `data_component_predicate_type`,
//! `entity_sub_predicate_type`, `context_int_provider_type` and `context_float_provider_type`.
//!
//! A decoder gets the whole JSON object of the element, `type` included. The host reads the common
//! fields of vanilla, which each trait names; the decoder reads the rest. An error from the
//! callback is the reason the file does not load. A registration applies at once and needs a name
//! outside `minecraft`. The registration phase ends with the last `RegisterEvent`. A decoder
//! entry has no id, and no client gets data of it.
//!
//! No data pack loader calls these types yet.
//!
//! ```
//! use ironpumpkin_mods::{
//!     ModInit,
//!     decoders::{DataComponentPredicate, ItemStack},
//! };
//!
//! struct Single;
//!
//! impl DataComponentPredicate for Single {
//!     fn matches(&self, stack: &ItemStack) -> bool {
//!         stack.item_count == 1
//!     }
//! }
//!
//! fn register(cx: &mut ModInit) {
//!     let _ = cx.register_data_component_predicate_type("examplemod:single", |_| Ok(Single));
//! }
//! ```

pub use pumpkin_core::data::decoder_types::{
    DataComponentPredicate, EntitySubPredicate, LootCondition, LootFunction, LootPoolEntry,
    NumberProvider, TriggerInstance,
};
pub use pumpkin_core::world::loot::modifiers::LootContext;
pub use pumpkin_data::item_stack::ItemStack;
pub use pumpkin_util::decoder_registry::DecoderRegistryError;
pub use serde_json::Value;

use pumpkin_core::data::decoder_types::{
    CONTEXT_FLOAT_PROVIDER_TYPES, CONTEXT_INT_PROVIDER_TYPES, DATA_COMPONENT_PREDICATE_TYPES,
    ENTITY_SUB_PREDICATE_TYPES, LOOT_CONDITION_TYPES, LOOT_FUNCTION_TYPES, LOOT_POOL_ENTRY_TYPES,
    TRIGGER_TYPES,
};

use crate::ModInit;

impl ModInit {
    /// Registers the trigger type `id`, `namespace:path`, with the callback that decodes its JSON.
    ///
    /// # Errors
    ///
    /// See [`DecoderRegistryError`].
    pub fn register_trigger_type<T: TriggerInstance>(
        &mut self,
        id: &str,
        decode: impl Fn(&Value) -> Result<T, String> + Send + Sync + 'static,
    ) -> Result<(), DecoderRegistryError> {
        TRIGGER_TYPES.register(
            id,
            Box::new(move |json| {
                decode(json).map(|value| Box::new(value) as Box<dyn TriggerInstance>)
            }),
        )
    }

    /// Registers the loot condition type `id`, `namespace:path`, with the callback that decodes its JSON.
    ///
    /// # Errors
    ///
    /// See [`DecoderRegistryError`].
    pub fn register_loot_condition_type<T: LootCondition>(
        &mut self,
        id: &str,
        decode: impl Fn(&Value) -> Result<T, String> + Send + Sync + 'static,
    ) -> Result<(), DecoderRegistryError> {
        LOOT_CONDITION_TYPES.register(
            id,
            Box::new(move |json| {
                decode(json).map(|value| Box::new(value) as Box<dyn LootCondition>)
            }),
        )
    }

    /// Registers the loot function type `id`, `namespace:path`, with the callback that decodes its JSON.
    ///
    /// # Errors
    ///
    /// See [`DecoderRegistryError`].
    pub fn register_loot_function_type<T: LootFunction>(
        &mut self,
        id: &str,
        decode: impl Fn(&Value) -> Result<T, String> + Send + Sync + 'static,
    ) -> Result<(), DecoderRegistryError> {
        LOOT_FUNCTION_TYPES.register(
            id,
            Box::new(move |json| {
                decode(json).map(|value| Box::new(value) as Box<dyn LootFunction>)
            }),
        )
    }

    /// Registers the loot pool entry type `id`, `namespace:path`, with the callback that decodes its JSON.
    ///
    /// # Errors
    ///
    /// See [`DecoderRegistryError`].
    pub fn register_loot_pool_entry_type<T: LootPoolEntry>(
        &mut self,
        id: &str,
        decode: impl Fn(&Value) -> Result<T, String> + Send + Sync + 'static,
    ) -> Result<(), DecoderRegistryError> {
        LOOT_POOL_ENTRY_TYPES.register(
            id,
            Box::new(move |json| {
                decode(json).map(|value| Box::new(value) as Box<dyn LootPoolEntry>)
            }),
        )
    }

    /// Registers the data component predicate type `id`, `namespace:path`, with the callback that decodes its JSON.
    ///
    /// # Errors
    ///
    /// See [`DecoderRegistryError`].
    pub fn register_data_component_predicate_type<T: DataComponentPredicate>(
        &mut self,
        id: &str,
        decode: impl Fn(&Value) -> Result<T, String> + Send + Sync + 'static,
    ) -> Result<(), DecoderRegistryError> {
        DATA_COMPONENT_PREDICATE_TYPES.register(
            id,
            Box::new(move |json| {
                decode(json).map(|value| Box::new(value) as Box<dyn DataComponentPredicate>)
            }),
        )
    }

    /// Registers the entity sub predicate type `id`, `namespace:path`, with the callback that decodes its JSON.
    ///
    /// # Errors
    ///
    /// See [`DecoderRegistryError`].
    pub fn register_entity_sub_predicate_type<T: EntitySubPredicate>(
        &mut self,
        id: &str,
        decode: impl Fn(&Value) -> Result<T, String> + Send + Sync + 'static,
    ) -> Result<(), DecoderRegistryError> {
        ENTITY_SUB_PREDICATE_TYPES.register(
            id,
            Box::new(move |json| {
                decode(json).map(|value| Box::new(value) as Box<dyn EntitySubPredicate>)
            }),
        )
    }

    /// Registers the context int provider type `id`, `namespace:path`, with the callback that decodes its JSON.
    ///
    /// # Errors
    ///
    /// See [`DecoderRegistryError`].
    pub fn register_context_int_provider_type<T: NumberProvider>(
        &mut self,
        id: &str,
        decode: impl Fn(&Value) -> Result<T, String> + Send + Sync + 'static,
    ) -> Result<(), DecoderRegistryError> {
        CONTEXT_INT_PROVIDER_TYPES.register(
            id,
            Box::new(move |json| {
                decode(json).map(|value| Box::new(value) as Box<dyn NumberProvider>)
            }),
        )
    }

    /// Registers the context float provider type `id`, `namespace:path`, with the callback that decodes its JSON.
    ///
    /// # Errors
    ///
    /// See [`DecoderRegistryError`].
    pub fn register_context_float_provider_type<T: NumberProvider>(
        &mut self,
        id: &str,
        decode: impl Fn(&Value) -> Result<T, String> + Send + Sync + 'static,
    ) -> Result<(), DecoderRegistryError> {
        CONTEXT_FLOAT_PROVIDER_TYPES.register(
            id,
            Box::new(move |json| {
                decode(json).map(|value| Box::new(value) as Box<dyn NumberProvider>)
            }),
        )
    }
}
