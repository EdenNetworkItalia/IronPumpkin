//! A trial spawner changes blocks, plays sounds and spawns entities on its tick. Each of them runs
//! mod handlers on the tick thread. A handler can read the spawner, turn it into another spawner
//! or break it: the spawner is not locked while a handler runs, and the rest of the tick writes no
//! old value back.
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
    plugin::{
        BoxFuture, EventHandler, EventPriority, Payload,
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
    Block, BlockId,
    block_properties::{TrialSpawnerLikeProperties, TrialSpawnerState},
    effect::StatusEffect,
    entity::EntityType,
    potion::Effect,
    trial_spawner::TrialSpawnerKey,
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_world::world::BlockFlags;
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
    /// The state after `action` with a handler that only reads.
    next: TrialSpawnerState,
}

const TICK: Case = Case {
    on: On::BlockChange,
    state: TrialSpawnerState::Active,
    ominous: false,
    near: Near::Nobody,
    data: |_, _| {},
    action: |scene| scene.spawner().tick(&scene.world),
    next: TrialSpawnerState::Active,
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

/// Registers the handler for the rest of the process. `matches` keeps the events of this scene.
fn register<E>(actor: &Arc<Actor>, matches: impl Fn(&E) -> bool + Send + Sync + 'static)
where
    E: Payload + Send + Sync + 'static,
{
    let actor = actor.clone();
    support::server().plugin_manager.register_with::<E, _>(
        Arc::new(Blocking(
            move |event: &mut E| {
                if matches(event) {
                    actor.run();
                }
            },
            PhantomData,
        )),
        EventPriority::Normal,
        true,
        false,
    );
}

fn listen(on: On, scene: &Scene, actor: &Arc<Actor>) {
    let (pos, player, mob) = (scene.pos, scene.player, scene.mob);
    let near = move |at: Vector3<f64>| at.squared_distance_to_vec(&pos.to_centered_f64()) < 400.0;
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
        Act::Read => assert_eq!(scene.state().trial_spawner_state, case.next),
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
    open_shutter_sound: Case {
        on: On::Sound("trial_spawner.open_shutter"),
        state: TrialSpawnerState::WaitingForRewardEjection,
        data: |nbt, scene| finished(nbt, scene, 40),
        next: TrialSpawnerState::EjectingReward,
        ..TICK
    };
    reward_item: Case {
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
        ..TICK
    };
    close_shutter_sound: Case {
        on: On::Sound("trial_spawner.close_shutter"),
        state: TrialSpawnerState::EjectingReward,
        data: |nbt, scene| finished(nbt, scene, 60),
        next: TrialSpawnerState::Cooldown,
        ..TICK
    };
    /// The ominous flag goes first, then the state.
    cooldown_end: Case {
        state: TrialSpawnerState::Cooldown,
        ominous: true,
        data: |nbt, scene| finished(nbt, scene, COOLDOWN),
        next: TrialSpawnerState::WaitingForPlayers,
        ..TICK
    };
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
    item_spawner: Case {
        on: On::ItemSpawner,
        ominous: true,
        near: Near::Player,
        data: |nbt, scene| {
            register_player(nbt, scene);
            nbt.put_long("next_mob_spawns_at", scene.now + 1000);
        },
        ..TICK
    };
    item_spawner_sound: Case {
        on: On::Sound("trial_spawner.spawn_item_begin"),
        ominous: true,
        near: Near::Player,
        data: |nbt, scene| {
            register_player(nbt, scene);
            nbt.put_long("next_mob_spawns_at", scene.now + 1000);
        },
        ..TICK
    };
    mob_spawn: Case {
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
        ..TICK
    };
    /// A spawn egg or a dispenser sets the mob.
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
