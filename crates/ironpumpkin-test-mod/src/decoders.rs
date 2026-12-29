//! One decoder type of the test mod in each decoder registry. No data pack loader calls them yet.

use std::sync::Arc;

use ironpumpkin_mods::{
    ModInit,
    decoders::{
        DataComponentPredicate, DecoderRegistryError, EntitySubPredicate, ItemStack, LootCondition,
        LootContext, LootFunction, LootPoolEntry, NumberProvider, TriggerInstance, Value,
    },
    entity::EntityBase,
    math::vector3::Vector3,
    world::World,
};

pub const TRIGGER_TYPE: &str = "test-mod:test_trigger";
pub const LOOT_CONDITION_TYPE: &str = "test-mod:test_condition";
pub const LOOT_FUNCTION_TYPE: &str = "test-mod:test_function";
pub const LOOT_POOL_ENTRY_TYPE: &str = "test-mod:test_entry";
pub const DATA_COMPONENT_PREDICATE_TYPE: &str = "test-mod:test_component_predicate";
pub const ENTITY_SUB_PREDICATE_TYPE: &str = "test-mod:test_sub_predicate";
pub const CONTEXT_INT_PROVIDER_TYPE: &str = "test-mod:test_int";
pub const CONTEXT_FLOAT_PROVIDER_TYPE: &str = "test-mod:test_float";

struct Behaviour;

impl TriggerInstance for Behaviour {}

impl LootCondition for Behaviour {
    fn test(&self, _context: &mut LootContext<'_, '_>) -> bool {
        true
    }
}

impl LootFunction for Behaviour {
    fn apply(&self, stack: ItemStack, _context: &mut LootContext<'_, '_>) -> ItemStack {
        stack
    }
}

impl LootPoolEntry for Behaviour {
    fn create_items(&self, _context: &mut LootContext<'_, '_>, _out: &mut Vec<ItemStack>) {}
}

impl DataComponentPredicate for Behaviour {
    fn matches(&self, stack: &ItemStack) -> bool {
        !stack.is_empty()
    }
}

impl EntitySubPredicate for Behaviour {
    fn matches(
        &self,
        _entity: &dyn EntityBase,
        _world: &Arc<World>,
        _position: Option<Vector3<f64>>,
    ) -> bool {
        true
    }
}

impl NumberProvider for Behaviour {
    fn value(&self, _context: &mut LootContext<'_, '_>) -> f64 {
        1.0
    }
}

// The signature of the decoders that the registrations take.
#[expect(clippy::unnecessary_wraps)]
const fn decode(_json: &Value) -> Result<Behaviour, String> {
    Ok(Behaviour)
}

pub(crate) fn register(cx: &mut ModInit) -> Result<(), DecoderRegistryError> {
    cx.register_trigger_type(TRIGGER_TYPE, decode)?;
    cx.register_loot_condition_type(LOOT_CONDITION_TYPE, decode)?;
    cx.register_loot_function_type(LOOT_FUNCTION_TYPE, decode)?;
    cx.register_loot_pool_entry_type(LOOT_POOL_ENTRY_TYPE, decode)?;
    cx.register_data_component_predicate_type(DATA_COMPONENT_PREDICATE_TYPE, decode)?;
    cx.register_entity_sub_predicate_type(ENTITY_SUB_PREDICATE_TYPE, decode)?;
    cx.register_context_int_provider_type(CONTEXT_INT_PROVIDER_TYPE, decode)?;
    cx.register_context_float_provider_type(CONTEXT_FLOAT_PROVIDER_TYPE, decode)
}
