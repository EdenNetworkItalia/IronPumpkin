//! The `NeoForge` living entity events (`event.entity.living`, task 2.15 of
//! `openspec/changes/archive/2026-12-29-neoforge-shaped-plugin-api`) as Pumpkin events: one test per row that fires
//! from its `NeoForge` fire site, and the cancel and write-back tests of the family, against a
//! server of the support module.
//!
//! Each test filters its handlers by the id of its own entity, because the handlers stay
//! registered on the shared server.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    sync::{
        Arc, Mutex,
        atomic::{AtomicBool, Ordering},
    },
    time::{Duration, Instant},
};

use pumpkin_core::{
    entity::{
        Entity, EntityBase,
        boss::wither::WitherEntity,
        experience_orb::ExperienceOrbEntity,
        item::ItemEntity,
        living::LivingEntity,
        mob::{Mob, hoglin::HoglinEntity, piglin::PiglinEntity},
        passive::villager::VillagerEntity,
        player::Player,
        r#type::from_type,
    },
    item::{
        ItemBehaviour,
        items::{bow::BowItem, crossbow::CrossbowItem},
    },
    plugin::{
        BoxFuture, Cancellable, EventHandler, EventPriority, ParentEventHandler, Payload,
        entity::item_spawn::ItemSpawnEvent,
        events::entity::EntityRegainHealthEvent,
        living::{
            CanContinueSleepingEvent, EffectParticleModificationEvent, ItemDrop,
            LivingConversionEventPost, LivingDamageEventPost, LivingDamageEventPre,
            LivingDestroyBlockEvent, LivingDropsEvent, LivingDrownEvent, LivingEntityUseItemEvent,
            LivingEntityUseItemEventStart, LivingEntityUseItemEventStop,
            LivingEntityUseItemEventTick, LivingEventLivingJumpEvent,
            LivingEventLivingVisibilityEvent, LivingExperienceDropEvent, LivingFallEvent,
            LivingGetProjectileEvent, LivingKnockBackEvent, LivingShieldBlockEvent,
            MobEffectEventApplicable, MobEffectEventApplicableResult,
        },
    },
    server::Server,
    world::capture_item_drops,
};
use pumpkin_data::{
    Block, damage::DamageType, data_component_impl::EquipmentSlot, dynamic::ContentIds,
    effect::StatusEffect, entity::EntityType, item::Item, item_stack::ItemStack,
    packet::CURRENT_MC_VERSION, potion::Effect,
};
use pumpkin_inventory::inventory::Inventory;
use pumpkin_protocol::EncodingKey;
use pumpkin_util::{
    Hand,
    math::{position::BlockPos, vector3::Vector3},
};
use pumpkin_world::world::BlockFlags;

type Log = Arc<Mutex<Vec<String>>>;

fn log() -> Log {
    Arc::new(Mutex::new(Vec::new()))
}

fn push(log: &Log, entry: impl Into<String>) {
    log.lock().unwrap().push(entry.into());
}

fn entries(log: &Log) -> Vec<String> {
    log.lock().unwrap().clone()
}

/// A blocking handler that runs a closure on the event.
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

/// Registers a blocking handler for `E` with priority `Normal` and without receive-canceled.
fn on<E, F>(handler: F)
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync + 'static,
{
    support::server().plugin_manager.register_with::<E, _>(
        Arc::new(Blocking(handler, PhantomData)),
        EventPriority::Normal,
        true,
        false,
    );
}

fn id(entity: &Arc<dyn EntityBase>) -> i32 {
    entity.get_entity().entity_id
}

/// Spawns a mob of `entity_type` at `x`, in the air and away from the other tests.
fn spawn(entity_type: &'static EntityType, x: f64) -> Arc<dyn EntityBase> {
    let world = support::world();
    let entity = from_type(
        entity_type,
        Vector3::new(x, 120.0, 0.5),
        &world,
        uuid::Uuid::new_v4(),
    );
    world.spawn_entity(entity.clone());
    entity
}

fn living(entity: &Arc<dyn EntityBase>) -> &LivingEntity {
    entity.get_living_entity().unwrap()
}

/// A player of its own at `x`.
fn player_at(name: &str, x: f64) -> Arc<Player> {
    let player = support::player(name);
    player
        .living_entity
        .entity
        .set_pos(Vector3::new(x, 100.0, 0.5));
    player
}

/// Loads the chunk of `pos` for the rest of the process.
fn load(pos: BlockPos) {
    let world = support::world();
    let chunk = pos.chunk_position();
    {
        let mut loading = world.level.chunk_loading.lock().unwrap();
        loading.add_force_ticket(chunk);
        loading.send_change();
    };
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !world.level.is_chunk_loaded(&chunk) {
        assert!(Instant::now() < deadline, "the chunk of {pos} did not load");
        std::thread::sleep(Duration::from_millis(10));
    }
}

const fn speed(duration: i32) -> Effect {
    Effect {
        effect_type: &StatusEffect::SPEED,
        duration,
        amplifier: 0,
        ambient: false,
        show_particles: true,
        show_icon: true,
        blend: false,
    }
}

/// `LivingHealEvent` (`EntityRegainHealthEvent`) sets the amount that `LivingEntity.heal` adds:
/// `heal = EventHooks.onLivingHeal(this, heal)`.
#[test]
fn change_a_settable_field_living_heal_event() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 336.5);
    let zombie_id = id(&zombie);
    on::<EntityRegainHealthEvent, _>(move |event| {
        if event.entity_id == zombie_id {
            event.amount = 3.0;
        }
    });
    living(&zombie).set_health(5.0);

    living(&zombie).heal(1.0);

    assert_eq!(living(&zombie).health.load(), 8.0);
}

/// `LivingEntity.heal` of `NeoForge` fires `LivingHealEvent` for every call, also with an amount
/// of 0 and for the dead, and then heals only an amount above 0 and a living entity. A cancel
/// heals nothing.
#[test]
fn living_heal_event_fires_for_every_heal_and_heals_only_a_positive_amount() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 352.5);
    let zombie_id = id(&zombie);
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<EntityRegainHealthEvent, _>(move |event| {
        if event.entity_id == zombie_id {
            push(&seen_by_handler, event.amount.to_string());
            if event.amount == 0.0 {
                event.amount = 2.0;
            } else if event.amount == 1.5 {
                event.set_cancelled(true);
            }
        }
    });
    let health = || living(&zombie).health.load();
    living(&zombie).set_health(10.0);

    living(&zombie).heal(0.0);
    assert_eq!(health(), 12.0);
    living(&zombie).heal(-4.0);
    assert_eq!(health(), 12.0);
    living(&zombie).heal(1.5);
    assert_eq!(health(), 12.0);
    living(&zombie).set_health(0.0);
    living(&zombie).heal(5.0);
    assert_eq!(health(), 0.0);

    assert_eq!(entries(&seen), ["0", "-4", "1.5", "5"]);
}

/// `LivingDamageEvent.Pre` (`LivingDamageEventPre`) fires after the reductions with a settable
/// damage that the health takes, and `LivingDamageEvent.Post` (`LivingDamageEventPost`) fires
/// after the health changed.
#[test]
fn change_a_settable_field_living_damage_event_pre() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 16.5);
    let zombie_id = id(&zombie);
    let seen = log();
    let (pre, post) = (seen.clone(), seen.clone());
    on::<LivingDamageEventPre, _>(move |event| {
        if id(&event.entity) == zombie_id {
            push(
                &pre,
                format!(
                    "pre {} {} {}",
                    event.original_damage,
                    event.new_damage(),
                    event.source.damage_type == DamageType::GENERIC
                ),
            );
            event.set_new_damage(1.0);
        }
    });
    on::<LivingDamageEventPost, _>(move |event| {
        if id(&event.entity) == zombie_id {
            push(
                &post,
                format!(
                    "post {} {} {} {}",
                    event.original_damage,
                    event.inflicted_damage,
                    event.health_damage,
                    event.should_cause_side_effects
                ),
            );
        }
    });
    let health = living(&zombie).health.load();

    assert!(living(&zombie).damage(zombie.as_ref(), 5.0, DamageType::GENERIC));

    assert_eq!(living(&zombie).health.load(), health - 1.0);
    assert_eq!(entries(&seen), ["pre 5 5 true", "post 5 1 1 true"]);
}

/// `LivingShieldBlockEvent` fires for a damage to a player that holds up a shield. With
/// `blocked` set to `false` the shield blocks nothing.
#[test]
fn change_a_settable_field_living_shield_block_event() {
    let _serial = support::serial();
    let player = player_at("Blocker", 2000.5);
    let player_id = player.entity_id();
    let shield = ItemStack::new(1, &Item::SHIELD);
    player.living_entity.set_active_hand(
        Hand::Right,
        shield.clone(),
        shield.get_max_use_time() - 10,
    );
    let unblock = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let seen = log();
    let (observed, flag) = (seen.clone(), unblock.clone());
    on::<LivingShieldBlockEvent, _>(move |event| {
        if id(&event.entity) == player_id {
            push(
                &observed,
                format!(
                    "{} {} {} {}",
                    event.damage, event.blocked_damage, event.original_blocked, event.blocked
                ),
            );
            event.blocked = !flag.load(Ordering::Relaxed);
        }
    });
    // In front of the player, which looks along +z.
    let front = Some(Vector3::new(2000.5, 100.0, 3.5));
    let health = player.living_entity.health.load();
    let hit = || {
        player.living_entity.damage_with_context(
            player.as_ref(),
            4.0,
            DamageType::MOB_ATTACK,
            front,
            None,
            None,
        )
    };

    assert!(!hit(), "the shield blocks the damage");
    assert_eq!(player.living_entity.health.load(), health);
    unblock.store(true, Ordering::Relaxed);
    assert!(hit());
    assert_eq!(player.living_entity.health.load(), health - 4.0);
    assert_eq!(entries(&seen), ["4 4 true true", "4 4 true true"]);
}

struct UseProbe(Log, i32);

impl ParentEventHandler for UseProbe {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut (dyn Payload + Send + Sync),
    ) -> BoxFuture<'a, ()> {
        if <dyn Payload>::downcast_ref::<LivingEntityUseItemEventStart>(event)
            .is_some_and(|start| id(&start.entity) == self.1)
        {
            push(&self.0, format!("parent {}", event.get_name()));
        }
        Box::pin(async {})
    }
}

/// `LivingEntityUseItemEvent.Start` (`LivingEntityUseItemEventStart`) fires when an item use
/// starts, also for a handler on the parent `LivingEntityUseItemEvent`. A cancel starts no use.
#[test]
fn cancel_living_entity_use_item_event_start() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 32.5);
    let zombie_id = id(&zombie);
    let seen = log();
    let observed = seen.clone();
    on::<LivingEntityUseItemEventStart, _>(move |event| {
        if id(&event.entity) == zombie_id {
            push(
                &observed,
                format!("start {} {}", event.item.item.registry_key, event.duration),
            );
            event.set_cancelled(true);
        }
    });
    support::server()
        .plugin_manager
        .register_parent::<LivingEntityUseItemEvent, _>(
            Arc::new(UseProbe(seen.clone(), zombie_id)),
            EventPriority::Low,
            true,
            true,
        );

    living(&zombie).set_active_hand(Hand::Right, ItemStack::new(1, &Item::BREAD), 32);

    assert!(living(&zombie).item_in_use.lock().unwrap().is_none());
    assert_eq!(
        entries(&seen),
        ["start bread 32", "parent LivingEntityUseItemEventStart"]
    );
}

/// Starts to eat a bread. `LivingEntity.updatingUsingItem` stops the use of an item that is not in
/// the hand.
fn eat_bread(entity: &Arc<dyn EntityBase>) {
    let bread = ItemStack::new(1, &Item::BREAD);
    living(entity).set_item_slot(entity.as_ref(), &EquipmentSlot::MAIN_HAND, bread.clone());
    living(entity).set_active_hand(Hand::Right, bread, 32);
}

/// `LivingEntityUseItemEvent.Tick` (`LivingEntityUseItemEventTick`) fires in each tick of a use.
/// A duration of 0 finishes the use of a consumable in that tick.
#[test]
fn change_a_settable_field_living_entity_use_item_event_tick() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 48.5);
    let zombie_id = id(&zombie);
    let seen = log();
    let observed = seen.clone();
    on::<LivingEntityUseItemEventTick, _>(move |event| {
        if id(&event.entity) == zombie_id {
            push(&observed, format!("tick {}", event.duration));
            event.duration = 0;
        }
    });
    eat_bread(&zombie);

    living(&zombie).tick(zombie.as_ref(), support::server());

    assert_eq!(entries(&seen), ["tick 32"]);
    assert!(
        living(&zombie).item_in_use.lock().unwrap().is_none(),
        "the use finished"
    );
}

fn bow_and_arrows(player: &Player, arrows: u8) {
    let inventory = player.inventory();
    inventory.set_selected_slot(0);
    inventory.set_stack(0, ItemStack::new(1, &Item::BOW));
    inventory.set_stack(1, ItemStack::new(arrows, &Item::ARROW));
}

fn arrows(player: &Player) -> u8 {
    player.inventory().get_stack(1).item_count
}

/// `LivingEntityUseItemEvent.Stop` (`LivingEntityUseItemEventStop`) fires when the player
/// releases a drawn bow. A cancel shoots nothing, and the use still stops.
#[test]
fn cancel_living_entity_use_item_event_stop() {
    let _serial = support::serial();
    let player = player_at("Releaser", 2100.5);
    let player_id = player.entity_id();
    bow_and_arrows(&player, 4);
    let seen = log();
    let observed = seen.clone();
    on::<LivingEntityUseItemEventStop, _>(move |event| {
        if id(&event.entity) == player_id {
            push(&observed, format!("stop {}", event.duration));
            event.set_cancelled(true);
        }
    });
    player.living_entity.set_active_hand(
        Hand::Right,
        ItemStack::new(1, &Item::BOW),
        BowItem::USE_DURATION - 20,
    );

    player.release_using_item();

    assert_eq!(
        entries(&seen),
        [format!("stop {}", BowItem::USE_DURATION - 20)]
    );
    assert_eq!(arrows(&player), 4, "a cancel shoots nothing");
    assert!(player.living_entity.item_in_use.lock().unwrap().is_none());
}

/// `LivingGetProjectileEvent` fires when a bow looks for its arrow. A projectile that a handler
/// sets is shot, and the arrows in the inventory stay.
#[test]
fn change_a_settable_field_living_get_projectile_event() {
    let _serial = support::serial();
    let player = player_at("Quiver", 2200.5);
    let player_id = player.entity_id();
    bow_and_arrows(&player, 4);
    let seen = log();
    let observed = seen.clone();
    on::<LivingGetProjectileEvent, _>(move |event| {
        if id(&event.entity) == player_id {
            push(
                &observed,
                format!(
                    "{} {} {}",
                    event.projectile_weapon.item.registry_key,
                    event.projectile.item.registry_key,
                    event.projectile.item_count
                ),
            );
            event.projectile = ItemStack::new(1, &Item::SPECTRAL_ARROW);
        }
    });
    player
        .living_entity
        .item_use_time
        .store(BowItem::USE_DURATION - 20, Ordering::Relaxed);

    BowItem::release_bow(&player, &ItemStack::new(1, &Item::BOW));

    assert_eq!(entries(&seen), ["bow arrow 4"]);
    assert_eq!(arrows(&player), 4, "the replaced projectile takes no arrow");
}

/// `LivingKnockBackEvent` fires for the knockback of a damage, before the knockback resistance.
/// A cancel gives no knockback.
#[test]
fn cancel_living_knock_back_event() {
    let _serial = support::serial();
    let attacker = player_at("Pusher", 64.5);
    let zombie = spawn(&EntityType::ZOMBIE, 66.5);
    let zombie_id = id(&zombie);
    let seen = log();
    let observed = seen.clone();
    on::<LivingKnockBackEvent, _>(move |event| {
        if id(&event.entity) == zombie_id {
            push(
                &observed,
                format!("{} {}", event.strength, event.original_strength),
            );
            event.set_cancelled(true);
        }
    });

    assert!(living(&zombie).damage_with_context(
        zombie.as_ref(),
        1.0,
        DamageType::PLAYER_ATTACK,
        None,
        Some(attacker.as_ref()),
        Some(attacker.as_ref()),
    ));

    assert_eq!(entries(&seen), ["0.4 0.4"]);
    let velocity = zombie.get_entity().velocity.load();
    assert!(velocity.x == 0.0 && velocity.z == 0.0, "no knockback");
}

/// `LivingFallEvent` fires when a mob lands, with a settable distance.
#[test]
fn change_a_settable_field_living_fall_event() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 80.5);
    let zombie_id = id(&zombie);
    let seen = log();
    let observed = seen.clone();
    on::<LivingFallEvent, _>(move |event| {
        if id(&event.entity) == zombie_id {
            push(
                &observed,
                format!("{} {}", event.distance, event.damage_multiplier),
            );
            event.distance = 4.0;
        }
    });
    let health = living(&zombie).health.load();

    living(&zombie).handle_fall_damage(zombie.as_ref(), 10.0, 1.0);

    assert_eq!(entries(&seen), ["10 1"]);
    // 4 blocks minus the safe fall distance of 3.
    assert_eq!(living(&zombie).health.load(), health - 1.0);
}

/// `LivingDrownEvent` fires for a player out of air under water. `damage_amount` is settable.
#[test]
fn change_a_settable_field_living_drown_event() {
    let _serial = support::serial();
    let player = player_at("Diver", 2300.5);
    let player_id = player.entity_id();
    let eye = BlockPos::new(2300, 101, 0);
    load(eye);
    let world = support::world();
    let water = Block::WATER.default_state.id;
    world.set_block_state(&eye, water, BlockFlags::empty());
    world.set_block_state(&eye.down(), water, BlockFlags::empty());
    let seen = log();
    let observed = seen.clone();
    on::<LivingDrownEvent, _>(move |event| {
        if id(&event.entity) == player_id {
            push(
                &observed,
                format!("{} {}", event.drowning, event.damage_amount),
            );
            event.damage_amount = 5.0;
        }
    });
    let breath = &player.breath_manager;
    breath.air_supply.store(1, Ordering::Relaxed);
    breath.drowning_tick.store(19, Ordering::Relaxed);
    let health = player.living_entity.health.load();

    breath.tick(&player);

    assert_eq!(entries(&seen), ["true 2"]);
    assert_eq!(player.living_entity.health.load(), health - 5.0);
}

/// The experience points of the orbs near `pos`: the value of an orb times the orbs merged into
/// it, so the sum does not depend on how the orbs merge.
fn orb_points_near(pos: Vector3<f64>) -> i32 {
    support::world()
        .entities
        .load()
        .iter()
        .filter(|entity| entity.get_entity().pos.load().squared_distance_to_vec(&pos) < 4.0)
        .filter_map(|entity| entity.cast_any().downcast_ref::<ExperienceOrbEntity>())
        .map(|orb| orb.value() * orb.count())
        .sum()
}

/// `LivingExperienceDropEvent` fires when a player kills a mob. A cancel drops no experience.
#[test]
fn cancel_living_experience_drop_event() {
    let _serial = support::serial();
    let killer = player_at("Hunter", 96.5);
    let zombie = spawn(&EntityType::ZOMBIE, 98.5);
    let zombie_id = id(&zombie);
    let seen = log();
    let observed = seen.clone();
    on::<LivingExperienceDropEvent, _>(move |event| {
        if id(&event.entity) == zombie_id {
            push(
                &observed,
                format!(
                    "{} {}",
                    event.attacking_player.as_ref().unwrap().gameprofile.name,
                    event.original_experience > 0
                ),
            );
            event.set_cancelled(true);
        }
    });
    let pos = zombie.get_entity().pos.load();

    living(&zombie).damage_with_context(
        zombie.as_ref(),
        1000.0,
        DamageType::GENERIC,
        None,
        Some(killer.as_ref()),
        Some(killer.as_ref()),
    );

    assert_eq!(entries(&seen), ["Hunter true"]);
    assert_eq!(orb_points_near(pos), 0);
}

/// A villager of its own at `x` with a sword and a helmet that it always drops, and no loot table
/// entries: the drops of its death are those two stacks.
fn villager_with_two_drops(x: f64) -> Arc<dyn EntityBase> {
    let villager = spawn(&EntityType::VILLAGER, x);
    let mob = villager.get_mob().unwrap().get_mob_entity();
    mob.set_item_slot_and_drop_when_killed(
        &EquipmentSlot::MAIN_HAND,
        ItemStack::new(1, &Item::DIAMOND_SWORD),
    );
    mob.set_item_slot_and_drop_when_killed(
        &EquipmentSlot::HEAD,
        ItemStack::new(1, &Item::IRON_HELMET),
    );
    villager
}

/// Logs each `LivingDropsEvent` of the entity `entity_id` as `drops <items> <damage type> <recently
/// hit>` and each `ItemSpawnEvent` near `x` as `spawn <item>`, and runs `handle` on the event.
fn log_drops(entity_id: i32, x: f64, handle: fn(&mut LivingDropsEvent)) -> Log {
    let seen = log();
    let sink = seen.clone();
    on::<LivingDropsEvent, _>(move |event| {
        if id(&event.entity) == entity_id {
            let mut names: Vec<_> = event
                .drops
                .iter()
                .map(|drop| drop.stack.item.registry_key)
                .collect();
            names.sort_unstable();
            push(
                &sink,
                format!(
                    "drops {} {} {}",
                    names.join(","),
                    event.source.damage_type.message_id,
                    event.recently_hit
                ),
            );
            handle(event);
        }
    });
    let sink = seen.clone();
    on::<ItemSpawnEvent, _>(move |event| {
        if (event.position.x - x).abs() < 2.0 && event.position.z.abs() < 3.0 {
            push(&sink, format!("spawn {}", event.item_name));
        }
    });
    seen
}

/// `LivingEntity.dropAllDeathLoot` of `NeoForge` holds the drops of the death between
/// `captureDrops(new ArrayList<>())` and `captureDrops(null)`, and `CommonHooks.onLivingDrops`
/// fires `LivingDropsEvent` once with them. A handler removes the helmet and adds an emerald: the
/// item entities that join the level are the sword and the emerald, each after the event.
#[test]
fn a_mob_death_fires_the_drops_event_once_and_spawns_the_list_that_the_handler_left() {
    let _serial = support::serial();
    let villager = villager_with_two_drops(6400.5);
    let seen = log_drops(id(&villager), 6400.5, |event| {
        event
            .drops
            .retain(|drop| drop.stack.item.id != Item::IRON_HELMET.id);
        event.drops.push(ItemDrop {
            stack: ItemStack::new(2, &Item::EMERALD),
            position: Vector3::new(6400.5, 120.0, 0.5),
            velocity: Vector3::new(0.0, 0.2, 0.0),
            extended_lifetime: false,
        });
    });

    living(&villager).damage_with_context(
        villager.as_ref(),
        1000.0,
        DamageType::GENERIC,
        None,
        None,
        None,
    );

    let mut seen = entries(&seen);
    let mut spawned = seen.split_off(1);
    spawned.sort();
    assert_eq!(seen, ["drops diamond_sword,iron_helmet generic false"]);
    assert_eq!(spawned, ["spawn diamond_sword", "spawn emerald"]);
}

/// `recentlyHit` is `lastHurtByPlayerMemoryTime > 0`: a player kill sets it. A cancel of the
/// event drops nothing: no `ItemSpawnEvent` fires and no item entity joins the level.
#[test]
fn a_cancel_of_the_drops_event_drops_nothing_of_a_mob() {
    let _serial = support::serial();
    let killer = player_at("DropsHunter", 6416.5);
    let villager = villager_with_two_drops(6418.5);
    let seen = log_drops(id(&villager), 6418.5, |event| event.set_cancelled(true));

    living(&villager).damage_with_context(
        villager.as_ref(),
        1000.0,
        DamageType::GENERIC,
        None,
        Some(killer.as_ref()),
        Some(killer.as_ref()),
    );

    assert_eq!(
        entries(&seen),
        ["drops diamond_sword,iron_helmet generic true"]
    );
    let items = support::world()
        .entities
        .load()
        .iter()
        .filter(|entity| {
            entity
                .get_entity()
                .pos
                .load()
                .squared_distance_to_vec(&Vector3::new(6418.5, 120.0, 0.5))
                < 16.0
        })
        .filter(|entity| entity.cast_any().downcast_ref::<ItemEntity>().is_some())
        .count();
    assert_eq!(items, 0);
}

/// Sets the difficulty of the support world and restores the old one when dropped.
struct Difficulty(pumpkin_util::difficulty::Difficulty);

impl Difficulty {
    fn set(difficulty: pumpkin_util::difficulty::Difficulty) -> Self {
        let world = support::world();
        let previous = world.level_info.load().difficulty;
        world.set_difficulty(difficulty);
        Self(previous)
    }
}

impl Drop for Difficulty {
    fn drop(&mut self) {
        support::world().set_difficulty(self.0);
    }
}

/// `LivingEntity.die` runs `dropAllDeathLoot` only when `killedEntity` of the killer accepts the
/// kill. A zombie on hard difficulty refuses the kill of a villager, which becomes a zombie
/// villager: the villager drops no loot and no equipment, and no `LivingDropsEvent` fires.
#[test]
fn a_kill_that_the_killer_refuses_fires_no_drops_event_and_drops_nothing() {
    let _serial = support::serial();
    let _hard = Difficulty::set(pumpkin_util::difficulty::Difficulty::Hard);
    let villager = villager_with_two_drops(7120.5);
    let zombie = spawn(&EntityType::ZOMBIE, 7123.5);
    let seen = log_drops(id(&villager), 7120.5, |_| {});

    living(&villager).damage_with_context(
        villager.as_ref(),
        1000.0,
        DamageType::MOB_ATTACK,
        None,
        Some(zombie.as_ref()),
        Some(zombie.as_ref()),
    );

    assert!(living(&villager).dead.load(Ordering::Relaxed));
    assert!(
        support::world()
            .get_entity_by_id(id(&villager))
            .is_none_or(|entity| entity.get_entity().is_removed()),
        "the villager did not convert, so the zombie did not refuse the kill"
    );
    assert!(entries(&seen).is_empty());
}

/// Logs `spawn <item>` for each `ItemSpawnEvent` within 3 blocks of `x` on the axis z = 0.
fn log_spawns(x: f64) -> Log {
    let seen = log();
    let sink = seen.clone();
    on::<ItemSpawnEvent, _>(move |event| {
        if (event.position.x - x).abs() < 3.0 && event.position.z.abs() < 3.0 {
            push(&sink, format!("spawn {}", event.item_name));
        }
    });
    seen
}

/// Logs `<tag> <items>` into `sink` for each `LivingDropsEvent` of the entity `entity_id`.
fn log_drops_of(entity_id: i32, tag: &'static str, sink: &Log) {
    let sink = sink.clone();
    on::<LivingDropsEvent, _>(move |event| {
        if id(&event.entity) == entity_id {
            let mut names: Vec<_> = event
                .drops
                .iter()
                .map(|drop| drop.stack.item.registry_key)
                .collect();
            names.sort_unstable();
            push(&sink, format!("{tag} {}", names.join(",")));
        }
    });
}

fn kill(entity: &Arc<dyn EntityBase>) {
    living(entity).damage_with_context(
        entity.as_ref(),
        1000.0,
        DamageType::OUT_OF_WORLD,
        None,
        None,
        None,
    );
}

fn sorted(log: &Log) -> Vec<String> {
    let mut items = entries(log);
    items.sort();
    items
}

/// A panic inside an item drop capture leaves no capture on the thread: the next drop spawns.
#[test]
fn a_panic_inside_an_item_drop_capture_leaves_no_capture_behind() {
    let _serial = support::serial();
    let world = support::world();
    let seen = log_spawns(7000.5);

    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        capture_item_drops(|| {
            world.spawn_item_at(
                Vector3::new(7000.5, 120.0, 0.5),
                ItemStack::new(1, &Item::STICK),
            );
            std::panic::resume_unwind(Box::new("drop code panics"));
        })
    }));
    assert!(result.is_err());

    world.spawn_item_at(
        Vector3::new(7000.5, 120.0, 0.5),
        ItemStack::new(1, &Item::DIAMOND),
    );
    assert_eq!(entries(&seen), ["spawn diamond"]);
}

/// An item drop capture inside a capture gets its own list, and the outer capture keeps the
/// drops made before and after the inner one.
#[test]
fn an_item_drop_capture_inside_a_capture_keeps_the_lists_apart() {
    let _serial = support::serial();
    let world = support::world();
    let at = Vector3::new(7010.5, 120.0, 0.5);
    let (inner, outer) = capture_item_drops(|| {
        world.spawn_item_at(at, ItemStack::new(1, &Item::STICK));
        let ((), inner) = capture_item_drops(|| {
            world.spawn_item_at(at, ItemStack::new(1, &Item::DIAMOND));
        });
        world.spawn_item_at(at, ItemStack::new(1, &Item::EMERALD));
        inner
    });
    let names = |drops: &[ItemDrop]| {
        drops
            .iter()
            .map(|drop| drop.stack.item.registry_key)
            .collect::<Vec<_>>()
    };
    assert_eq!(names(&inner), ["diamond"]);
    assert_eq!(names(&outer), ["stick", "emerald"]);
}

/// A handler of the drops of one death kills another mob: that death fires its own event with its
/// own drops, and both lists spawn.
#[test]
fn a_drops_handler_that_kills_another_mob_keeps_both_lists_apart() {
    let _serial = support::serial();
    let first = villager_with_two_drops(7100.5);
    let second = villager_with_two_drops(7101.5);
    let seen = log();
    log_drops_of(id(&first), "first", &seen);
    log_drops_of(id(&second), "second", &seen);
    let victim = second.clone();
    let first_id = id(&first);
    let once = AtomicBool::new(false);
    on::<LivingDropsEvent, _>(move |event| {
        if id(&event.entity) == first_id && !once.swap(true, Ordering::SeqCst) {
            kill(&victim);
        }
    });
    let spawned = log_spawns(7100.5);

    kill(&first);

    assert_eq!(
        sorted(&seen),
        [
            "first diamond_sword,iron_helmet",
            "second diamond_sword,iron_helmet"
        ]
    );
    assert_eq!(
        sorted(&spawned),
        [
            "spawn diamond_sword",
            "spawn diamond_sword",
            "spawn iron_helmet",
            "spawn iron_helmet"
        ]
    );
}

/// `WitherBoss.dropCustomDeathLoot` spawns the nether star with `spawnAtLocation` inside
/// `dropAllDeathLoot`, so `LivingDropsEvent` lists it and a cancel keeps it out of the level.
#[test]
fn the_nether_star_of_a_wither_is_a_drop_of_its_death() {
    let _serial = support::serial();
    let wither = spawn(&EntityType::WITHER, 7080.5);
    let seen = log();
    log_drops_of(id(&wither), "wither", &seen);
    on::<LivingDropsEvent, _>({
        let wither_id = id(&wither);
        move |event| {
            if id(&event.entity) == wither_id {
                event.set_cancelled(true);
            }
        }
    });
    let spawned = log_spawns(7080.5);

    kill(&wither);

    assert!(living(&wither).dead.load(Ordering::Relaxed));
    assert_eq!(entries(&seen), ["wither nether_star"]);
    assert!(entries(&spawned).is_empty());
}

/// `LivingEvent.LivingJumpEvent` (`LivingEventLivingJumpEvent`) fires for the jump of a player
/// that the movement packets show.
#[test]
fn one_event_per_fire_site_living_jump_event() {
    let _serial = support::serial();
    let player = player_at("Jumper", 2400.5);
    let player_id = player.entity_id();
    let seen = log();
    let observed = seen.clone();
    on::<LivingEventLivingJumpEvent, _>(move |event| {
        if id(&event.entity) == player_id {
            push(&observed, "jump");
        }
    });

    player.jump();

    assert_eq!(entries(&seen), ["jump"]);
}

/// `LivingEvent.LivingVisibilityEvent` (`LivingEventLivingVisibilityEvent`) fires when a mob
/// reads how visible an entity is. `visibility_modifier` is settable.
#[test]
fn change_a_settable_field_living_visibility_event() {
    let _serial = support::serial();
    let player = player_at("Seen", 2500.5);
    let player_id = player.entity_id();
    let zombie = spawn(&EntityType::ZOMBIE, 112.5);
    let zombie_id = id(&zombie);
    let seen = log();
    let observed = seen.clone();
    on::<LivingEventLivingVisibilityEvent, _>(move |event| {
        if id(&event.entity) == player_id {
            push(
                &observed,
                format!(
                    "{} {}",
                    event.visibility_modifier,
                    event.looking_entity.as_ref().map(id) == Some(zombie_id)
                ),
            );
            event.modify_visibility(0.5);
        }
    });

    let visibility = player
        .living_entity
        .visibility_percent(Some(zombie.as_ref()));

    assert!((visibility - 0.5).abs() < f64::EPSILON);
    assert_eq!(entries(&seen), ["1 true"]);
}

/// `LivingDestroyBlockEvent` fires for each block that a wither breaks around it. A cancel keeps
/// the block.
#[test]
fn cancel_living_destroy_block_event() {
    let _serial = support::serial();
    let world = support::world();
    let base = BlockPos::new(136, 120, 8);
    load(base);
    let kept = base.up();
    let broken = base.up().up();
    let stone = Block::STONE.default_state.id;
    world.set_block_state(&kept, stone, BlockFlags::empty());
    world.set_block_state(&broken, stone, BlockFlags::empty());
    let wither = WitherEntity::new(Entity::new(
        world.clone(),
        Vector3::new(136.5, 120.0, 8.5),
        &EntityType::WITHER,
    ));
    let wither_dyn: Arc<dyn EntityBase> = wither.clone();
    world.spawn_entity(wither_dyn.clone());
    let wither_id = id(&wither_dyn);
    let seen = log();
    let observed = seen.clone();
    on::<LivingDestroyBlockEvent, _>(move |event| {
        if id(&event.entity) == wither_id && event.pos == kept {
            push(&observed, format!("{}", event.state.id == stone));
            event.set_cancelled(true);
        }
    });
    wither.destroy_blocks_tick.store(1, Ordering::Relaxed);

    // Vanilla `WitherBoss.customServerAiStep` destroys the blocks.
    wither.custom_server_ai_step(wither_dyn.as_ref());

    assert_eq!(entries(&seen), ["true"]);
    assert_eq!(world.get_block_state_id(&kept), stone);
    assert_eq!(
        world.get_block_state_id(&broken),
        Block::AIR.default_state.id
    );
}

/// `LivingConversionEvent.Post` (`LivingConversionEventPost`) fires when a hoglin in the
/// overworld converts to a zoglin, in vanilla 26.4 `Hoglin.customServerAiStep`.
#[test]
fn one_event_per_fire_site_living_conversion_event_post() {
    let _serial = support::serial();
    let hoglin = spawn(&EntityType::HOGLIN, 144.5);
    let hoglin_id = id(&hoglin);
    let seen = log();
    let observed = seen.clone();
    on::<LivingConversionEventPost, _>(move |event| {
        if id(&event.entity) == hoglin_id {
            push(
                &observed,
                event.outcome.get_entity().entity_type.resource_name,
            );
        }
    });
    let hoglin_entity = hoglin.cast_any().downcast_ref::<HoglinEntity>().unwrap();
    hoglin_entity
        .time_in_overworld
        .store(300, Ordering::Relaxed);

    hoglin_entity.custom_server_ai_step(hoglin.as_ref());

    assert_eq!(entries(&seen), ["zoglin"]);
}

/// The synced entity data of `entity` that differs from the defaults, as a client gets it.
fn synced_data(entity: &Arc<dyn EntityBase>) -> Vec<u8> {
    entity
        .get_entity()
        .synched_data
        .get_non_default_values_for_version(&EncodingKey::new(CURRENT_MC_VERSION, ContentIds::Real))
        .map(Vec::from)
        .unwrap_or_default()
}

/// `EffectParticleModificationEvent` fires for each active effect when the particles of a living
/// entity change. `visible` set to `false` sends no particle, and `particle_color` sends its
/// colour.
#[test]
fn change_a_settable_field_effect_particle_modification_event() {
    let _serial = support::serial();
    let plain = spawn(&EntityType::ZOMBIE, 160.5);
    let hidden = spawn(&EntityType::ZOMBIE, 162.5);
    let tinted = spawn(&EntityType::ZOMBIE, 164.5);
    let (hidden_id, tinted_id) = (id(&hidden), id(&tinted));
    let seen = log();
    let observed = seen.clone();
    on::<EffectParticleModificationEvent, _>(move |event| {
        if id(&event.entity) == hidden_id {
            push(
                &observed,
                format!(
                    "{} {} {}",
                    event.effect.effect_type.minecraft_name,
                    event.original_particle_color
                        == (0xFF << 24 | StatusEffect::SPEED.color as u32) as i32,
                    event.visible
                ),
            );
            event.visible = false;
        } else if id(&event.entity) == tinted_id {
            event.particle_color = 0x1234_5678;
        }
    });

    for zombie in [&plain, &hidden, &tinted] {
        living(zombie).add_effect(speed(200));
    }

    assert_eq!(
        entries(&seen),
        [format!("{} true true", StatusEffect::SPEED.minecraft_name)]
    );
    let (plain, hidden, tinted) = (
        synced_data(&plain),
        synced_data(&hidden),
        synced_data(&tinted),
    );
    assert!(hidden.len() < plain.len(), "a hidden particle is not sent");
    assert_eq!(tinted.len(), plain.len());
    assert!(
        tinted
            .windows(4)
            .any(|bytes| bytes == 0x1234_5678i32.to_be_bytes()),
        "the particle has the colour of the handler"
    );
}

/// `MobEffectEvent.Applicable` (`MobEffectEventApplicable`) fires before an effect applies.
/// `DoNotApply` refuses an effect, and `Apply` gives an effect that vanilla refuses.
#[test]
fn change_a_settable_field_mob_effect_event_applicable() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 176.5);
    let skeleton = spawn(&EntityType::WITHER_SKELETON, 178.5);
    let (zombie_id, skeleton_id) = (id(&zombie), id(&skeleton));
    on::<MobEffectEventApplicable, _>(move |event| {
        if id(&event.entity) == zombie_id {
            event.result = MobEffectEventApplicableResult::DoNotApply;
        } else if id(&event.entity) == skeleton_id {
            event.result = MobEffectEventApplicableResult::Apply;
        }
    });

    living(&zombie).add_effect(speed(200));
    living(&skeleton).add_effect(Effect {
        effect_type: &StatusEffect::WITHER,
        ..speed(200)
    });

    assert!(!living(&zombie).has_effect(&StatusEffect::SPEED));
    assert!(living(&skeleton).has_effect(&StatusEffect::WITHER));
}

/// A shield that blocks a part of a damage lets the rest through, and `shield_damage` is the
/// durability that the shield loses.
#[test]
fn change_a_settable_field_living_shield_block_event_partly() {
    let _serial = support::serial();
    let player = player_at("PartBlocker", 2600.5);
    let player_id = player.entity_id();
    let shield = ItemStack::new(1, &Item::SHIELD);
    player
        .inventory
        .set_stack_in_hand(Hand::Left, shield.clone());
    player.living_entity.set_active_hand(
        Hand::Left,
        shield.clone(),
        shield.get_max_use_time() - 10,
    );
    on::<LivingShieldBlockEvent, _>(move |event| {
        if id(&event.entity) == player_id {
            event.blocked_damage = 1.0;
            event.shield_damage = 5;
        }
    });
    let health = player.living_entity.health.load();

    assert!(player.living_entity.damage_with_context(
        player.as_ref(),
        4.0,
        DamageType::MOB_ATTACK,
        Some(Vector3::new(2600.5, 100.0, 3.5)),
        None,
        None,
    ));

    assert_eq!(player.living_entity.health.load(), health - 3.0);
    assert_eq!(
        player.inventory.get_stack_in_hand(Hand::Left).get_damage(),
        5
    );
}

fn horizontal_speed(entity: &Arc<dyn EntityBase>) -> f64 {
    let velocity = entity.get_entity().velocity.load();
    velocity.x.hypot(velocity.z)
}

/// Hits `zombie` with `attacker` as the source, which knocks it back: `generic` is in the
/// `no_knockback` tag.
fn hit_with_knockback(zombie: &Arc<dyn EntityBase>, attacker: &Player) {
    assert!(living(zombie).damage_with_context(
        zombie.as_ref(),
        1.0,
        DamageType::PLAYER_ATTACK,
        None,
        Some(attacker),
        Some(attacker),
    ));
}

/// `LivingKnockBackEvent` writes back the strength. A strength or a ratio that is not finite
/// keeps the vanilla knockback, so the velocity stays finite.
#[test]
fn change_a_settable_field_living_knock_back_event() {
    let _serial = support::serial();
    let attacker = player_at("Shover", 192.5);
    let stronger = spawn(&EntityType::ZOMBIE, 194.5);
    let broken = spawn(&EntityType::ZOMBIE, 196.5);
    let (stronger_id, broken_id) = (id(&stronger), id(&broken));
    on::<LivingKnockBackEvent, _>(move |event| {
        if id(&event.entity) == stronger_id {
            event.strength = 0.8;
        } else if id(&event.entity) == broken_id {
            event.strength = f32::NAN;
            event.ratio_x = f64::INFINITY;
        }
    });

    hit_with_knockback(&stronger, &attacker);
    hit_with_knockback(&broken, &attacker);

    assert!((horizontal_speed(&stronger) - 0.8).abs() < 1e-6);
    let velocity = broken.get_entity().velocity.load();
    assert!(velocity.x.is_finite() && velocity.y.is_finite() && velocity.z.is_finite());
    assert!(
        (horizontal_speed(&broken) - 0.4).abs() < 1e-6,
        "the vanilla knockback"
    );
}

/// A cancelled `LivingFallEvent` deals no fall damage.
#[test]
fn cancel_living_fall_event() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 224.5);
    let zombie_id = id(&zombie);
    on::<LivingFallEvent, _>(move |event| {
        if id(&event.entity) == zombie_id {
            event.set_cancelled(true);
        }
    });
    let health = living(&zombie).health.load();

    living(&zombie).handle_fall_damage(zombie.as_ref(), 10.0, 1.0);

    assert_eq!(living(&zombie).health.load(), health);
}

/// A cancelled `LivingDrownEvent` deals no damage and keeps the drowning counter, so the next
/// tick drowns again; `drowning` set to `false` deals no damage either.
#[test]
fn cancel_living_drown_event() {
    let _serial = support::serial();
    let player = player_at("Swimmer", 2700.5);
    let player_id = player.entity_id();
    let eye = BlockPos::new(2700, 101, 0);
    load(eye);
    let world = support::world();
    let water = Block::WATER.default_state.id;
    world.set_block_state(&eye, water, BlockFlags::empty());
    world.set_block_state(&eye.down(), water, BlockFlags::empty());
    let seen = log();
    let observed = seen.clone();
    on::<LivingDrownEvent, _>(move |event| {
        if id(&event.entity) == player_id {
            push(&observed, format!("{}", event.drowning));
            if entries(&observed).len() == 1 {
                event.set_cancelled(true);
            } else {
                event.drowning = false;
            }
        }
    });
    let breath = &player.breath_manager;
    breath.air_supply.store(0, Ordering::Relaxed);
    breath.drowning_tick.store(19, Ordering::Relaxed);
    let health = player.living_entity.health.load();

    breath.tick(&player);
    assert_eq!(
        breath.drowning_tick.load(Ordering::Relaxed),
        20,
        "a cancel keeps the counter"
    );
    breath.tick(&player);

    assert_eq!(entries(&seen), ["true", "true"]);
    assert_eq!(player.living_entity.health.load(), health);
}

/// `LivingExperienceDropEvent` writes back the dropped experience: the orbs hold 12 points, where
/// the 5 points of a zombie are 5. The test sums the points because the two orbs of value 1 merge
/// when their random group matches.
#[test]
fn change_a_settable_field_living_experience_drop_event() {
    let _serial = support::serial();
    let killer = player_at("Farmer", 240.5);
    let zombie = spawn(&EntityType::ZOMBIE, 242.5);
    let zombie_id = id(&zombie);
    on::<LivingExperienceDropEvent, _>(move |event| {
        if id(&event.entity) == zombie_id {
            event.dropped_experience = 12;
        }
    });
    let pos = zombie.get_entity().pos.load();

    living(&zombie).damage_with_context(
        zombie.as_ref(),
        1000.0,
        DamageType::GENERIC,
        None,
        Some(killer.as_ref()),
        Some(killer.as_ref()),
    );

    assert_eq!(orb_points_near(pos), 12);
}

/// A cancelled `LivingEntityUseItemEventTick` leaves no use tick, so a food finishes at once.
#[test]
fn cancel_living_entity_use_item_event_tick() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 256.5);
    let zombie_id = id(&zombie);
    on::<LivingEntityUseItemEventTick, _>(move |event| {
        if id(&event.entity) == zombie_id {
            event.set_cancelled(true);
        }
    });
    eat_bread(&zombie);

    living(&zombie).tick(zombie.as_ref(), support::server());

    assert!(living(&zombie).item_in_use.lock().unwrap().is_none());
}

/// With no use tick left, an item that is not a consumable stops being used and stays in the
/// hand, and a crossbow keeps its use, as vanilla keeps the use of a `useOnRelease` item.
#[test]
fn living_entity_use_item_event_tick_of_zero_on_other_items() {
    let _serial = support::serial();
    let player = player_at("Watcher", 2800.5);
    let crossbower = spawn(&EntityType::PILLAGER, 272.5);
    let (player_id, crossbower_id) = (player.entity_id(), id(&crossbower));
    on::<LivingEntityUseItemEventTick, _>(move |event| {
        if id(&event.entity) == player_id || id(&event.entity) == crossbower_id {
            event.duration = 0;
        }
    });
    let inventory = player.inventory();
    inventory.set_selected_slot(0);
    inventory.set_stack(0, ItemStack::new(1, &Item::SPYGLASS));
    player
        .living_entity
        .set_active_hand(Hand::Right, ItemStack::new(1, &Item::SPYGLASS), 1200);
    living(&crossbower).set_active_hand(Hand::Right, ItemStack::new(1, &Item::CROSSBOW), 72000);

    player
        .living_entity
        .tick(player.as_ref(), support::server());
    living(&crossbower).tick(crossbower.as_ref(), support::server());

    assert!(player.living_entity.item_in_use.lock().unwrap().is_none());
    assert_eq!(inventory.get_stack(0).item_count, 1, "the spyglass stays");
    assert!(living(&crossbower).item_in_use.lock().unwrap().is_some());
}

/// `LivingEntityUseItemEventStart` fires only when no use runs: a second `set_active_hand`
/// refreshes the use without the event.
#[test]
fn one_event_per_fire_site_living_entity_use_item_event_start() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 288.5);
    let zombie_id = id(&zombie);
    let seen = log();
    let observed = seen.clone();
    on::<LivingEntityUseItemEventStart, _>(move |event| {
        if id(&event.entity) == zombie_id {
            push(&observed, format!("start {}", event.duration));
        }
    });

    living(&zombie).set_active_hand(Hand::Right, ItemStack::new(1, &Item::BREAD), 32);
    living(&zombie).set_active_hand(Hand::Right, ItemStack::new(1, &Item::BREAD), 16);

    assert_eq!(entries(&seen), ["start 32"]);
}

/// `LivingConversionEventPost` fires when a piglin in the overworld converts to a zombified
/// piglin, in vanilla 26.4 `AbstractPiglin.customServerAiStep`.
#[test]
fn one_event_per_fire_site_living_conversion_event_post_of_a_piglin() {
    let _serial = support::serial();
    let piglin = spawn(&EntityType::PIGLIN, 304.5);
    let piglin_id = id(&piglin);
    let seen = log();
    let observed = seen.clone();
    on::<LivingConversionEventPost, _>(move |event| {
        if id(&event.entity) == piglin_id {
            push(
                &observed,
                event.outcome.get_entity().entity_type.resource_name,
            );
        }
    });
    let piglin_entity = piglin.cast_any().downcast_ref::<PiglinEntity>().unwrap();
    piglin_entity.set_time_in_overworld(10_000);

    piglin_entity.custom_server_ai_step(piglin.as_ref());

    assert_eq!(entries(&seen), ["zombified_piglin"]);
}

/// A mob on the ground that its jump control makes jump fires `LivingEventLivingJumpEvent` in its
/// tick.
#[test]
fn one_event_per_fire_site_living_jump_event_of_a_mob() {
    let _serial = support::serial();
    let zombie = spawn(&EntityType::ZOMBIE, 320.5);
    let zombie_id = id(&zombie);
    let seen = log();
    let observed = seen.clone();
    on::<LivingEventLivingJumpEvent, _>(move |event| {
        if id(&event.entity) == zombie_id {
            push(&observed, "jump");
        }
    });
    let living_zombie = living(&zombie);
    // The jump control sets `jumping` in the server AI step of the tick, as vanilla.
    zombie
        .get_mob()
        .unwrap()
        .get_mob_entity()
        .jump_control
        .lock()
        .unwrap()
        .jump();
    living_zombie.entity.on_ground.store(true, Ordering::SeqCst);

    living_zombie.tick(zombie.as_ref(), support::server());

    assert_eq!(entries(&seen), ["jump"]);
}

/// A crossbow that a player loads fires `LivingGetProjectileEvent`; a replaced projectile takes
/// no arrow from the inventory.
#[test]
fn change_a_settable_field_living_get_projectile_event_of_a_crossbow() {
    let _serial = support::serial();
    let player = player_at("Loader", 2900.5);
    let player_id = player.entity_id();
    let inventory = player.inventory();
    inventory.set_selected_slot(0);
    inventory.set_stack(0, ItemStack::new(1, &Item::CROSSBOW));
    inventory.set_stack(1, ItemStack::new(4, &Item::ARROW));
    let seen = log();
    let observed = seen.clone();
    on::<LivingGetProjectileEvent, _>(move |event| {
        if id(&event.entity) == player_id {
            push(
                &observed,
                format!(
                    "{} {}",
                    event.projectile_weapon.item.registry_key, event.projectile.item.registry_key
                ),
            );
            event.projectile = ItemStack::new(1, &Item::SPECTRAL_ARROW);
        }
    });
    player
        .living_entity
        .item_use_time
        .store(72000 - 30, Ordering::Relaxed);

    CrossbowItem.on_stopped_using(&ItemStack::new(1, &Item::CROSSBOW), &player);

    assert_eq!(entries(&seen), ["crossbow arrow"]);
    assert_eq!(inventory.get_stack(1).item_count, 4);
}

/// Puts a bed at `pos` and lets `player` sleep in it, at night.
fn sleep_in_a_bed(player: &Arc<Player>, pos: BlockPos) {
    load(pos);
    let world = support::world();
    world.set_block_state(&pos, Block::RED_BED.default_state.id, BlockFlags::empty());
    set_time_of_day(NIGHT);
    player.sleep(pos);
    assert!(player.is_sleeping());
}

const DAY: i64 = 1000;
const NIGHT: i64 = 18000;

fn set_time_of_day(time: i64) {
    support::world().level_time.lock().unwrap().time_of_day = time;
}

/// `Player.tick` of vanilla wakes a sleeping player when the bed rule of the level no longer
/// allows sleep (the day), and asks `CanContinueSleepingEvent` first with the problem
/// `OTHER_PROBLEM`; with no problem (the night) the event still fires and the player sleeps on.
#[test]
fn a_sleeping_player_wakes_at_day_and_a_handler_can_keep_it_asleep() {
    let _serial = support::serial();
    let player = player_at("DaySleeper", 400.5);
    let player_id = player.entity_id();
    let seen = log();
    let sink = seen.clone();
    let keep = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let keeping = keep.clone();
    on::<CanContinueSleepingEvent, _>(move |event| {
        if id(&event.entity) == player_id {
            push(
                &sink,
                format!(
                    "problem {} continue {}",
                    event.problem.is_some(),
                    event.may_continue_sleeping
                ),
            );
            if keeping.load(Ordering::Relaxed) {
                event.may_continue_sleeping = true;
            }
        }
    });
    sleep_in_a_bed(&player, BlockPos::new(400, 100, 0));

    // At night both vanilla checks fire, the bed rule check of `Player.tick` and the bed check of
    // `LivingEntity.tick`, and neither has a problem.
    player.tick(support::server());
    assert!(player.is_sleeping());
    assert_eq!(
        entries(&seen),
        ["problem false continue true", "problem false continue true"]
    );

    // At day with a handler that keeps the player asleep.
    set_time_of_day(DAY);
    keep.store(true, Ordering::Relaxed);
    player.tick(support::server());
    assert!(player.is_sleeping());

    // At day with no handler decision: the player wakes up, so the bed check does not fire.
    keep.store(false, Ordering::Relaxed);
    player.tick(support::server());
    assert!(!player.is_sleeping());
    let problems: Vec<String> = entries(&seen)
        .into_iter()
        .filter(|entry| entry.starts_with("problem true"))
        .collect();
    assert_eq!(
        problems,
        ["problem true continue false", "problem true continue false"]
    );
    set_time_of_day(NIGHT);
}

/// `LivingEntity.tick` of vanilla wakes a sleeper whose bed is gone (`checkBedExists`), and the
/// event can keep it asleep.
#[test]
fn a_sleeping_player_wakes_when_the_bed_is_gone_unless_a_handler_keeps_it() {
    let _serial = support::serial();
    let player = player_at("BedlessSleeper", 416.5);
    let player_id = player.entity_id();
    let seen = log();
    let sink = seen.clone();
    let keep = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let keeping = keep.clone();
    on::<CanContinueSleepingEvent, _>(move |event| {
        if id(&event.entity) == player_id && event.problem.is_some() {
            push(&sink, "problem");
            event.may_continue_sleeping = keeping.load(Ordering::Relaxed);
        }
    });
    let pos = BlockPos::new(416, 100, 0);
    sleep_in_a_bed(&player, pos);
    support::world().set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::empty());

    keep.store(true, Ordering::Relaxed);
    player
        .living_entity
        .tick(player.as_ref(), support::server());
    assert!(player.is_sleeping());

    keep.store(false, Ordering::Relaxed);
    player
        .living_entity
        .tick(player.as_ref(), support::server());
    assert!(!player.is_sleeping());
    assert_eq!(entries(&seen), ["problem", "problem"]);
}

/// Vanilla `LivingEntity.tick` wakes a sleeper that cannot interact with the level or whose bed
/// is gone (`checkBedExists`), and asks `CanContinueSleepingEvent` only for the bed. A villager
/// that sleeps on a bed that is gone wakes unless a handler keeps it asleep, and a dying villager
/// wakes with no event.
#[test]
fn a_sleeping_villager_wakes_when_the_bed_is_gone_unless_a_handler_keeps_it() {
    let _serial = support::serial();
    let world = support::world();
    let pos = BlockPos::new(432, 100, 0);
    load(pos);
    let villager = VillagerEntity::new(Entity::new(
        world.clone(),
        pos.to_f64(),
        &EntityType::VILLAGER,
    ));
    world.spawn_entity(villager.clone());
    let villager_id = villager.get_entity().entity_id;
    let seen = log();
    let sink = seen.clone();
    let keep = Arc::new(std::sync::atomic::AtomicBool::new(false));
    let keeping = keep.clone();
    on::<CanContinueSleepingEvent, _>(move |event| {
        if id(&event.entity) == villager_id {
            push(&sink, format!("continue {}", event.may_continue_sleeping));
            event.may_continue_sleeping = keeping.load(Ordering::Relaxed);
        }
    });
    let sleep = || {
        world.set_block_state(&pos, Block::RED_BED.default_state.id, BlockFlags::empty());
        assert!(villager.start_sleeping(pos));
        world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::empty());
    };

    sleep();
    keep.store(true, Ordering::Relaxed);
    villager.villager_mob_tick();
    assert!(villager.is_sleeping());

    keep.store(false, Ordering::Relaxed);
    villager.villager_mob_tick();
    assert!(!villager.is_sleeping());
    assert_eq!(entries(&seen), ["continue false", "continue false"]);

    sleep();
    keep.store(true, Ordering::Relaxed);
    villager.mob_entity.living_entity.health.store(0.0);
    villager.villager_mob_tick();
    assert!(!villager.is_sleeping());
    assert_eq!(entries(&seen).len(), 2);
}
