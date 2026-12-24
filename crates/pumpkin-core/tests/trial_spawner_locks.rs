//! A trial spawner changes blocks, plays sounds and spawns entities on its tick. Each of them runs
//! mod handlers on the tick thread. A handler can read the spawner, edit its data, turn it into
//! another spawner or break it, and another thread can save and unload it: the spawner is not
//! locked while a handler runs, the rest of the tick writes no old value back, and nothing spawns
//! twice. The data of a missing mod or data pack stays in the save.
#![expect(
    clippy::unwrap_used,
    clippy::expect_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    sync::{Arc, Mutex},
    time::{Duration, Instant},
};

use pumpkin_core::{
    block::entities::{BlockEntity, trial_spawner::TrialSpawnerBlockEntity},
    entity::{EntityBase, r#type::from_type},
    item::{ItemBehaviour, items::spawn_egg::SpawnEggItem},
    plugin::{
        BoxFuture, Cancellable, EventHandler, EventPriority, Payload,
        block::BlockPhysicsEvent,
        entity::{
            EntityPotionEffectEvent, EntitySpawnEvent, ItemSpawnEvent, TrialSpawnerSpawnEvent,
        },
        level::EntityLeaveLevelEvent,
        world::PlayLevelSoundEventAtPosition,
    },
    server::Server,
    world::{World, sound::sound_holder_name},
};
use pumpkin_data::{
    Block, BlockDirection, BlockId,
    block_properties::{TrialSpawnerLikeProperties, TrialSpawnerState},
    effect::StatusEffect,
    entity::EntityType,
    item::Item,
    item_stack::ItemStack,
    potion::Effect,
    trial_spawner::TrialSpawnerKey,
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_world::{level::ChunkSaveHook, world::BlockFlags};
use uuid::Uuid;

/// How long a tick may take. A tick that holds the lock its handler takes never returns.
const TIMEOUT: Duration = Duration::from_secs(30);
const COOLDOWN: i64 = 36_000;
/// A random choice of the spawner can skip the effect on a tick.
const MAX_TICKS: usize = 128;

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

#[derive(Clone, Copy, PartialEq)]
enum Act {
    Read,
    /// `/data merge block` of the data that the spawner has.
    Merge,
    Convert,
    Break,
}

/// The effect whose handler acts on the spawner.
#[derive(Clone, Copy)]
enum On {
    BlockChange,
    Sound(&'static str),
    RewardItem,
    ItemSpawner,
    MobSpawn,
    TrialOmen,
    MobRemoval,
}

/// What stands near the spawner.
#[derive(Clone, Copy, PartialEq)]
enum Near {
    Nobody,
    Player,
    BadOmen,
    TrialOmen,
}

#[derive(Clone, Copy)]
struct Case {
    on: On,
    state: TrialSpawnerState,
    ominous: bool,
    near: Near,
    /// Fills the saved data of the spawner at `pos`. The clock is at `now`.
    data: fn(nbt: &mut NbtCompound, scene: &Scene),
    /// What runs, the tick or a conversion.
    action: fn(&Scene),
    /// The state after `action` with a handler that changes nothing.
    next: TrialSpawnerState,
    /// The one entity that `action` spawns with such a handler.
    spawns: Option<&'static EntityType>,
}

const TICK: Case = Case {
    on: On::BlockChange,
    state: TrialSpawnerState::Active,
    ominous: false,
    near: Near::Nobody,
    data: |_, _| {},
    action: |scene| scene.spawner().tick(&scene.world),
    next: TrialSpawnerState::Active,
    spawns: None,
};

const OPEN_SHUTTER: Case = Case {
    on: On::Sound("trial_spawner.open_shutter"),
    state: TrialSpawnerState::WaitingForRewardEjection,
    data: |nbt, scene| finished(nbt, scene, 40),
    next: TrialSpawnerState::EjectingReward,
    ..TICK
};

const REWARD: Case = Case {
    on: On::RewardItem,
    state: TrialSpawnerState::EjectingReward,
    data: |nbt, scene| {
        register_player(nbt, scene);
        finished(nbt, scene, 60);
        nbt.put_string(
            "ejecting_loot_table",
            "minecraft:spawners/trial_chamber/key".to_owned(),
        );
    },
    next: TrialSpawnerState::EjectingReward,
    spawns: Some(&EntityType::ITEM),
    ..TICK
};

const COOLDOWN_END: Case = Case {
    state: TrialSpawnerState::Cooldown,
    ominous: true,
    data: |nbt, scene| finished(nbt, scene, COOLDOWN),
    next: TrialSpawnerState::WaitingForPlayers,
    ..TICK
};

const ITEM_SPAWNER: Case = Case {
    on: On::ItemSpawner,
    ominous: true,
    near: Near::Player,
    data: |nbt, scene| {
        register_player(nbt, scene);
        nbt.put_long("next_mob_spawns_at", scene.now + 1000);
    },
    spawns: Some(&EntityType::OMINOUS_ITEM_SPAWNER),
    ..TICK
};

const MOB_SPAWN: Case = Case {
    on: On::MobSpawn,
    data: |nbt, scene| {
        register_player(nbt, scene);
        let above = scene.pos.up().to_centered_f64();
        let mut entity = NbtCompound::new();
        entity.put_string("id", "minecraft:breeze".to_owned());
        entity.put_list(
            "Pos",
            vec![above.x.into(), (above.y - 0.5).into(), above.z.into()],
        );
        let mut spawn_data = NbtCompound::new();
        spawn_data.put_compound("entity", entity);
        nbt.put_compound("spawn_data", spawn_data);
    },
    spawns: Some(&EntityType::BREEZE),
    ..TICK
};

struct Scene {
    world: Arc<World>,
    pos: BlockPos,
    now: i64,
    player: Uuid,
    mob: Uuid,
    spawner: Option<Arc<TrialSpawnerBlockEntity>>,
}

impl Scene {
    const fn spawner(&self) -> &Arc<TrialSpawnerBlockEntity> {
        self.spawner.as_ref().unwrap()
    }

    fn state(&self) -> TrialSpawnerLikeProperties {
        TrialSpawnerLikeProperties::from_state_id(self.world.get_block_state_id(&self.pos))
    }

    /// Ticks the spawner that the world has now.
    fn tick_at(&self, time: i64) {
        self.world.level_time.lock().unwrap().world_age = time;
        self.world
            .get_block_entity(&self.pos)
            .unwrap()
            .tick(&self.world);
    }

    /// The saved data of the spawner that the world has now.
    fn data(&self) -> NbtCompound {
        self.world.get_block_entity_nbt(&self.pos).unwrap()
    }

    fn count(&self, ty: &EntityType) -> usize {
        let is_here = |at| near(self.pos, at);
        self.world
            .entities
            .load()
            .iter()
            .map(|entity| entity.get_entity())
            .filter(|entity| entity.entity_type.id == ty.id && is_here(entity.pos.load()))
            .count()
    }
}

fn near(pos: BlockPos, at: Vector3<f64>) -> bool {
    at.squared_distance_to_vec(&pos.to_centered_f64()) < 400.0
}

/// `/data merge block` of the data that the spawner has.
fn merge(world: &Arc<World>, pos: BlockPos) {
    let nbt = world.get_block_entity_nbt(&pos).unwrap();
    world.load_block_entity_nbt(pos, &nbt).unwrap();
}

/// Saves and unloads the block entities on another thread, as the chunk scheduler does.
fn unload(world: &Arc<World>, pos: BlockPos) {
    let world = world.clone();
    std::thread::spawn(move || {
        let chunk = world
            .level
            .read_chunk_sync(&pos.chunk_position(), Arc::clone)
            .unwrap();
        world.before_chunk_save(&chunk, true);
    })
    .join()
    .unwrap();
}

/// What the handler does, and what it saw.
struct Actor {
    act: Act,
    world: Arc<World>,
    spawner: Arc<TrialSpawnerBlockEntity>,
    /// The saved data after the first event, with the change of the handler.
    left: Mutex<Option<NbtCompound>>,
}

impl Actor {
    fn run(&self) {
        let nbt = saved(&self.spawner);
        // The change of the handler fires events too.
        if self.left.lock().unwrap().is_some() {
            return;
        }
        *self.left.lock().unwrap() = Some(nbt);
        match self.act {
            Act::Read => return,
            Act::Merge => merge(&self.world, self.spawner.position),
            Act::Convert => {
                self.spawner
                    .set_entity_type(&EntityType::HUSK, None, &self.world);
            }
            Act::Break => {
                self.world.set_block_state(
                    &self.spawner.position,
                    Block::AIR.default_state.id,
                    BlockFlags::NOTIFY_ALL,
                );
            }
        }
        *self.left.lock().unwrap() = Some(saved(&self.spawner));
    }
}

fn saved(spawner: &TrialSpawnerBlockEntity) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    spawner.write_nbt(&mut nbt);
    nbt
}

/// Registers the handler for the rest of the process.
fn on<E>(run: impl Fn(&mut E) + Send + Sync + 'static)
where
    E: Payload + Send + Sync + 'static,
{
    support::server().plugin_manager.register_with::<E, _>(
        Arc::new(Blocking(run, PhantomData)),
        EventPriority::Normal,
        true,
        false,
    );
}

/// `matches` keeps the events of this scene.
fn register<E>(actor: &Arc<Actor>, matches: impl Fn(&E) -> bool + Send + Sync + 'static)
where
    E: Payload + Send + Sync + 'static,
{
    let actor = actor.clone();
    on::<E>(move |event| {
        if matches(event) {
            actor.run();
        }
    });
}

fn listen(on: On, scene: &Scene, actor: &Arc<Actor>) {
    let (pos, player, mob) = (scene.pos, scene.player, scene.mob);
    let near = move |at| near(pos, at);
    match on {
        On::BlockChange => {
            register::<BlockPhysicsEvent>(actor, move |event| event.changed_pos == pos);
        }
        On::Sound(name) => register::<PlayLevelSoundEventAtPosition>(actor, move |event| {
            near(event.position)
                && event
                    .sound
                    .as_ref()
                    .is_some_and(|sound| sound_holder_name(sound).ends_with(name))
        }),
        On::RewardItem => register::<ItemSpawnEvent>(actor, move |event| near(event.position)),
        On::ItemSpawner => register::<EntitySpawnEvent>(actor, move |event| {
            near(event.position)
                && event.entity_type == EntityType::OMINOUS_ITEM_SPAWNER.id.to_string()
        }),
        On::MobSpawn => {
            register::<TrialSpawnerSpawnEvent>(actor, move |event| event.spawner_pos == pos);
        }
        On::TrialOmen => {
            let world = scene.world.clone();
            register::<EntityPotionEffectEvent>(actor, move |event| {
                event.effect_name.ends_with("trial_omen")
                    && world
                        .get_player_by_uuid(player)
                        .is_some_and(|p| p.get_entity().entity_id == event.entity_id)
            });
        }
        On::MobRemoval => register::<EntityLeaveLevelEvent>(actor, move |event| {
            event.entity.get_entity().entity_uuid == mob
        }),
    }
}

/// Loads the chunk of `pos` for the rest of the process.
fn load(world: &Arc<World>, pos: BlockPos) {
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

fn scene(case: &Case) -> Scene {
    let world = support::world();
    let pos = BlockPos::new(24_008, 200, 8);
    load(&world, pos);
    // A tick on which the spawner looks for players.
    let now = (-pos.as_long()).rem_euclid(20) + 100_000;
    world.level_time.lock().unwrap().world_age = now;

    let mut player = Uuid::new_v4();
    if case.near != Near::Nobody {
        let near = support::player("Challenger");
        near.get_entity()
            .set_pos(Vector3::new(24_011.5, 200.0, 8.5));
        player = near.get_entity().entity_uuid;
        let omen = match case.near {
            Near::BadOmen => Some(&StatusEffect::BAD_OMEN),
            Near::TrialOmen => Some(&StatusEffect::TRIAL_OMEN),
            _ => None,
        };
        if let Some(effect_type) = omen {
            assert!(near.add_effect(Effect {
                effect_type,
                duration: 1000,
                amplifier: 0,
                ambient: false,
                show_particles: true,
                show_icon: true,
                blend: true,
            }));
        }
    }
    let mob = from_type(
        &EntityType::ZOMBIE,
        Vector3::new(24_005.5, 200.0, 8.5),
        &world,
        Uuid::new_v4(),
    );
    assert!(world.spawn_entity(mob.clone()));

    let mut props = TrialSpawnerLikeProperties::default(&Block::TRIAL_SPAWNER);
    props.trial_spawner_state = case.state;
    props.ominous = case.ominous;
    world.set_block_state(
        &pos,
        props.to_state_id(&Block::TRIAL_SPAWNER),
        BlockFlags::empty(),
    );
    let mut scene = Scene {
        world,
        pos,
        now,
        player,
        mob: mob.get_entity().entity_uuid,
        spawner: None,
    };
    let mut nbt = NbtCompound::new();
    for kind in ["normal", "ominous"] {
        nbt.put_string(
            &format!("{kind}_config"),
            format!("minecraft:trial_chamber/breeze/{kind}"),
        );
    }
    (case.data)(&mut nbt, &scene);
    let spawner = Arc::new(TrialSpawnerBlockEntity::from_nbt(&nbt, pos));
    scene.world.add_block_entity(spawner.clone());
    scene.spawner = Some(spawner);
    scene
}

fn check(case: Case, act: Act) {
    let _serial = support::serial();
    let scene = scene(&case);
    let actor = Arc::new(Actor {
        act,
        world: scene.world.clone(),
        spawner: scene.spawner().clone(),
        left: Mutex::new(None),
    });
    listen(case.on, &scene, &actor);
    let spawnable = [
        &EntityType::ITEM,
        &EntityType::OMINOUS_ITEM_SPAWNER,
        &EntityType::BREEZE,
    ];
    let before = spawnable.map(|ty| scene.count(ty));

    let (send, receive) = std::sync::mpsc::channel();
    std::thread::spawn(move || {
        for _ in 0..MAX_TICKS {
            (case.action)(&scene);
            if actor.left.lock().unwrap().is_some() {
                break;
            }
        }
        let _ = send.send((scene, actor));
    });
    let (scene, actor) = receive
        .recv_timeout(TIMEOUT)
        .expect("the spawner hangs: it holds the lock that the handler takes");
    let left = actor.left.lock().unwrap().clone();
    let left = left.expect("the handler hears the event");

    match act {
        Act::Read | Act::Merge => {
            assert_eq!(scene.state().trial_spawner_state, case.next);
            for (ty, before) in spawnable.into_iter().zip(before) {
                let spawned = usize::from(case.spawns.is_some_and(|spawns| spawns.id == ty.id));
                assert_eq!(scene.count(ty), before + spawned, "{}", ty.resource_name);
            }
        }
        Act::Convert => {
            assert_eq!(
                scene.state().trial_spawner_state,
                TrialSpawnerState::Inactive
            );
            assert_eq!(saved(scene.spawner()), left);
        }
        Act::Break => {
            assert_eq!(scene.world.get_block(&scene.pos).id, BlockId::AIR);
            assert!(scene.world.get_live_block_entity(&scene.pos).is_none());
            assert_eq!(saved(scene.spawner()), left);
        }
    }
}

fn register_player(nbt: &mut NbtCompound, scene: &Scene) {
    nbt.put_list("registered_players", vec![NbtTag::uuid(scene.player)]);
}

/// The last mob died `ago` ticks before now.
fn finished(nbt: &mut NbtCompound, scene: &Scene, ago: i64) {
    nbt.put_long("cooldown_ends_at", scene.now - ago + COOLDOWN);
}

macro_rules! paths {
    ($($(#[$doc:meta])* $name:ident: $case:expr;)*) => {$(
        $(#[$doc])*
        mod $name {
            use super::*;

            #[test]
            fn the_handler_can_read_the_spawner() {
                check($case, Act::Read);
            }

            #[test]
            fn the_handler_can_merge_the_data_of_the_spawner() {
                check($case, Act::Merge);
            }

            #[test]
            fn the_handler_can_convert_the_spawner() {
                check($case, Act::Convert);
            }

            #[test]
            fn the_handler_can_break_the_spawner() {
                check($case, Act::Break);
            }
        }
    )*};
}

paths! {
    /// An inactive spawner that has a mob starts to wait.
    start: Case {
        state: TrialSpawnerState::Inactive,
        next: TrialSpawnerState::WaitingForPlayers,
        ..TICK
    };
    /// A player comes near.
    activation: Case {
        state: TrialSpawnerState::WaitingForPlayers,
        near: Near::Player,
        ..TICK
    };
    /// All mobs are dead.
    completion: Case {
        data: |nbt, scene| {
            register_player(nbt, scene);
            nbt.put_int("total_mobs_spawned", 100);
        },
        next: TrialSpawnerState::WaitingForRewardEjection,
        ..TICK
    };
    open_shutter_sound: OPEN_SHUTTER;
    reward_item: REWARD;
    close_shutter_sound: Case {
        on: On::Sound("trial_spawner.close_shutter"),
        state: TrialSpawnerState::EjectingReward,
        data: |nbt, scene| finished(nbt, scene, 60),
        next: TrialSpawnerState::Cooldown,
        ..TICK
    };
    /// The ominous flag goes first, then the state.
    cooldown_end: COOLDOWN_END;
    /// Bad Omen of the player becomes Trial Omen.
    omen_effect: Case {
        on: On::TrialOmen,
        state: TrialSpawnerState::WaitingForPlayers,
        near: Near::BadOmen,
        ..TICK
    };
    omen_block: Case {
        state: TrialSpawnerState::WaitingForPlayers,
        near: Near::TrialOmen,
        ..TICK
    };
    /// The mobs of a spawner that becomes ominous leave.
    omen_mobs: Case {
        on: On::MobRemoval,
        near: Near::TrialOmen,
        data: |nbt, scene| {
            nbt.put_list("current_mobs", vec![NbtTag::uuid(scene.mob)]);
            nbt.put_int("total_mobs_spawned", 1);
            nbt.put_long("next_mob_spawns_at", scene.now + 1000);
        },
        ..TICK
    };
    item_spawner: ITEM_SPAWNER;
    item_spawner_sound: Case {
        on: On::Sound("trial_spawner.spawn_item_begin"),
        ..ITEM_SPAWNER
    };
    mob_spawn: MOB_SPAWN;
    /// A spawn egg sets the mob.
    entity_type_change: Case {
        action: |scene| {
            scene.spawner().set_entity_type(&EntityType::ZOMBIE, None, &scene.world);
        },
        next: TrialSpawnerState::Inactive,
        ..TICK
    };
    config_change: Case {
        action: |scene| {
            scene
                .spawner()
                .set_trial_spawner_key(&TrialSpawnerKey::MeleeZombie, &scene.world);
        },
        next: TrialSpawnerState::Inactive,
        ..TICK
    };
}

type Handler = fn(&Arc<World>, BlockPos);

const NOTHING: Handler = |_, _| {};

/// How many rewards one player gets in five ejection steps.
fn rewards(handler: Handler) -> usize {
    let _serial = support::serial();
    let scene = scene(&REWARD);
    let (world, pos) = (scene.world.clone(), scene.pos);
    on::<ItemSpawnEvent>(move |event| {
        if near(pos, event.position) {
            handler(&world, pos);
        }
    });
    for step in 0..5 {
        scene.tick_at(scene.now + step * 30);
    }
    scene.count(&EntityType::ITEM)
}

#[test]
fn one_player_gets_one_reward() {
    assert_eq!(rewards(NOTHING), 1);
}

#[test]
fn a_data_merge_during_the_reward_gives_no_second_reward() {
    assert_eq!(rewards(merge), 1);
}

#[test]
fn an_unload_during_the_reward_gives_no_second_reward() {
    assert_eq!(rewards(unload), 1);
}

/// How many item spawners come in 100 ticks. 160 ticks pass between two of them.
fn item_spawners(handler: Handler) -> usize {
    let _serial = support::serial();
    let scene = scene(&ITEM_SPAWNER);
    let (world, pos) = (scene.world.clone(), scene.pos);
    on::<EntitySpawnEvent>(move |event| {
        if near(pos, event.position)
            && event.entity_type == EntityType::OMINOUS_ITEM_SPAWNER.id.to_string()
        {
            handler(&world, pos);
        }
    });
    for tick in 0..100 {
        scene.tick_at(scene.now + tick);
    }
    scene.count(&EntityType::OMINOUS_ITEM_SPAWNER)
}

#[test]
fn a_data_merge_during_the_item_spawner_keeps_its_cooldown() {
    assert_eq!(item_spawners(merge), 1);
}

#[test]
fn an_unload_during_the_item_spawner_keeps_its_cooldown() {
    assert_eq!(item_spawners(unload), 1);
}

/// The breezes in the world, and the mobs that the spawner counted and tracks after one tick.
fn mobs(handler: impl Fn(&mut TrialSpawnerSpawnEvent) + Send + Sync + 'static) -> [usize; 3] {
    let _serial = support::serial();
    let scene = scene(&MOB_SPAWN);
    let pos = scene.pos;
    on::<TrialSpawnerSpawnEvent>(move |event| {
        if event.spawner_pos == pos {
            handler(event);
        }
    });
    scene.tick_at(scene.now);
    let data = scene.data();
    [
        scene.count(&EntityType::BREEZE),
        data.get_int("total_mobs_spawned").unwrap() as usize,
        data.get_list("current_mobs").map_or(0, <[_]>::len),
    ]
}

#[test]
fn a_data_merge_during_the_mob_spawn_keeps_the_count() {
    assert_eq!(
        mobs(|event| merge(&support::world(), event.spawner_pos)),
        [1, 1, 1]
    );
}

#[test]
fn an_unload_during_the_mob_spawn_keeps_the_count() {
    assert_eq!(
        mobs(|event| unload(&support::world(), event.spawner_pos)),
        [1, 1, 1]
    );
}

#[test]
fn a_cancelled_mob_does_not_count() {
    assert_eq!(mobs(|event| event.set_cancelled(true)), [0, 0, 0]);
}

/// The tick of a spawner that is not the one of the block any more changes no block.
fn state_after_the_shutter_sound(handler: Handler) -> TrialSpawnerState {
    let _serial = support::serial();
    let scene = scene(&OPEN_SHUTTER);
    let (world, pos) = (scene.world.clone(), scene.pos);
    on::<PlayLevelSoundEventAtPosition>(move |event| {
        let sound = event.sound.as_ref().map(sound_holder_name);
        if near(pos, event.position) && sound.is_some_and(|name| name.ends_with("open_shutter")) {
            handler(&world, pos);
        }
    });
    scene.tick_at(scene.now);
    scene.state().trial_spawner_state
}

#[test]
fn the_old_spawner_does_not_move_a_new_one() {
    let state = state_after_the_shutter_sound(|world, pos| {
        let state = world.get_block_state_id(&pos);
        world.set_block_state(&pos, Block::AIR.default_state.id, BlockFlags::NOTIFY_ALL);
        world.set_block_state(&pos, state, BlockFlags::NOTIFY_ALL);
    });
    assert_eq!(state, TrialSpawnerState::WaitingForRewardEjection);
}

#[test]
fn an_unloaded_spawner_does_not_move_its_block() {
    assert_eq!(
        state_after_the_shutter_sound(unload),
        TrialSpawnerState::WaitingForRewardEjection
    );
}

const UNREAD_SPAWN_DATA: &str = "ironpumpkin:unread_spawn_data";

/// Spawn data whose equipment does not load.
fn unread_spawn_data(name: &str) -> NbtCompound {
    let mut equipment = NbtCompound::new();
    equipment.put_string("missing:type", name.to_owned());
    let mut entity = NbtCompound::new();
    entity.put_string("id", "minecraft:zombie".to_owned());
    let mut unread = NbtCompound::new();
    unread.put_compound("entity", entity);
    unread.put_compound("equipment", equipment);
    unread
}

/// A spawner whose spawn data does not load, after one tick.
fn unread_scene(case: &Case) -> Scene {
    let scene = scene(case);
    let mut nbt = scene.data();
    nbt.put_compound("spawn_data", unread_spawn_data("first"));
    let spawner = Arc::new(TrialSpawnerBlockEntity::from_nbt(&nbt, scene.pos));
    scene.world.add_block_entity(spawner);
    scene.tick_at(scene.now);
    scene
}

#[test]
fn a_tick_keeps_the_spawn_data_that_does_not_load() {
    let _serial = support::serial();
    let first = unread_spawn_data("first");
    for case in [
        Case {
            state: TrialSpawnerState::WaitingForPlayers,
            ..TICK
        },
        COOLDOWN_END,
    ] {
        let scene = unread_scene(&case);
        assert_eq!(
            scene.state().trial_spawner_state,
            TrialSpawnerState::WaitingForPlayers
        );
        assert_eq!(scene.data().get_compound(UNREAD_SPAWN_DATA), Some(&first));

        let block_entity = scene.world.get_block_entity(&scene.pos).unwrap();
        let state = scene.world.get_block_state_id(&scene.pos);
        assert!(
            block_entity
                .update_tag(state)
                .unwrap()
                .get(UNREAD_SPAWN_DATA)
                .is_none()
        );
        let mut picked = scene.data();
        block_entity.remove_components_from_tag(&mut picked);
        assert!(picked.get(UNREAD_SPAWN_DATA).is_none());

        // A second value that does not load does not replace the first.
        let mut nbt = scene.data();
        nbt.put_compound("spawn_data", unread_spawn_data("second"));
        scene.world.load_block_entity_nbt(scene.pos, &nbt).unwrap();
        assert_eq!(scene.data().get_compound(UNREAD_SPAWN_DATA), Some(&first));
    }
}

#[test]
fn a_conversion_removes_the_spawn_data_that_does_not_load() {
    let _serial = support::serial();
    let scene = unread_scene(&TICK);
    assert!(scene.data().get(UNREAD_SPAWN_DATA).is_some());
    set_mob(&scene);
    assert!(scene.data().get(UNREAD_SPAWN_DATA).is_none());
}

/// `/data merge block` with other spawn data. The merged data still has the unread spawn data.
#[test]
fn new_spawn_data_of_the_operator_removes_the_spawn_data_that_does_not_load() {
    let _serial = support::serial();
    let scene = unread_scene(&TICK);
    merge(&scene.world, scene.pos);
    assert!(scene.data().get(UNREAD_SPAWN_DATA).is_some());
    let mut nbt = scene.data();
    let mut entity = NbtCompound::new();
    entity.put_string("id", "minecraft:husk".to_owned());
    let mut spawn_data = NbtCompound::new();
    spawn_data.put_compound("entity", entity);
    nbt.put_compound("spawn_data", spawn_data.clone());
    scene.world.load_block_entity_nbt(scene.pos, &nbt).unwrap();
    assert!(scene.data().get(UNREAD_SPAWN_DATA).is_none());
    assert_eq!(scene.data().get_compound("spawn_data"), Some(&spawn_data));
}

fn set_mob(scene: &Scene) {
    let entity = scene.world.get_block_entity(&scene.pos).unwrap();
    entity
        .as_any()
        .downcast_ref::<TrialSpawnerBlockEntity>()
        .unwrap()
        .set_entity_type(&EntityType::HUSK, None, &scene.world);
}

/// A spawn egg replaces the mob. The rest of the config stays, as in vanilla
/// `TrialSpawnerConfig.withSpawning`.
#[test]
fn a_conversion_keeps_the_config_data_that_does_not_load() {
    let _serial = support::serial();
    let scene = scene(&Case {
        state: TrialSpawnerState::Inactive,
        data: |nbt, _| {
            let mut bad_loot = NbtCompound::new();
            bad_loot.put_string("missing:type", "kept".to_owned());
            let mut config = NbtCompound::new();
            config.put_list("loot_tables_to_eject", vec![bad_loot.into()]);
            config.put_string("missing:config", "kept".to_owned());
            nbt.put_compound("normal_config", config);
        },
        ..TICK
    });
    let mut before = scene.data().get_compound("normal_config").unwrap().clone();
    set_mob(&scene);
    let mut after = scene.data().get_compound("normal_config").unwrap().clone();
    let potentials = after.get_list("spawn_potentials").unwrap();
    let entity = potentials[0]
        .extract_compound()
        .and_then(|entry| entry.get_compound("data"))
        .and_then(|data| data.get_compound("entity"))
        .unwrap();
    assert_eq!(entity.get_string("id"), Some("minecraft:husk"));
    for config in [&mut before, &mut after] {
        config.child_tags.remove("spawn_potentials");
    }
    assert_eq!(after, before);
}

/// Uses a zombie spawn egg on the spawner, and returns how many eggs are left of two.
fn use_egg(scene: &Scene) -> u8 {
    let player = support::player("Breeder");
    let mut egg = ItemStack::new(2, &Item::ZOMBIE_SPAWN_EGG);
    SpawnEggItem.use_on_block(
        &mut egg,
        &player,
        scene.pos,
        BlockDirection::Up,
        Vector3::new(0.5, 1.0, 0.5),
        &Block::TRIAL_SPAWNER,
        support::server(),
    );
    egg.item_count
}

/// The config of a missing data pack is inactive: no tick and no spawn egg changes the spawner,
/// so it works again when the pack returns. The data of an operator replaces it.
#[test]
fn a_spawner_of_a_missing_data_pack_stays_as_it_is() {
    let _serial = support::serial();
    let scene = scene(&Case {
        state: TrialSpawnerState::Inactive,
        data: |nbt, _| nbt.put_string("ominous_config", "missing:pack/ominous".to_owned()),
        ..TICK
    });
    let before = scene.data();
    scene.tick_at(scene.now);
    assert_eq!(use_egg(&scene), 2);
    assert_eq!(scene.data(), before);
    assert_eq!(
        scene.state().trial_spawner_state,
        TrialSpawnerState::Inactive
    );

    let mut nbt = before;
    nbt.put_string(
        "ominous_config",
        "minecraft:trial_chamber/breeze/ominous".to_owned(),
    );
    scene.world.load_block_entity_nbt(scene.pos, &nbt).unwrap();
    assert_eq!(use_egg(&scene), 1);
    assert!(scene.data().get_compound("ominous_config").is_some());
}

/// A default replaces a value out of its range. The save keeps the value.
#[test]
fn values_out_of_range_stay_in_the_save() {
    let _serial = support::serial();
    let scene = scene(&Case {
        state: TrialSpawnerState::Inactive,
        data: |nbt, _| {
            nbt.put_int("target_cooldown_length", -1);
            nbt.put_int("required_player_range", 999);
            nbt.put_int("total_mobs_spawned", -5);
        },
        ..TICK
    });
    scene.tick_at(scene.now);
    let data = scene.data();
    assert_eq!(data.get_int("target_cooldown_length"), Some(-1));
    assert_eq!(data.get_int("required_player_range"), Some(999));
    assert_eq!(data.get_int("total_mobs_spawned"), Some(-5));
}
