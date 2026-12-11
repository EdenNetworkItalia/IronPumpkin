//! The merging of experience orbs, as vanilla `ExperienceOrb` does it: `scanForMerges` once in 20
//! ticks, `tryMergeToExisting` through the award path, `count` in the NBT, and one award for each
//! touch of a player.
//!
//! Each test works at its own x position, because the orbs stay in the shared world. The entity
//! ids are fixed, because a merge needs ids in the same one of 40 groups.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    sync::{
        Arc,
        atomic::{AtomicUsize, Ordering},
    },
};

use pumpkin_core::{
    entity::{Entity, EntityBase, experience_orb::ExperienceOrbEntity},
    plugin::{BoxFuture, EventHandler, EventPriority, Payload, level::XpOrbTargetingEvent},
    server::Server,
};
use pumpkin_data::{Enchantment, entity::EntityType, item::Item, item_stack::ItemStack};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::{Hand, math::vector3::Vector3};
use uuid::Uuid;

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

/// The ids of the first orb of a test. The next orb of the same group is 40 higher.
const GROUP_BASE: i32 = 2_000_000;

/// Spawns an orb of `value` with entity id `id`, at `x`, 120 blocks up, in the shared world.
fn orb(id: i32, x: f64, value: u32) -> Arc<ExperienceOrbEntity> {
    let world = support::world();
    let entity = Entity::from_uuid_with_id(
        id,
        Uuid::new_v4(),
        world.clone(),
        Vector3::new(x, 120.0, 0.5),
        &EntityType::EXPERIENCE_ORB,
    );
    let orb = Arc::new(ExperienceOrbEntity::new(entity, value));
    assert!(world.spawn_entity(orb.clone()));
    orb
}

/// One tick of `orb` at the given `tickCount`, which the world sets before the entity ticks.
fn tick_at(orb: &ExperienceOrbEntity, tick_count: i32) {
    orb.get_entity()
        .tick_count
        .store(tick_count, Ordering::Relaxed);
    orb.tick(orb, support::server());
}

/// Sets the age of `orb` through its NBT, as a save of the orb does.
fn set_age(orb: &ExperienceOrbEntity, age: i16) {
    let mut nbt = NbtCompound::new();
    nbt.put_short("Age", age);
    nbt.put_short("Value", i16::try_from(orb.value()).unwrap());
    nbt.put_int("Count", orb.count());
    EntityBase::read_nbt_non_mut(orb, &nbt);
}

fn is_gone(orb: &ExperienceOrbEntity) -> bool {
    orb.get_entity().is_removed()
}

/// `tickCount % 20 == 1` runs `scanForMerges`: an orb of the same value and group within 0.5
/// blocks joins the scanning orb, which keeps the lower age.
#[test]
fn two_orbs_of_one_value_merge_on_the_scan_tick() {
    let _serial = support::serial();
    let first = orb(GROUP_BASE, 5000.5, 3);
    let second = orb(GROUP_BASE + 40, 5000.8, 3);
    set_age(&first, 70);
    set_age(&second, 30);

    // The ticks between the scans do not merge. Both orbs tick, so both fall the same way.
    for tick_count in [0, 2, 19, 20, 22] {
        tick_at(&first, tick_count);
        tick_at(&second, tick_count);
    }
    assert_eq!((first.count(), second.count()), (1, 1));
    assert!(!is_gone(&second));

    tick_at(&first, 21);
    assert_eq!(first.count(), 2);
    assert!(is_gone(&second));
    assert_eq!(second.count(), 0);
    // The lower age of the two (30 + 5 ticks), and the age of the scan tick itself.
    assert_eq!(first.age(), 30 + 5 + 1);
}

/// An orb farther than the 0.5 blocks of `ORB_MERGE_DISTANCE`, an orb of another value and an
/// orb of another group stay apart.
#[test]
fn orbs_out_of_range_of_another_value_or_of_another_group_do_not_merge() {
    let _serial = support::serial();
    let scanner = orb(GROUP_BASE + 1, 5100.5, 7);
    let far = orb(GROUP_BASE + 41, 5103.5, 7);
    let other_value = orb(GROUP_BASE + 81, 5100.6, 17);
    let other_group = orb(GROUP_BASE + 122, 5100.6, 7);

    tick_at(&scanner, 1);

    assert_eq!(scanner.count(), 1);
    for stayed in [&far, &other_value, &other_group] {
        assert_eq!(stayed.count(), 1);
        assert!(!is_gone(stayed));
    }
}

/// `XpOrbTargetingEvent` fires once for each follow scan, and the merge scan does not fire it.
#[test]
fn the_merge_scan_does_not_fire_the_targeting_event() {
    let _serial = support::serial();
    let scanner = orb(GROUP_BASE + 2, 5200.5, 3);
    let joined = orb(GROUP_BASE + 42, 5200.6, 3);
    let scanner_id = scanner.get_entity().entity_id;
    let fired = Arc::new(AtomicUsize::new(0));
    let counter = fired.clone();
    on::<XpOrbTargetingEvent, _>(move |event| {
        if event.xp_orb.get_entity().entity_id == scanner_id {
            counter.fetch_add(1, Ordering::Relaxed);
        }
    });

    tick_at(&scanner, 1);

    assert_eq!(scanner.count(), 2);
    assert!(is_gone(&joined));
    assert_eq!(fired.load(Ordering::Relaxed), 1);
}

/// A player takes one award of `value` for each touch, and the orb stays until its last award.
/// Mending takes its share of each award: an award of 2 repairs 4 points of damage.
#[test]
fn a_merged_orb_awards_value_times_count_one_award_for_each_touch() {
    let _serial = support::serial();
    let player = support::player("OrbMerged");
    player
        .living_entity
        .entity
        .set_pos(Vector3::new(5300.5, 120.0, 0.5));
    let scanner = orb(GROUP_BASE + 3, 5300.5, 2);
    for step in 1..=2 {
        orb(GROUP_BASE + 3 + 40 * step, 5300.6, 2);
    }
    tick_at(&scanner, 1);
    assert_eq!(scanner.count(), 3);

    let mut mending = ItemStack::new(1, &Item::DIAMOND_PICKAXE);
    mending.add_enchantment(&Enchantment::MENDING, 1);
    mending.set_damage(6);
    player.inventory.set_stack_in_hand(Hand::Right, mending);

    let touch = || {
        *player.experience_pick_up_delay.lock().unwrap() = 0;
        scanner.on_player_collision(&player);
    };
    // The first award repairs 4 points with 2 of experience: nothing is left for the player.
    touch();
    assert_eq!(scanner.count(), 2);
    assert!(!is_gone(&scanner));
    assert_eq!(player.experience_points.load(Ordering::Relaxed), 0);
    assert_eq!(
        player.inventory.get_stack_in_hand(Hand::Right).get_damage(),
        2
    );

    // The second one repairs the last 2 points with 1 of experience, and 1 goes to the player.
    touch();
    assert_eq!(scanner.count(), 1);
    assert_eq!(player.experience_points.load(Ordering::Relaxed), 1);
    assert_eq!(
        player.inventory.get_stack_in_hand(Hand::Right).get_damage(),
        0
    );

    // The last award has no item left to repair, and the orb goes away with it.
    touch();
    assert_eq!(scanner.count(), 0);
    assert!(is_gone(&scanner));
    assert_eq!(player.experience_points.load(Ordering::Relaxed), 3);

    // A touch of a gone orb awards nothing.
    touch();
    assert_eq!(player.experience_points.load(Ordering::Relaxed), 3);
}

/// `Value`, `Age`, `Health` and `Count` are the NBT keys, and `Count` survives a save and a load.
#[test]
fn the_count_survives_a_save_and_a_load() {
    let _serial = support::serial();
    let saved_orb = orb(GROUP_BASE + 4, 5400.5, 37);
    for step in 1..=3 {
        orb(GROUP_BASE + 4 + 40 * step, 5400.6, 37);
    }
    tick_at(&saved_orb, 1);
    assert_eq!(saved_orb.count(), 4);
    let age = saved_orb.age();

    let mut nbt = NbtCompound::new();
    EntityBase::write_nbt(saved_orb.as_ref(), &mut nbt);
    assert_eq!(nbt.get_short("Value"), Some(37));
    assert_eq!(nbt.get_int("Count"), Some(4));
    assert_eq!(nbt.get_short("Age"), i16::try_from(age).ok());
    assert_eq!(nbt.get_short("Health"), Some(5));

    let world = support::world();
    let loaded = ExperienceOrbEntity::new(
        Entity::new(
            world,
            Vector3::new(5400.5, 120.0, 0.5),
            &EntityType::EXPERIENCE_ORB,
        ),
        1,
    );
    EntityBase::read_nbt_non_mut(&loaded, &nbt);
    assert_eq!((loaded.value(), loaded.count()), (37, 4));
    assert_eq!(loaded.age(), age);
}

/// `ExtraCodecs.POSITIVE_INT`: a missing or a non-positive `Count` reads as 1, and a missing
/// `Value` reads as 0, as `readAdditionalSaveData` does.
#[test]
fn a_missing_or_not_positive_count_loads_as_one() {
    let _serial = support::serial();
    for count in [None, Some(0), Some(-3)] {
        let loaded = ExperienceOrbEntity::new(
            Entity::new(
                support::world(),
                Vector3::new(5500.5, 120.0, 0.5),
                &EntityType::EXPERIENCE_ORB,
            ),
            9,
        );
        let mut nbt = NbtCompound::new();
        if let Some(count) = count {
            nbt.put_int("Count", count);
        }
        EntityBase::read_nbt_non_mut(&loaded, &nbt);
        assert_eq!(loaded.count(), 1, "Count {count:?}");
        assert_eq!(loaded.value(), 0);
    }
}

/// `ExperienceOrb.award` adds an award to an orb of the same value in the area when its group is
/// the random one. With an orb in each of the 40 groups, one of them takes the award for sure.
#[test]
fn an_award_merges_into_an_existing_orb() {
    let _serial = support::serial();
    let orbs: Vec<_> = (0..40)
        .map(|offset| orb(GROUP_BASE + 1000 + offset, 5600.5, 3))
        .collect();
    let age = 90i16;
    for orb in &orbs {
        set_age(orb, age);
    }
    let world = support::world();

    ExperienceOrbEntity::spawn(&world, Vector3::new(5600.5, 120.0, 0.5), 3);

    let counts: Vec<i32> = orbs.iter().map(|orb| orb.count()).collect();
    assert_eq!(counts.iter().sum::<i32>(), 41, "{counts:?}");
    let taker = orbs.iter().find(|orb| orb.count() == 2).unwrap();
    assert_eq!(taker.age(), 0, "an award restarts the age of the orb");
    assert!(orbs.iter().all(|orb| !is_gone(orb)));
}

/// With no orb of that value in the area, an award spawns a fresh orb of the vanilla size.
#[test]
fn an_award_without_an_orb_to_join_spawns_an_orb() {
    let _serial = support::serial();
    let world = support::world();
    let before = world.entities.load().len();

    ExperienceOrbEntity::spawn(&world, Vector3::new(5700.5, 120.0, 0.5), 3);

    let entities = world.entities.load();
    assert_eq!(entities.len(), before + 1);
    let spawned = entities
        .last()
        .unwrap()
        .cast_any()
        .downcast_ref::<ExperienceOrbEntity>()
        .unwrap();
    assert_eq!((spawned.value(), spawned.count()), (3, 1));
}

fn mending_pickaxe(damage: i32) -> ItemStack {
    let mut stack = ItemStack::new(1, &Item::DIAMOND_PICKAXE);
    stack.add_enchantment(&Enchantment::MENDING, 1);
    stack.set_damage(damage);
    stack
}

/// Vanilla `repairPlayerItems`: an award of 1 on an item with 1 damage repairs it and keeps
/// `remaining = amount - repair * amount / toRepair` = 1 - 1 * 1 / 2 = 1 point for the player.
#[test]
fn an_odd_mending_repair_leaves_the_vanilla_remainder() {
    let _serial = support::serial();
    let player = support::player("OrbOddRepair");
    player
        .living_entity
        .entity
        .set_pos(Vector3::new(5800.5, 120.0, 0.5));
    player
        .inventory
        .set_stack_in_hand(Hand::Right, mending_pickaxe(1));
    let touched = orb(GROUP_BASE + 5, 5800.5, 1);

    *player.experience_pick_up_delay.lock().unwrap() = 0;
    touched.on_player_collision(&player);

    assert_eq!(
        player.inventory.get_stack_in_hand(Hand::Right).get_damage(),
        0
    );
    assert_eq!(player.experience_points.load(Ordering::Relaxed), 1);
}

/// Vanilla `repairPlayerItems` recurses: what one item leaves of an award repairs the next one.
/// An award of 3 with two mending items of 2 damage repairs both and leaves 1 point.
#[test]
fn the_remainder_of_an_award_repairs_the_next_mending_item() {
    let _serial = support::serial();
    let player = support::player("OrbRecursion");
    player
        .living_entity
        .entity
        .set_pos(Vector3::new(5900.5, 120.0, 0.5));
    player
        .inventory
        .set_stack_in_hand(Hand::Right, mending_pickaxe(2));
    player
        .inventory
        .set_stack_in_hand(Hand::Left, mending_pickaxe(2));
    let touched = orb(GROUP_BASE + 6, 5900.5, 3);

    *player.experience_pick_up_delay.lock().unwrap() = 0;
    touched.on_player_collision(&player);

    assert_eq!(
        (
            player.inventory.get_stack_in_hand(Hand::Right).get_damage(),
            player.inventory.get_stack_in_hand(Hand::Left).get_damage(),
        ),
        (0, 0)
    );
    assert_eq!(player.experience_points.load(Ordering::Relaxed), 1);
}

/// An orb that runs out of its lifetime takes its awards with it, so a late `add_award` of
/// another island fails and the award spawns an orb of its own.
#[test]
fn an_expired_orb_has_no_award_left_to_join() {
    let _serial = support::serial();
    let expiring = orb(GROUP_BASE + 7, 6000.5, 3);
    set_age(&expiring, 5999);

    tick_at(&expiring, 5);

    assert!(is_gone(&expiring));
    assert_eq!(expiring.count(), 0);
}
