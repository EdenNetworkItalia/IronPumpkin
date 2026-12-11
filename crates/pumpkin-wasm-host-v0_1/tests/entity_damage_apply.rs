//! The host applies the record that a v0.1 guest returns to the event. A record of another event
//! kind changes nothing and does not panic: a panic in a host path fails the store and disables
//! the plugin.

use ironpumpkin_test_support::world;
use pumpkin_core::plugin::entity::entity_damage::EntityDamageEvent;
use pumpkin_data::damage::DamageType;
use pumpkin_wasm_host_common::state::PluginHostState;
use pumpkin_wasm_host_v0_1::{
    events::ToFromWasmEvent,
    pumpkin::plugin::event::{EntityDeathEventData, Event},
};

#[test]
fn a_record_of_another_event_kind_leaves_the_damage_event_unchanged() {
    let mut event = EntityDamageEvent::new(world(), 7, DamageType::GENERIC, 3.0);
    let mut state = PluginHostState::new();

    event.apply_wasm_event(
        Event::EntityDeathEvent(EntityDeathEventData {
            entity_id: 7,
            dropped_exp: 0,
        }),
        &mut state,
    );

    assert_eq!(event.damage(), 3.0);
    assert!(!event.cancelled);
}
