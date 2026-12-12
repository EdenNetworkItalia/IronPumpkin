//! A death with no handler of `LivingDropsEvent` drops what it dropped before the event existed:
//! every item entity spawns at once, with `ItemSpawnEvent` once for each. This file registers no
//! handler of the event, because a handler is global to the server and holds the drops back.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    sync::{Arc, Mutex},
};

use pumpkin_core::{
    entity::{EntityBase, r#type::from_type},
    plugin::{BoxFuture, EventHandler, EventPriority, Payload, entity::item_spawn::ItemSpawnEvent},
    server::Server,
};
use pumpkin_data::{
    damage::DamageType, data_component_impl::EquipmentSlot, entity::EntityType, item::Item,
    item_stack::ItemStack,
};
use pumpkin_util::math::vector3::Vector3;

struct Blocking<E, F>(F, PhantomData<fn() -> E>);

impl<E, F> EventHandler<E> for Blocking<E, F>
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync,
{
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut E,
    ) -> BoxFuture<'a, ()> {
        (self.0)(event);
        Box::pin(async {})
    }
}

/// The items that `ItemSpawnEvent` saw near `x`, sorted.
fn spawned_near(x: f64) -> Arc<Mutex<Vec<String>>> {
    let seen = Arc::new(Mutex::new(Vec::new()));
    let sink = seen.clone();
    support::server()
        .plugin_manager
        .register_with::<ItemSpawnEvent, _>(
            Arc::new(Blocking(
                move |event: &mut ItemSpawnEvent| {
                    if (event.position.x - x).abs() < 2.0 && event.position.z.abs() < 3.0 {
                        sink.lock().unwrap().push(event.item_name.clone());
                    }
                },
                PhantomData,
            )),
            EventPriority::Normal,
            true,
            false,
        );
    seen
}

fn sorted(seen: &Arc<Mutex<Vec<String>>>) -> Vec<String> {
    let mut items = seen.lock().unwrap().clone();
    items.sort();
    items
}

#[test]
fn a_mob_death_without_a_handler_spawns_every_drop() {
    let _serial = support::serial();
    let world = support::world();
    let villager: Arc<dyn EntityBase> = from_type(
        &EntityType::VILLAGER,
        Vector3::new(6500.5, 120.0, 0.5),
        &world,
        uuid::Uuid::new_v4(),
    );
    world.spawn_entity(villager.clone());
    let mob = villager.get_mob().unwrap().get_mob_entity();
    mob.set_item_slot_and_drop_when_killed(
        &EquipmentSlot::MAIN_HAND,
        ItemStack::new(1, &Item::DIAMOND_SWORD),
    );
    mob.set_item_slot_and_drop_when_killed(
        &EquipmentSlot::HEAD,
        ItemStack::new(1, &Item::IRON_HELMET),
    );
    let seen = spawned_near(6500.5);

    villager.get_living_entity().unwrap().damage_with_context(
        villager.as_ref(),
        1000.0,
        DamageType::GENERIC,
        None,
        None,
        None,
    );

    assert_eq!(sorted(&seen), ["diamond_sword", "iron_helmet"]);
}

#[test]
fn a_player_death_without_a_handler_spawns_every_slot() {
    let _serial = support::serial();
    let player = support::player_with_writer("NoHandler");
    player.set_client_loaded(true);
    player
        .living_entity
        .entity
        .set_pos(Vector3::new(6510.0, 100.0, 0.0));
    player
        .inventory
        .set_slot(0, ItemStack::new(1, &Item::DIAMOND));
    player
        .inventory
        .set_slot(39, ItemStack::new(1, &Item::IRON_HELMET));
    let seen = spawned_near(6510.0);

    player
        .living_entity
        .on_death(DamageType::OUT_OF_WORLD, None, None);

    assert_eq!(sorted(&seen), ["diamond", "iron_helmet"]);
}
