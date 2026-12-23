//! The damage container (`DamageContainer` of `NeoForge`) in the living damage path: a handler
//! of the incoming event (`LivingIncomingDamageEvent`) adds a reduction function, and the final
//! damage changes. One test per reduction kind compares a hit with a function and the same hit
//! without. `MAGIC` damage bypasses the armor, so its numbers are exact.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    panic::AssertUnwindSafe,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, AtomicUsize, Ordering},
    },
};

use pumpkin_core::{
    entity::{
        Entity, EntityBase,
        item::ItemEntity,
        living::LivingEntity,
        passive::armadillo::{ArmadilloEntity, ArmadilloState},
        projectile::snowball::SnowballEntity,
        r#type::from_type,
    },
    plugin::{
        BoxFuture, EventHandler, EventPriority, Payload,
        entity::{
            entity_damage::EntityDamageEvent, entity_damage_by_block::EntityDamageByBlockEvent,
            entity_damage_by_entity::EntityDamageByEntityEvent, entity_death::EntityDeathEvent,
        },
        living::{DamageContainer, LivingDamageEventPost, LivingDamageEventPre, Reduction},
    },
    server::Server,
};
use pumpkin_data::{
    attributes::Attributes, damage::DamageType, data_component_impl::EquipmentSlot,
    effect::StatusEffect, enchantment::Enchantment, entity::EntityType, item::Item,
    item_stack::ItemStack, potion::Effect,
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

fn on<E, F>(handler: F)
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync + 'static,
{
    on_at(EventPriority::Normal, handler);
}

fn on_at<E, F>(priority: EventPriority, handler: F)
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync + 'static,
{
    support::server().plugin_manager.register_with::<E, _>(
        Arc::new(Blocking(handler, PhantomData)),
        priority,
        true,
        false,
    );
}

fn id(entity: &Arc<dyn EntityBase>) -> i32 {
    entity.get_entity().entity_id
}

fn living(entity: &Arc<dyn EntityBase>) -> &LivingEntity {
    entity.get_living_entity().unwrap()
}

/// Spawns a mob of `entity_type` at `x`, in the air and away from the other tests.
fn spawn(entity_type: &'static EntityType, x: f64) -> Arc<dyn EntityBase> {
    let world = support::world();
    let entity = from_type(
        entity_type,
        Vector3::new(x, 120.0, 40.5),
        &world,
        uuid::Uuid::new_v4(),
    );
    world.spawn_entity(entity.clone());
    entity
}

/// Adds `function` to `reduction` of each hit of `entity`.
fn modify(
    entity: &Arc<dyn EntityBase>,
    reduction: Reduction,
    function: impl Fn(&DamageContainer, f32) -> f32 + Clone + Send + Sync + 'static,
) {
    let entity_id = id(entity);
    on::<EntityDamageEvent, _>(move |event| {
        if event.entity_id == entity_id {
            event
                .container_mut()
                .add_modifier(reduction, function.clone());
        }
    });
}

/// The last `LivingDamageEvent.Post` of `entity`.
fn watch(entity: &Arc<dyn EntityBase>) -> Arc<Mutex<Option<LivingDamageEventPost>>> {
    let entity_id = id(entity);
    let last = Arc::new(Mutex::new(None));
    let slot = last.clone();
    on::<LivingDamageEventPost, _>(move |event| {
        if id(&event.entity) == entity_id {
            *slot.lock().unwrap() = Some(event.clone());
        }
    });
    last
}

fn post(last: &Arc<Mutex<Option<LivingDamageEventPost>>>) -> LivingDamageEventPost {
    last.lock().unwrap().clone().unwrap()
}

fn hit(entity: &Arc<dyn EntityBase>, damage: f32, damage_type: DamageType) {
    assert!(living(entity).damage(entity.as_ref(), damage, damage_type));
}

#[test]
fn a_function_of_the_armor_reduction_changes_the_final_damage() {
    let _serial = support::serial();
    let plain = spawn(&EntityType::ZOMBIE, 400.5);
    let changed = spawn(&EntityType::ZOMBIE, 402.5);
    for zombie in [&plain, &changed] {
        living(zombie).set_attribute_base(&Attributes::ARMOR, 10.0);
    }
    let (plain_post, changed_post) = (watch(&plain), watch(&changed));
    modify(&changed, Reduction::Armor, |_, _| 0.0);

    hit(&plain, 10.0, DamageType::MOB_ATTACK);
    hit(&changed, 10.0, DamageType::MOB_ATTACK);

    // `GENERIC` damage bypasses the armor. An armor of 10 takes a part of the damage.
    let vanilla = post(&plain_post).container.reduction(Reduction::Armor);
    assert!(vanilla > 0.0);
    assert_eq!(post(&plain_post).health_damage, 10.0 - vanilla);
    assert_eq!(
        post(&changed_post).container.reduction(Reduction::Armor),
        0.0
    );
    assert_eq!(post(&changed_post).health_damage, 10.0);
    assert_eq!(living(&changed).health.load(), 10.0);
}

#[test]
fn a_function_of_the_enchantment_reduction_changes_the_final_damage() {
    let _serial = support::serial();
    let enchanted = |x| {
        let zombie = spawn(&EntityType::ZOMBIE, x);
        let mut chestplate = ItemStack::new(1, &Item::IRON_CHESTPLATE);
        chestplate.add_enchantment(&Enchantment::PROTECTION, 4);
        living(&zombie)
            .entity_equipment
            .lock()
            .unwrap()
            .put(&EquipmentSlot::CHEST, chestplate);
        zombie
    };
    let (plain, changed) = (enchanted(404.5), enchanted(406.5));
    let (plain_post, changed_post) = (watch(&plain), watch(&changed));
    modify(&changed, Reduction::Enchantments, |_, reduction| {
        reduction * 2.0
    });

    hit(&plain, 10.0, DamageType::MAGIC);
    hit(&changed, 10.0, DamageType::MAGIC);

    let vanilla = post(&plain_post)
        .container
        .reduction(Reduction::Enchantments);
    assert!(vanilla > 0.0);
    assert_eq!(post(&plain_post).health_damage, 10.0 - vanilla);
    assert_eq!(
        post(&changed_post)
            .container
            .reduction(Reduction::Enchantments),
        vanilla * 2.0
    );
    assert_eq!(post(&changed_post).health_damage, 10.0 - vanilla * 2.0);
}

#[test]
fn a_function_of_the_mob_effect_reduction_changes_the_final_damage() {
    let _serial = support::serial();
    let resistant = |x| {
        let zombie = spawn(&EntityType::ZOMBIE, x);
        living(&zombie).add_effect(Effect {
            effect_type: &StatusEffect::RESISTANCE,
            duration: 600,
            amplifier: 0,
            ambient: false,
            show_particles: false,
            show_icon: false,
            blend: false,
        });
        zombie
    };
    let (plain, changed) = (resistant(408.5), resistant(410.5));
    let (plain_post, changed_post) = (watch(&plain), watch(&changed));
    modify(&changed, Reduction::MobEffects, |_, reduction| {
        reduction * 2.0
    });

    hit(&plain, 10.0, DamageType::MAGIC);
    hit(&changed, 10.0, DamageType::MAGIC);

    // Resistance I takes 20% of the damage.
    assert_eq!(
        post(&plain_post).container.reduction(Reduction::MobEffects),
        2.0
    );
    assert_eq!(post(&plain_post).health_damage, 8.0);
    assert_eq!(
        post(&changed_post)
            .container
            .reduction(Reduction::MobEffects),
        4.0
    );
    assert_eq!(post(&changed_post).health_damage, 6.0);
}

#[test]
fn a_function_of_the_absorption_reduction_changes_the_split_with_the_health() {
    let _serial = support::serial();
    let padded = |x| {
        let zombie = spawn(&EntityType::ZOMBIE, x);
        living(&zombie).set_absorption(4.0);
        zombie
    };
    let (plain, changed) = (padded(412.5), padded(414.5));
    let (plain_post, changed_post) = (watch(&plain), watch(&changed));
    modify(&changed, Reduction::Absorption, |_, reduction| {
        reduction * 0.5
    });

    hit(&plain, 10.0, DamageType::MAGIC);
    hit(&changed, 10.0, DamageType::MAGIC);

    assert_eq!(
        post(&plain_post).container.reduction(Reduction::Absorption),
        4.0
    );
    assert_eq!(post(&plain_post).health_damage, 6.0);
    assert_eq!(living(&plain).absorption.load(), 0.0);
    // The function halves the absorption: the health takes 2 more, and the hearts keep 2.
    assert_eq!(
        post(&changed_post)
            .container
            .reduction(Reduction::Absorption),
        2.0
    );
    assert_eq!(post(&changed_post).health_damage, 8.0);
    assert_eq!(living(&changed).absorption.load(), 2.0);
}

#[test]
fn a_function_of_the_invulnerability_reduction_changes_the_damage_within_the_cooldown() {
    let _serial = support::serial();
    let plain = spawn(&EntityType::ZOMBIE, 416.5);
    let changed = spawn(&EntityType::ZOMBIE, 418.5);
    let (plain_post, changed_post) = (watch(&plain), watch(&changed));
    modify(&changed, Reduction::Invulnerability, |_, reduction| {
        reduction * 0.5
    });

    for zombie in [&plain, &changed] {
        hit(zombie, 5.0, DamageType::MAGIC);
        // The second hit lands within the hurt cooldown: only the part above the first lands.
        hit(zombie, 8.0, DamageType::MAGIC);
    }

    assert_eq!(
        post(&plain_post)
            .container
            .reduction(Reduction::Invulnerability),
        5.0
    );
    assert_eq!(post(&plain_post).health_damage, 3.0);
    assert!(!post(&plain_post).should_cause_side_effects);
    assert_eq!(
        post(&changed_post)
            .container
            .reduction(Reduction::Invulnerability),
        2.5
    );
    assert_eq!(post(&changed_post).health_damage, 5.5);
}

#[test]
fn a_function_of_the_innate_resistance_reduction_changes_the_final_damage() {
    let _serial = support::serial();
    let plain = spawn(&EntityType::WITCH, 420.5);
    let changed = spawn(&EntityType::WITCH, 422.5);
    let (plain_post, changed_post) = (watch(&plain), watch(&changed));
    modify(&changed, Reduction::InnateResistance, |_, _| 0.0);

    hit(&plain, 10.0, DamageType::MAGIC);
    hit(&changed, 10.0, DamageType::MAGIC);

    // A witch takes 15% of magic damage.
    assert_eq!(
        post(&plain_post)
            .container
            .reduction(Reduction::InnateResistance),
        8.5
    );
    assert_eq!(post(&plain_post).health_damage, 1.5);
    assert_eq!(post(&changed_post).health_damage, 10.0);
}

#[test]
fn a_reduction_that_does_not_happen_runs_no_function() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 424.5);
    let last = watch(&zombie);
    // The zombie has no resistance effect and no armor enchantment.
    modify(&zombie, Reduction::MobEffects, |_, _| 5.0);
    modify(&zombie, Reduction::Enchantments, |_, _| 5.0);

    hit(&zombie, 10.0, DamageType::MAGIC);

    assert_eq!(post(&last).container.reduction(Reduction::MobEffects), 0.0);
    assert_eq!(
        post(&last).container.reduction(Reduction::Enchantments),
        0.0
    );
    assert_eq!(post(&last).health_damage, 10.0);
}

#[test]
fn the_incoming_container_changes_the_damage_and_the_cooldown() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 426.5);
    let entity_id = id(&zombie);
    let last = watch(&zombie);
    on::<EntityDamageEvent, _>(move |event| {
        if event.entity_id == entity_id {
            event.container_mut().set_new_damage(3.0);
            event
                .container_mut()
                .set_post_attack_invulnerability_ticks(5);
        }
    });

    hit(&zombie, 10.0, DamageType::MAGIC);

    assert_eq!(post(&last).original_damage, 10.0);
    assert_eq!(post(&last).health_damage, 3.0);
    assert_eq!(post(&last).post_attack_invulnerability_ticks, 5);
    assert_eq!(
        living(&zombie)
            .hurt_cooldown
            .load(std::sync::atomic::Ordering::Relaxed),
        5
    );
}

#[test]
fn the_pre_container_changes_the_side_effects_and_shows_the_reductions() {
    let _serial = support::serial();
    let resistant = spawn(&EntityType::ZOMBIE, 428.5);
    living(&resistant).add_effect(Effect {
        effect_type: &StatusEffect::RESISTANCE,
        duration: 600,
        amplifier: 0,
        ambient: false,
        show_particles: false,
        show_icon: false,
        blend: false,
    });
    let entity_id = id(&resistant);
    let seen = Arc::new(Mutex::new(Vec::new()));
    let record = seen.clone();
    on::<LivingDamageEventPre, _>(move |event| {
        if id(&event.entity) == entity_id {
            record
                .lock()
                .unwrap()
                .push(event.container().reduction(Reduction::MobEffects));
            event.container_mut().set_should_cause_side_effects(false);
        }
    });
    let last = watch(&resistant);

    hit(&resistant, 10.0, DamageType::MAGIC);

    assert_eq!(*seen.lock().unwrap(), [2.0]);
    assert!(!post(&last).should_cause_side_effects);
    assert_eq!(post(&last).inflicted_damage, 8.0);
}

#[test]
fn an_infinite_or_not_a_number_damage_kills_with_the_largest_float() {
    let _serial = support::serial();
    // Vanilla `hurtServer` turns a damage that is not finite into `Float.MAX_VALUE`, so the
    // armor reduction stays a number and the entity dies.
    for (x, damage) in [
        (430.5, f32::INFINITY),
        (432.5, f32::NAN),
        (434.5, f32::INFINITY),
    ] {
        let zombie = spawn(&EntityType::ZOMBIE, x);
        living(&zombie).set_attribute_base(&Attributes::ARMOR, 10.0);
        let last = watch(&zombie);

        hit(&zombie, damage, DamageType::MOB_ATTACK);

        assert_eq!(living(&zombie).health.load(), 0.0);
        let post = post(&last);
        assert!(post.inflicted_damage.is_finite());
        assert!(post.inflicted_damage > 1.0e30);
        assert!(post.reductions.armor.is_finite());
    }
}

#[test]
fn an_infinite_damage_that_a_handler_sets_kills_with_the_largest_float() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 436.5);
    let entity_id = id(&zombie);
    on::<EntityDamageEvent, _>(move |event| {
        if event.entity_id == entity_id {
            event.container_mut().set_new_damage(f32::INFINITY);
        }
    });

    hit(&zombie, 1.0, DamageType::MAGIC);

    assert_eq!(living(&zombie).health.load(), 0.0);
}

/// Two handlers of one event at different priorities: the first changes the damage in the way
/// `first` says, the second reads it and halves it. Returns what the second read and the health
/// damage of the hit.
fn chain_incoming(
    x: f64,
    first: impl Fn(&mut EntityDamageEvent) + Send + Sync + 'static,
    second: impl Fn(&mut EntityDamageEvent, &mut f32) + Send + Sync + 'static,
) -> (f32, f32) {
    let zombie = spawn(&EntityType::ZOMBIE, x);
    let entity_id = id(&zombie);
    let last = watch(&zombie);
    let seen = Arc::new(Mutex::new(0.0));
    let record = seen.clone();
    on_at::<EntityDamageEvent, _>(EventPriority::High, move |event| {
        if event.entity_id == entity_id {
            first(event);
        }
    });
    on_at::<EntityDamageEvent, _>(EventPriority::Low, move |event| {
        if event.entity_id == entity_id {
            second(event, &mut record.lock().unwrap());
        }
    });
    hit(&zombie, 10.0, DamageType::MAGIC);
    let seen = *seen.lock().unwrap();
    (seen, post(&last).health_damage)
}

#[test]
fn the_incoming_event_has_one_damage_for_every_priority() {
    let _serial = support::serial();
    // NeoForge: the container holds the amount. A change through the container reaches the
    // handler after it, and the handler halves it.
    let (seen, health_damage) = chain_incoming(
        440.5,
        |event| event.container_mut().set_new_damage(4.0),
        |event, seen| {
            *seen = event.container().new_damage();
            event.container_mut().set_new_damage(*seen / 2.0);
        },
    );
    assert_eq!((seen, health_damage), (4.0, 2.0));
    // A change through the `damage` field reaches the container of the handler after it.
    let (seen, health_damage) = chain_incoming(
        442.5,
        |event| event.set_damage(4.0),
        |event, seen| {
            *seen = event.container().new_damage();
            event.container_mut().set_new_damage(*seen / 2.0);
        },
    );
    assert_eq!((seen, health_damage), (4.0, 2.0));
    // A change through the container reaches the `damage` field of the handler after it.
    let (seen, health_damage) = chain_incoming(
        444.5,
        |event| event.container_mut().set_new_damage(4.0),
        |event, seen| {
            *seen = event.damage();
            event.set_damage(*seen / 2.0);
        },
    );
    assert_eq!((seen, health_damage), (4.0, 2.0));
}

#[test]
fn the_pre_event_has_one_damage_for_every_priority() {
    let _serial = support::serial();
    let run = |x: f64, through_container: bool| {
        let zombie = spawn(&EntityType::ZOMBIE, x);
        let entity_id = id(&zombie);
        let last = watch(&zombie);
        let seen = Arc::new(Mutex::new(0.0));
        let record = seen.clone();
        on_at::<LivingDamageEventPre, _>(EventPriority::High, move |event| {
            if id(&event.entity) == entity_id {
                if through_container {
                    event.container_mut().set_new_damage(4.0);
                } else {
                    event.set_new_damage(4.0);
                }
            }
        });
        on_at::<LivingDamageEventPre, _>(EventPriority::Low, move |event| {
            if id(&event.entity) == entity_id {
                *record.lock().unwrap() = event.container().new_damage();
                event.set_new_damage(event.container().new_damage() / 2.0);
            }
        });
        hit(&zombie, 10.0, DamageType::MAGIC);
        let seen = *seen.lock().unwrap();
        (seen, post(&last).health_damage)
    };
    assert_eq!(run(446.5, true), (4.0, 2.0));
    assert_eq!(run(448.5, false), (4.0, 2.0));
}

#[test]
fn a_witch_resists_all_of_the_damage_that_it_causes_itself() {
    let _serial = support::serial();
    let witch = spawn(&EntityType::WITCH, 450.5);
    let last = watch(&witch);

    // Instant damage of a potion that the witch threw: the witch is the cause.
    assert!(living(&witch).damage_with_context(
        witch.as_ref(),
        10.0,
        DamageType::GENERIC,
        None,
        None,
        Some(witch.as_ref()),
    ));

    let post = post(&last);
    assert_eq!(
        post.container.reduction(Reduction::InnateResistance),
        10.0,
        "vanilla `Witch.getDamageAfterMagicAbsorb` records the whole damage"
    );
    assert_eq!(
        post.reductions.innate_resistance, 10.0,
        "the post event shows the innate resistance"
    );
    assert_eq!(post.health_damage, 0.0);
    assert_eq!(living(&witch).health.load(), 26.0);
}

#[test]
fn the_witch_reduces_the_value_that_the_vanilla_steps_returned() {
    let _serial = support::serial();
    let witch = spawn(&EntityType::WITCH, 452.5);
    living(&witch).add_effect(Effect {
        effect_type: &StatusEffect::RESISTANCE,
        duration: 600,
        amplifier: 0,
        ambient: false,
        show_particles: false,
        show_icon: false,
        blend: false,
    });
    let last = watch(&witch);
    // A handler halves the resistance reduction: the container damage is then 9, while the value
    // that the vanilla steps return is 8.
    modify(&witch, Reduction::MobEffects, |_, reduction| {
        reduction * 0.5
    });

    hit(&witch, 10.0, DamageType::MAGIC);

    // `Witch.getDamageAfterMagicAbsorb` takes 85% of that value of 8, not of the 9 of the container.
    let post = post(&last);
    let innate = post.container.reduction(Reduction::InnateResistance);
    assert!((innate - 6.8).abs() < 1e-5, "innate reduction {innate}");
    assert!(
        (post.health_damage - 2.2).abs() < 1e-5,
        "health damage {}",
        post.health_damage
    );
}

/// `LivingIncomingDamageEvent` comes after the returns of `hurtServer` for fire resistance.
#[test]
fn the_incoming_event_does_not_fire_for_fire_damage_that_fire_resistance_ignores() {
    let _serial = support::serial();
    let resistant = spawn(&EntityType::ZOMBIE, 454.5);
    let plain = spawn(&EntityType::ZOMBIE, 456.5);
    living(&resistant).add_effect(Effect {
        effect_type: &StatusEffect::FIRE_RESISTANCE,
        duration: 600,
        amplifier: 0,
        ambient: false,
        show_particles: false,
        show_icon: false,
        blend: false,
    });
    let fired = Arc::new(Mutex::new(Vec::new()));
    let seen = fired.clone();
    on::<EntityDamageEvent, _>(move |event| seen.lock().unwrap().push(event.entity_id));

    assert!(!living(&resistant).damage(resistant.as_ref(), 4.0, DamageType::IN_FIRE));
    assert!(living(&plain).damage(plain.as_ref(), 4.0, DamageType::IN_FIRE));

    let fired = fired.lock().unwrap();
    assert!(
        !fired.contains(&id(&resistant)),
        "no event for the resistant zombie"
    );
    assert!(fired.contains(&id(&plain)), "an event for the plain zombie");
}

/// Makes `entity` raise a shield.
fn raise_shield(entity: &Arc<dyn EntityBase>) {
    *living(entity).item_in_use.lock().unwrap() = Some(ItemStack::new(1, &Item::SHIELD));
    assert!(living(entity).is_blocking());
}

/// Vanilla `hurtServer` keeps a NaN damage until `Float.MAX_VALUE`, and `applyItemBlocking` clamps
/// it with `Mth.clamp`, which does not throw. `f32::clamp` panics on a NaN maximum, so a damage
/// that is not a number must not reach it.
#[test]
fn a_nan_damage_to_an_entity_that_blocks_with_a_shield_does_not_panic() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 600.5);
    raise_shield(&zombie);

    let outcome = std::panic::catch_unwind(AssertUnwindSafe(|| {
        living(&zombie).damage(zombie.as_ref(), f32::NAN, DamageType::MOB_ATTACK)
    }));

    assert!(outcome.is_ok(), "a NaN damage panicked in the shield block");
    assert_eq!(
        living(&zombie).health.load(),
        0.0,
        "the largest float kills"
    );
}

/// A shield that blocks an infinite damage whole leaves `inf - inf`, which vanilla turns into the
/// largest float. The hit is not blocked whole.
#[test]
fn an_infinite_damage_that_a_shield_blocks_whole_kills_with_the_largest_float() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 602.5);
    raise_shield(&zombie);
    // The shield blocks the damage that comes from the front, the +z side of a zombie that looks
    // at yaw 0.
    let front = Vector3::new(602.5, 120.0, 45.5);

    let hurt = living(&zombie).damage_with_context(
        zombie.as_ref(),
        f32::INFINITY,
        DamageType::MOB_ATTACK,
        Some(front),
        None,
        None,
    );

    assert!(hurt);
    assert_eq!(living(&zombie).health.load(), 0.0);
}

/// `NeoForge` `LivingEntity.java.patch` ("Avoid negative base damage being passed through due to
/// entity-specific damage calculations like rolled-up Armadillos"): `if (damage < 0.0F) return
/// false;` comes before the damage container and `LivingIncomingDamageEvent`. Vanilla clamps the
/// damage to 0 and goes on. The hit fires no event and starts no hurt cooldown.
#[test]
fn a_hit_with_a_negative_damage_returns_false_and_fires_no_event() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 604.5);
    let zombie_id = id(&zombie);
    let fired = Arc::new(AtomicUsize::new(0));
    let count = fired.clone();
    on::<EntityDamageEvent, _>(move |event| {
        if event.entity_id == zombie_id {
            count.fetch_add(1, Ordering::SeqCst);
        }
    });
    let last = watch(&zombie);

    assert!(!living(&zombie).damage(zombie.as_ref(), -3.0, DamageType::MAGIC));

    assert_eq!(fired.load(Ordering::SeqCst), 0, "no incoming event");
    assert!(last.lock().unwrap().is_none(), "no post event");
    assert_eq!(living(&zombie).health.load(), 20.0);
    // No cooldown started: the next hit lands whole.
    hit(&zombie, 2.0, DamageType::MAGIC);
    assert_eq!(living(&zombie).health.load(), 18.0);
}

/// `NeoForge` `CommonHooks.onEntityIncomingDamage` returns `isCanceled() || isDeadOrDying()`: a
/// hit whose incoming handler killed the entity stops there, and the entity dies once.
#[test]
fn a_hit_whose_incoming_handler_killed_the_entity_stops() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 606.5);
    let zombie_id = id(&zombie);
    let killer = zombie.clone();
    let fired = AtomicBool::new(false);
    on::<EntityDamageEvent, _>(move |event| {
        if event.entity_id == zombie_id && !fired.swap(true, Ordering::SeqCst) {
            living(&killer).damage(killer.as_ref(), 25.0, DamageType::MAGIC);
        }
    });
    let deaths = Arc::new(AtomicUsize::new(0));
    let count = deaths.clone();
    on::<EntityDeathEvent, _>(move |event| {
        if event.entity_id == zombie_id {
            count.fetch_add(1, Ordering::SeqCst);
        }
    });

    let hurt = living(&zombie).damage(zombie.as_ref(), 30.0, DamageType::MAGIC);

    assert_eq!(deaths.load(Ordering::SeqCst), 1, "one death event");
    assert!(!hurt, "the outer hit of a dead entity is cancelled");
}

/// Vanilla `lastHurt` is never negative. A handler of `EntityDamageByEntityEvent` that sets a
/// negative damage leaves a negative last damage, and the next hit within the hurt cooldown takes a
/// negative invulnerability reduction: it deals more than its own damage.
#[test]
fn a_negative_damage_of_a_by_entity_handler_does_not_raise_the_next_hit_in_the_cooldown() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 608.5);
    let attacker = spawn(&EntityType::ZOMBIE, 610.5);
    let zombie_id = id(&zombie);
    let first = AtomicBool::new(true);
    on::<EntityDamageByEntityEvent, _>(move |event| {
        if event.entity_id == zombie_id && first.swap(false, Ordering::SeqCst) {
            event.damage = -5.0;
        }
    });
    let hit_by = |damage| {
        living(&zombie).damage_with_context(
            zombie.as_ref(),
            damage,
            DamageType::MAGIC,
            None,
            Some(attacker.as_ref()),
            Some(attacker.as_ref()),
        )
    };

    hit_by(4.0);
    hit_by(1.0);

    // The first hit deals 0, the second 1.
    assert_eq!(living(&zombie).health.load(), 19.0);
}

/// The same for `EntityDamageByBlockEvent`.
#[test]
fn a_negative_damage_of_a_by_block_handler_does_not_raise_the_next_hit_in_the_cooldown() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 612.5);
    let zombie_id = id(&zombie);
    let first = AtomicBool::new(true);
    on::<EntityDamageByBlockEvent, _>(move |event| {
        if event.entity_id == zombie_id && first.swap(false, Ordering::SeqCst) {
            event.damage = -5.0;
        }
    });
    let block = Vector3::new(612.5, 121.0, 40.5);
    let hit_by_block = |damage| {
        living(&zombie).damage_with_context(
            zombie.as_ref(),
            damage,
            DamageType::MAGIC,
            Some(block),
            None,
            None,
        )
    };

    hit_by_block(4.0);
    hit_by_block(1.0);

    assert_eq!(living(&zombie).health.load(), 19.0);
}

/// The events show the damage that the hit starts with, never a number that vanilla cannot use: a
/// damage that is not a number is the largest float, as the vanilla hurt ends up with.
#[test]
fn the_original_damage_of_the_events_is_never_not_a_number() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 614.5);
    let last = watch(&zombie);

    hit(&zombie, f32::NAN, DamageType::MAGIC);

    assert_eq!(post(&last).original_damage, f32::MAX);
}

/// `NeoForge` sets the absorption reduction after `onLivingDamagePre`, so a function that a Pre
/// handler adds for it runs.
#[test]
fn an_absorption_function_added_in_the_pre_event_runs() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 616.5);
    let zombie_id = id(&zombie);
    living(&zombie).set_absorption(4.0);
    on::<LivingDamageEventPre, _>(move |event| {
        if id(&event.entity) == zombie_id {
            event
                .container_mut()
                .add_modifier(Reduction::Absorption, |_, _| 0.0);
        }
    });

    hit(&zombie, 2.0, DamageType::MAGIC);

    assert_eq!(living(&zombie).absorption.load(), 4.0);
    assert_eq!(living(&zombie).health.load(), 18.0);
}

/// A hit from the front, on the side that a zombie with a raised shield blocks.
fn front_hit(entity: &Arc<dyn EntityBase>, x: f64, damage: f32) -> bool {
    living(entity).damage_with_context(
        entity.as_ref(),
        damage,
        DamageType::MOB_ATTACK,
        Some(Vector3::new(x, 120.0, 45.5)),
        None,
        None,
    )
}

/// The container shows a handler the largest float for a damage that is not finite, but the hit
/// keeps its own damage unless a handler changes it: vanilla and `NeoForge` give the same result
/// with and without a listener. A NaN damage is not blocked by a shield and then kills.
#[test]
fn a_nan_damage_from_the_front_kills_when_a_handler_changes_nothing() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 700.5);
    let zombie_id = id(&zombie);
    on::<EntityDamageEvent, _>(move |event| {
        // A handler that only reads.
        let _ = (event.entity_id == zombie_id, event.damage());
    });
    raise_shield(&zombie);

    assert!(front_hit(&zombie, 700.5, f32::NAN));
    assert_eq!(living(&zombie).health.load(), 0.0);
}

/// An infinite damage that a shield blocks whole leaves `inf - inf`: the hit kills, whether a
/// handler listens or not.
#[test]
fn an_infinite_damage_from_the_front_kills_when_a_handler_changes_nothing() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 702.5);
    on::<EntityDamageEvent, _>(|_| {});
    raise_shield(&zombie);

    assert!(front_hit(&zombie, 702.5, f32::INFINITY));
    assert_eq!(living(&zombie).health.load(), 0.0);
}

/// A handler that sets the damage of a hit that was not finite decides it.
#[test]
fn a_handler_that_sets_the_damage_of_a_nan_hit_decides_it() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 704.5);
    let zombie_id = id(&zombie);
    on::<EntityDamageEvent, _>(move |event| {
        if event.entity_id == zombie_id {
            event.set_damage(5.0);
        }
    });

    assert!(living(&zombie).damage(zombie.as_ref(), f32::NAN, DamageType::MAGIC));
    assert_eq!(living(&zombie).health.load(), 15.0);
}

/// `ItemEntity.hurtServer` takes the damage as it is: a NaN damage does not destroy an item, also
/// when a handler listens and changes nothing.
#[test]
fn a_nan_damage_does_not_destroy_an_item_when_a_handler_changes_nothing() {
    let _serial = support::serial();
    let world = support::world();
    let item = Arc::new(ItemEntity::new(
        Entity::new(
            world.clone(),
            Vector3::new(706.5, 120.0, 40.5),
            &EntityType::ITEM,
        ),
        ItemStack::new(1, &Item::STICK),
    ));
    world.spawn_entity(item.clone());
    let item_id = item.get_entity().entity_id;
    on::<EntityDamageEvent, _>(move |event| {
        let _ = (event.entity_id == item_id, event.damage());
    });

    assert!(item.damage(item.as_ref(), f32::NAN, DamageType::GENERIC));
    assert!(!item.get_entity().is_removed());
}

/// Vanilla `Armadillo.hurtServer` turns the damage of a rolled up armadillo into
/// `(damage - 1) / 2`, which is negative below 1. `NeoForge` `LivingEntity.hurtServer` ("Avoid
/// negative base damage being passed through due to entity-specific damage calculations like
/// rolled-up Armadillos") returns false for it before the damage container and the incoming
/// event; vanilla clamps it to 0 later and goes on.
#[test]
fn a_rolled_up_armadillo_fires_no_incoming_event_for_a_hit_below_one() {
    let _serial = support::serial();
    let armadillo = spawn(&EntityType::ARMADILLO, 708.5);
    armadillo
        .cast_any()
        .downcast_ref::<ArmadilloEntity>()
        .unwrap()
        .switch_to_state(ArmadilloState::Scared);
    let armadillo_id = id(&armadillo);
    let fired = Arc::new(AtomicUsize::new(0));
    let count = fired.clone();
    on::<EntityDamageEvent, _>(move |event| {
        if event.entity_id == armadillo_id {
            count.fetch_add(1, Ordering::SeqCst);
        }
    });

    assert!(!armadillo.damage(armadillo.as_ref(), 0.0, DamageType::GENERIC));
    assert_eq!(fired.load(Ordering::SeqCst), 0, "no incoming event");
}

/// A closed shulker reduces the damage in `modify_incoming_damage`: a negative damage stays
/// negative there, and `NeoForge` ends the hit before the event, as for any negative damage.
#[test]
fn a_closed_shulker_fires_no_incoming_event_for_a_negative_damage() {
    let _serial = support::serial();
    let shulker = spawn(&EntityType::SHULKER, 710.5);
    let shulker_id = id(&shulker);
    let fired = Arc::new(AtomicUsize::new(0));
    let count = fired.clone();
    on::<EntityDamageEvent, _>(move |event| {
        if event.entity_id == shulker_id {
            count.fetch_add(1, Ordering::SeqCst);
        }
    });

    assert!(!shulker.damage(shulker.as_ref(), -3.0, DamageType::MOB_ATTACK));
    assert_eq!(fired.load(Ordering::SeqCst), 0, "no incoming event");
}

/// `CommonHooks.onEntityIncomingDamage` stops a hit whose handler killed the entity. The handlers
/// of the two events that fire after it, `EntityDamageByEntityEvent` and `EntityDamageByBlockEvent`,
/// get the same check: the entity dies once.
#[test]
fn a_by_entity_handler_that_kills_the_entity_gives_one_death_event() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 712.5);
    let attacker = spawn(&EntityType::ZOMBIE, 714.5);
    let zombie_id = id(&zombie);
    let killer = zombie.clone();
    let once = AtomicBool::new(false);
    on::<EntityDamageByEntityEvent, _>(move |event| {
        if event.entity_id == zombie_id && !once.swap(true, Ordering::SeqCst) {
            living(&killer).damage(killer.as_ref(), 25.0, DamageType::MAGIC);
        }
    });
    let deaths = Arc::new(AtomicUsize::new(0));
    let count = deaths.clone();
    on::<EntityDeathEvent, _>(move |event| {
        if event.entity_id == zombie_id {
            count.fetch_add(1, Ordering::SeqCst);
        }
    });

    let hurt = living(&zombie).damage_with_context(
        zombie.as_ref(),
        30.0,
        DamageType::MOB_ATTACK,
        None,
        Some(attacker.as_ref()),
        Some(attacker.as_ref()),
    );

    assert_eq!(deaths.load(Ordering::SeqCst), 1, "one death event");
    assert!(!hurt, "the outer hit of a dead entity is cancelled");
}

#[test]
fn a_by_block_handler_that_kills_the_entity_gives_one_death_event() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 716.5);
    let zombie_id = id(&zombie);
    let killer = zombie.clone();
    let once = AtomicBool::new(false);
    on::<EntityDamageByBlockEvent, _>(move |event| {
        if event.entity_id == zombie_id && !once.swap(true, Ordering::SeqCst) {
            living(&killer).damage(killer.as_ref(), 25.0, DamageType::MAGIC);
        }
    });
    let deaths = Arc::new(AtomicUsize::new(0));
    let count = deaths.clone();
    on::<EntityDeathEvent, _>(move |event| {
        if event.entity_id == zombie_id {
            count.fetch_add(1, Ordering::SeqCst);
        }
    });

    let hurt = living(&zombie).damage_with_context(
        zombie.as_ref(),
        30.0,
        DamageType::CACTUS,
        Some(Vector3::new(716.5, 120.0, 41.5)),
        None,
        None,
    );

    assert_eq!(deaths.load(Ordering::SeqCst), 1, "one death event");
    assert!(!hurt, "the outer hit of a dead entity is cancelled");
}

/// `NeoForge` 26.4.1 `LivingEntity.java.patch`, `applyItemBlocking` ("Fall back to vanilla
/// behavior"): a hit of zero damage whose type bypasses the shield is not blocked. A snowball
/// is a weapon that a shield blocks at zero damage (`KNOCKS_BACK_PLAYERS_EVEN_WITH_ZERO_DAMAGE`).
#[test]
fn a_zero_damage_that_bypasses_the_shield_is_not_blocked() {
    let _serial = support::serial();
    let snowball = SnowballEntity::new(Entity::new(
        support::world(),
        Vector3::new(720.5, 120.0, 45.5),
        &EntityType::SNOWBALL,
    ));
    let snowball_hit = |x: f64, damage_type| {
        let zombie = spawn(&EntityType::ZOMBIE, x);
        raise_shield(&zombie);
        living(&zombie).damage_with_context(
            zombie.as_ref(),
            0.0,
            damage_type,
            Some(Vector3::new(x, 120.0, 45.5)),
            Some(&snowball),
            None,
        )
    };

    assert!(
        !snowball_hit(720.5, DamageType::THROWN),
        "the shield blocks the hit"
    );
    assert!(
        snowball_hit(722.5, DamageType::MAGIC),
        "magic bypasses the shield"
    );
}
