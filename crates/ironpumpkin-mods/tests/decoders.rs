//! Scenarios of the requirement "Decoder registries" of the spec `neoforge-static-registries` on a
//! real server: a mod registers a decoder in each registry from its `init`, and the registries are
//! frozen after the last `RegisterEvent`. They freeze once per process, so this file is its own
//! test binary.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

use std::sync::{Arc, Mutex, PoisonError};

use ironpumpkin_mods::{
    ModInit, NativeMod,
    decoders::{
        DataComponentPredicate, DecoderRegistryError, EntitySubPredicate, ItemStack, LootCondition,
        LootContext, LootFunction, LootPoolEntry, NumberProvider, TriggerInstance, Value,
    },
    entity::EntityBase,
    math::vector3::Vector3,
    pumpkin_core::{data::decoder_types, plugin::startup::STARTUP_HOOK},
    register_mod,
    world::World,
};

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
    fn matches(&self, _stack: &ItemStack) -> bool {
        true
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

type Registration = fn(&mut ModInit, &str) -> Result<(), DecoderRegistryError>;

const REGISTRATIONS: [Registration; 8] = [
    |cx, id| cx.register_trigger_type(id, decode),
    |cx, id| cx.register_loot_condition_type(id, decode),
    |cx, id| cx.register_loot_function_type(id, decode),
    |cx, id| cx.register_loot_pool_entry_type(id, decode),
    |cx, id| cx.register_data_component_predicate_type(id, decode),
    |cx, id| cx.register_entity_sub_predicate_type(id, decode),
    |cx, id| cx.register_context_int_provider_type(id, decode),
    |cx, id| cx.register_context_float_provider_type(id, decode),
];

/// The results of the `init` of [`DecoderMod`]: the first name, the same name and a `minecraft`
/// name in each registry.
static RESULTS: Mutex<Vec<[Result<(), DecoderRegistryError>; 3]>> = Mutex::new(Vec::new());

struct DecoderMod;

impl NativeMod for DecoderMod {
    fn id(&self) -> &'static str {
        "decodermod"
    }

    fn display_name(&self) -> &'static str {
        "Decoder mod"
    }

    fn version(&self) -> &'static str {
        "1.0.0"
    }

    fn init(&self, cx: &mut ModInit) {
        *RESULTS.lock().unwrap_or_else(PoisonError::into_inner) = REGISTRATIONS
            .iter()
            .map(|register| {
                [
                    register(cx, "decodermod:type"),
                    register(cx, "decodermod:type"),
                    register(cx, "minecraft:scale"),
                ]
            })
            .collect();
    }
}

register_mod!(DecoderMod);

#[test]
fn the_decoder_registries_take_mod_types_until_the_freeze() {
    STARTUP_HOOK.set(ironpumpkin_mods::init_mods).unwrap();
    let _server = support::server();

    let results = RESULTS
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .clone();
    assert_eq!(results.len(), REGISTRATIONS.len());
    for result in results {
        assert_eq!(
            result,
            [
                Ok(()),
                Err(DecoderRegistryError::Duplicate(
                    "decodermod:type".to_owned()
                )),
                Err(DecoderRegistryError::ReservedNamespace(
                    "minecraft:scale".to_owned()
                )),
            ]
        );
    }
    for register in REGISTRATIONS {
        assert_eq!(
            register(&mut ModInit::new("late"), "late:type"),
            Err(DecoderRegistryError::RegistrationClosed)
        );
    }
    for names in [
        decoder_types::TRIGGER_TYPES.names(),
        decoder_types::LOOT_CONDITION_TYPES.names(),
        decoder_types::LOOT_FUNCTION_TYPES.names(),
        decoder_types::LOOT_POOL_ENTRY_TYPES.names(),
        decoder_types::DATA_COMPONENT_PREDICATE_TYPES.names(),
        decoder_types::ENTITY_SUB_PREDICATE_TYPES.names(),
        decoder_types::CONTEXT_INT_PROVIDER_TYPES.names(),
        decoder_types::CONTEXT_FLOAT_PROVIDER_TYPES.names(),
    ] {
        assert_eq!(names, ["decodermod:type"]);
    }
}
