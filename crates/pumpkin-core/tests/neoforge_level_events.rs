//! The `NeoForge` level, block and tick events (`event.level`, `event.level.block`,
//! `event.tick`, task 2.13 of `openspec/changes/archive/2026-12-29-neoforge-shaped-plugin-api`) as Pumpkin events:
//! one test per row that fires from its `NeoForge` fire site, and the cancel and write-back tests
//! of the family, against a server of the support module.
//!
//! Each test works at its own position and filters its handlers by it, because the handlers stay
//! registered on the shared server.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    marker::PhantomData,
    sync::{Arc, Mutex, atomic::AtomicUsize},
    time::{Duration, Instant},
};

use pumpkin_core::{
    block::{
        BlockBehaviour, BlockHitResult, BlockPlaceContext, BrokenArgs, OnNeighborUpdateArgs,
        OnProjectileHitArgs, OnScheduledTickArgs, RandomTickArgs, UseWithItemArgs,
        blocks::{fire::fire::FireBlock, redstone::dispenser::DispenserBlock, tnt::TNTBlock},
        entities::dispenser::DispenserBlockEntity,
        registry::BlockActionResult,
    },
    command::CommandSender,
    entity::{
        Entity, EntityBase,
        ai::goal::{Goal, place_block::PlaceBlockGoal},
        item::ItemEntity,
        mob::enderman::EndermanEntity,
        player::Player,
        r#type::from_type,
    },
    item::{
        ItemBehaviour,
        items::{ignite::flint_and_steel::FlintAndSteelItem, shears::ShearsItem},
    },
    plugin::{
        BoxFuture, Cancellable, EventHandler, EventPriority, Payload,
        block::{
            block_break::BlockBreakEvent, block_exp::BlockExpEvent,
            block_multi_place::BlockMultiPlaceEvent, block_place::BlockPlaceEvent,
            tnt_prime::TNTPrimeEvent,
        },
        entity::entity_explode::EntityExplodeEvent,
        level::{
            BlockEventBlockToolModificationEvent, BlockEventEntityPlaceEvent,
            ChunkWatchEventUnWatch, CreateFluidSourceEvent, CropGrowEventPost, CropGrowEventPre,
            CropGrowResult, EntityTickEventPost, EntityTickEventPre, ExplosionEventDetonate,
            ExplosionEventStart, ExplosionKnockbackEvent, FIRESTARTER_LIGHT, GameRuleChangedEvent,
            LevelEventPotentialSpawns, MobDespawnEvent, MobDespawnResult, NoteBlockEventChange,
            PistonEventPost, PistonMoveType, PlayerTickEventPost, PlayerTickEventPre,
            SHEARS_HARVEST, SHEARS_TRIM,
        },
        world::{chunk_load::ChunkLoad, chunk_unload::ChunkUnloadEvent},
    },
    server::Server,
    world::{ExplosionInteraction, chunker, natural_spawner},
};
use pumpkin_data::{
    Block, BlockDirection, BlockState, BlockStateId, Property,
    attributes::Attributes,
    biome::Spawner,
    block_properties::{
        CactusLikeProperties, CampfireLikeProperties, DispenserLikeProperties, Facing,
        KelpLikeProperties, NoteBlockLikeProperties, StickyPistonLikeProperties, TntLikeProperties,
        WheatLikeProperties,
    },
    data_component_impl::EquipmentSlot,
    dimension::Dimension,
    entity::{EntityType, MobCategory},
    fluid::Fluid,
    game_rules::{GameRule, GameRuleValue},
    item::Item,
    item_stack::ItemStack,
};
use pumpkin_util::{
    GameMode,
    math::{position::BlockPos, vector2::Vector2, vector3::Vector3},
    permission::PermissionLvl,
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
    on_with::<E, F>(EventPriority::Normal, false, handler);
}

fn on_with<E, F>(priority: EventPriority, receive_canceled: bool, handler: F)
where
    E: Payload + Send + Sync + 'static,
    F: Fn(&mut E) + Send + Sync + 'static,
{
    support::server().plugin_manager.register_with::<E, _>(
        Arc::new(Blocking(handler, PhantomData)),
        priority,
        true,
        receive_canceled,
    );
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

/// Loads the chunk of `pos` and sets `pos` to `state`.
fn set(pos: BlockPos, state: BlockStateId) {
    load(pos);
    support::world().set_block_state(&pos, state, BlockFlags::empty());
}

fn state_at(pos: BlockPos) -> BlockStateId {
    support::world().get_block_state_id(&pos)
}

/// A position of the test `slot`, away from the other tests. The blocks around it in x and z
/// stay in one chunk.
const fn spot(slot: i32) -> BlockPos {
    BlockPos::new(slot * 16 + 8, 120, 8)
}

/// A player that the spawn protection does not stop: the world spawn depends on the seed.
fn builder(name: &str) -> Arc<Player> {
    let player = support::player(name);
    player.permission_lvl.store(PermissionLvl::Four);
    player
}

/// Breaks `pos` with `player` as the cause and lets the block drop its loot.
fn break_at(player: &Arc<Player>, pos: BlockPos) -> bool {
    support::world()
        .break_block(&pos, Some(player), BlockFlags::NOTIFY_ALL)
        .is_some()
}

/// `BreakBlockEvent` (`BlockBreakEvent`) fires in `World::break_block` with the player, the
/// position and the state of the block, before the block changes.
#[test]
fn one_event_per_fire_site_break_block_event() {
    let _serial = support::serial();
    let player = builder("Breaker");
    let pos = spot(4);
    let state = Block::STONE.default_state.id;
    set(pos, state);
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<BlockBreakEvent, _>(move |event| {
        if event.block_position != pos {
            return;
        }
        push(
            &seen_by_handler,
            format!(
                "{} {} {} {} {} {}",
                event.player.as_ref().unwrap().gameprofile.name,
                event.block.name,
                event.state.id == state,
                event.drop,
                state_at(pos) == state,
                event.exp,
            ),
        );
    });

    assert!(break_at(&player, pos));
    // Stone drops no experience.
    assert_eq!(entries(&seen), ["Breaker stone true true true 0"]);
    assert!(Block::from_state_id(state_at(pos)).is_air());
}

/// Scenario "Cancel a block break": the block stays, and a later handler without
/// receive-canceled does not run.
#[test]
fn cancel_break_block_event() {
    let _serial = support::serial();
    let player = builder("CancelBreaker");
    let pos = spot(5);
    set(pos, Block::STONE.default_state.id);
    let seen = log();
    let (canceller, later, observer) = (seen.clone(), seen.clone(), seen.clone());
    on_with::<BlockBreakEvent, _>(EventPriority::High, false, move |event| {
        if event.block_position == pos {
            push(&canceller, "cancel");
            event.set_cancelled(true);
        }
    });
    on::<BlockBreakEvent, _>(move |event| {
        if event.block_position == pos {
            push(&later, "later");
        }
    });
    on_with::<BlockBreakEvent, _>(EventPriority::Low, true, move |event| {
        if event.block_position == pos {
            push(&observer, format!("observer {}", event.cancelled()));
        }
    });

    assert!(!break_at(&player, pos));
    assert_eq!(entries(&seen), ["cancel", "observer true"]);
    assert_eq!(state_at(pos), Block::STONE.default_state.id);
}

/// The experience of `BlockBreakEvent` is settable: the break drops what the last handler set.
#[test]
fn change_a_settable_field_break_block_event() {
    let _serial = support::serial();
    let player = builder("XpBreaker");
    let pos = spot(6);
    set(pos, Block::COAL_ORE.default_state.id);
    on::<BlockBreakEvent, _>(move |event| {
        if event.block_position == pos {
            event.exp = 7;
        }
    });
    let dropped = log();
    let dropped_by_handler = dropped.clone();
    on::<BlockExpEvent, _>(move |event| {
        if event.block_pos == pos {
            push(&dropped_by_handler, event.exp.to_string());
        }
    });

    assert!(break_at(&player, pos));
    assert_eq!(entries(&dropped), ["7"]);
}

/// Places `block` with `player` on the top of `clicked`, as `BlockItem.place` does.
fn place_on_top(player: &Arc<Player>, block: &'static Block, clicked: BlockPos) -> bool {
    let server = support::server();
    let placed = server.block_registry.place_block(
        player,
        block,
        server,
        &BlockPlaceContext {
            clicked_pos: clicked,
            clicked_face: BlockDirection::Up,
            cursor_pos: Vector3::new(0.5, 1.0, 0.5),
        },
        &player.inventory().held_item(),
    );
    matches!(placed, Ok(Some(_)))
}

/// Moves `player` next to `pos`, where it does not block the placement.
fn stand_near(player: &Player, pos: BlockPos) {
    player.living_entity.entity.set_pos(Vector3::new(
        f64::from(pos.0.x) - 2.5,
        f64::from(pos.0.y),
        f64::from(pos.0.z) + 0.5,
    ));
}

/// `BlockEvent.EntityPlaceEvent` (`BlockPlaceEvent`) fires before the block changes, with the
/// placed state, the replaced state and the player.
#[test]
fn one_event_per_fire_site_entity_place_event() {
    let _serial = support::serial();
    let player = builder("Placer");
    let floor = spot(7);
    set(floor, Block::STONE.default_state.id);
    let pos = floor.up();
    set(pos, Block::AIR.default_state.id);
    stand_near(&player, pos);
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<BlockPlaceEvent, _>(move |event| {
        if event.block_position != pos {
            return;
        }
        push(
            &seen_by_handler,
            format!(
                "{} {} {} {} {} {}",
                event.player.gameprofile.name,
                event.block_placed.name,
                event.block_placed_against.name,
                event.placed_state.id == Block::GLASS.default_state.id,
                event.replaced_state.is_air(),
                Block::from_state_id(state_at(pos)).is_air(),
            ),
        );
    });

    assert!(place_on_top(&player, &Block::GLASS, floor));
    assert_eq!(entries(&seen), ["Placer glass stone true true true"]);
    assert_eq!(state_at(pos), Block::GLASS.default_state.id);
}

/// A cancelled `BlockPlaceEvent` places nothing.
#[test]
fn cancel_entity_place_event() {
    let _serial = support::serial();
    let player = builder("CancelPlacer");
    let floor = spot(8);
    set(floor, Block::STONE.default_state.id);
    let pos = floor.up();
    set(pos, Block::AIR.default_state.id);
    stand_near(&player, pos);
    on::<BlockPlaceEvent, _>(move |event| {
        if event.block_position == pos {
            event.set_cancelled(true);
        }
    });

    assert!(!place_on_top(&player, &Block::GLASS, floor));
    assert!(Block::from_state_id(state_at(pos)).is_air());
}

/// `BlockEvent.EntityMultiPlaceEvent` (`BlockMultiPlaceEvent`) fires for a door with both
/// halves, after `BlockPlaceEvent`, and a cancel places neither half.
#[test]
fn cancel_entity_multi_place_event() {
    let _serial = support::serial();
    let player = builder("DoorPlacer");
    let floor = spot(9);
    set(floor, Block::STONE.default_state.id);
    let (lower, upper) = (floor.up(), floor.up().up());
    set(lower, Block::AIR.default_state.id);
    set(upper, Block::AIR.default_state.id);
    stand_near(&player, lower);
    let seen = log();
    let single = seen.clone();
    on::<BlockPlaceEvent, _>(move |event| {
        if event.block_position == lower {
            push(&single, "place");
        }
    });
    let multi = seen.clone();
    on::<BlockMultiPlaceEvent, _>(move |event| {
        let positions: Vec<_> = event.placed_blocks.iter().map(|(pos, _)| *pos).collect();
        if positions.first() != Some(&lower) {
            return;
        }
        let replaced_air = event
            .replaced_blocks
            .iter()
            .all(|(_, state)| state.is_air());
        push(
            &multi,
            format!(
                "multi {} {} {}",
                positions == [lower, upper],
                Block::from_state_id(event.placed_blocks[1].1).name,
                replaced_air,
            ),
        );
        event.set_cancelled(true);
    });

    assert!(!place_on_top(&player, &Block::OAK_DOOR, floor));
    assert_eq!(entries(&seen), ["place", "multi true oak_door true"]);
    assert!(Block::from_state_id(state_at(lower)).is_air());
    assert!(Block::from_state_id(state_at(upper)).is_air());
}

/// `BlockMultiPlaceEvent` carries the second block of a bed (the head), of a tall plant and of a
/// small dripleaf (the upper half), as their `setPlacedBy` sets it, and a cancel places neither.
#[test]
fn entity_multi_place_event_carries_the_second_block_of_each_kind() {
    let _serial = support::serial();
    let player = builder("KindPlacer");
    let kinds: [(i32, &'static Block, &'static Block); 3] = [
        (48, &Block::WHITE_BED, &Block::STONE),
        (49, &Block::TALL_GRASS, &Block::GRASS_BLOCK),
        (50, &Block::SMALL_DRIPLEAF, &Block::CLAY),
    ];
    let seen = log();
    for (slot, block, floor_block) in kinds {
        let floor = spot(slot);
        for dx in -1..=1 {
            for dz in -1..=1 {
                let at = floor.offset(Vector3::new(dx, 0, dz));
                set(at, floor_block.default_state.id);
                set(at.up(), Block::AIR.default_state.id);
                set(at.up().up(), Block::AIR.default_state.id);
            }
        }
        let pos = floor.up();
        stand_near(&player, pos);
        let multi = seen.clone();
        on::<BlockMultiPlaceEvent, _>(move |event| {
            if event.placed_blocks.first().map(|(first, _)| *first) != Some(pos) {
                return;
            }
            let (second_pos, second_state) = event.placed_blocks[1];
            let relation = if second_pos == pos.up() {
                "above"
            } else {
                "beside"
            };
            push(
                &multi,
                format!(
                    "{} {} {} {}",
                    event.placed_blocks.len(),
                    Block::from_state_id(second_state).name,
                    relation,
                    event.replaced_blocks.len(),
                ),
            );
            event.set_cancelled(true);
        });

        assert!(!place_on_top(&player, block, floor));
        assert!(Block::from_state_id(state_at(pos)).is_air());
    }

    assert_eq!(
        entries(&seen),
        [
            "2 white_bed beside 2",
            "2 tall_grass above 2",
            "2 small_dripleaf above 2"
        ]
    );
}

/// An enderman that places its carried block on a stone floor around `center`, as
/// `EndermanLeaveBlockGoal` does. Returns the goal and the enderman.
fn enderman_over_floor(center: BlockPos) -> (PlaceBlockGoal, Arc<EndermanEntity>) {
    for dx in -1..=1 {
        for dz in -1..=1 {
            let floor = center.offset(Vector3::new(dx, -1, dz));
            set(floor, Block::STONE.default_state.id);
            set(floor.up(), Block::AIR.default_state.id);
            set(floor.up().up(), Block::AIR.default_state.id);
        }
    }
    let world = support::world();
    let enderman = EndermanEntity::new(Entity::new(
        world,
        Vector3::new(
            f64::from(center.0.x) + 0.5,
            f64::from(center.0.y),
            f64::from(center.0.z) + 0.5,
        ),
        &EntityType::ENDERMAN,
    ));
    enderman.set_carried_block(Some(Block::DIRT.default_state.id));
    (PlaceBlockGoal::new(Arc::downgrade(&enderman)), enderman)
}

/// The goal picks a random target: tick it until the enderman placed or tried to place.
fn tick_until(goal: &mut PlaceBlockGoal, enderman: &EndermanEntity, done: impl Fn() -> bool) {
    for _ in 0..1000 {
        goal.tick(enderman);
        if done() {
            return;
        }
    }
    panic!("the enderman never chose a target on the floor");
}

/// `BlockEvent.EntityPlaceEvent` placed by an entity (`BlockEventEntityPlaceEvent`) fires
/// before the enderman sets its carried block, with the entity and the states.
#[test]
fn one_event_per_fire_site_entity_place_event_of_an_entity() {
    let _serial = support::serial();
    let center = spot(10);
    let (mut goal, enderman) = enderman_over_floor(center);
    let seen = log();
    let seen_by_handler = seen.clone();
    let id = enderman.mob_entity.living_entity.entity.entity_id;
    on::<BlockEventEntityPlaceEvent, _>(move |event| {
        if event.entity.get_entity().entity_id != id {
            return;
        }
        push(
            &seen_by_handler,
            format!(
                "{} {} {} {} {}",
                event.entity.get_entity().entity_type.resource_name,
                event.placed_state.id == Block::DIRT.default_state.id,
                event.replaced_state.is_air(),
                event.placed_against.id == Block::STONE.default_state.id,
                Block::from_state_id(state_at(event.pos)).is_air(),
            ),
        );
    });

    tick_until(&mut goal, &enderman, || !entries(&seen).is_empty());
    assert_eq!(entries(&seen), ["enderman true true true true"]);
    assert_eq!(enderman.get_carried_block(), None);
}

/// A cancelled `BlockEventEntityPlaceEvent` keeps the block and the carried block.
#[test]
fn cancel_entity_place_event_of_an_entity() {
    let _serial = support::serial();
    let center = spot(11);
    let (mut goal, enderman) = enderman_over_floor(center);
    let tried = log();
    let tried_by_handler = tried.clone();
    let id = enderman.mob_entity.living_entity.entity.entity_id;
    on::<BlockEventEntityPlaceEvent, _>(move |event| {
        if event.entity.get_entity().entity_id == id {
            push(&tried_by_handler, event.pos.to_string());
            event.set_cancelled(true);
        }
    });

    tick_until(&mut goal, &enderman, || !entries(&tried).is_empty());
    let target = entries(&tried)[0].clone();
    for dx in -1..=1 {
        for dz in -1..=1 {
            let pos = center.offset(Vector3::new(dx, 0, dz));
            assert!(
                Block::from_state_id(state_at(pos)).is_air(),
                "{pos} changed, target {target}"
            );
        }
    }
    assert_eq!(
        enderman.get_carried_block(),
        Some(Block::DIRT.default_state.id)
    );
}

/// `PlayerTickEvent.Pre` and `.Post` (`PlayerTickEventPre`, `PlayerTickEventPost`) fire at the
/// start and at the end of the tick of the player, once each.
#[test]
fn one_event_per_fire_site_player_tick_events() {
    let _serial = support::serial();
    let player = support::player("Ticker");
    let seen = log();
    let (pre, post) = (seen.clone(), seen.clone());
    on::<PlayerTickEventPre, _>(move |event| {
        if event.player.gameprofile.name == "Ticker" {
            push(&pre, "pre");
        }
    });
    on::<PlayerTickEventPost, _>(move |event| {
        if event.player.gameprofile.name == "Ticker" {
            push(&post, "post");
        }
    });

    player.tick(support::server());

    assert_eq!(entries(&seen), ["pre", "post"]);
}

/// An item entity at `pos`, in a chunk that the world ticks.
fn item_at(pos: BlockPos) -> Arc<ItemEntity> {
    load(pos);
    let world = support::world();
    // The forced ticket makes the chunk entity ticking, so the item ticks.
    world.set_chunk_forced(pos.chunk_position(), true);
    let entity = Entity::new(
        world.clone(),
        Vector3::new(
            f64::from(pos.0.x) + 0.5,
            f64::from(pos.0.y),
            f64::from(pos.0.z) + 0.5,
        ),
        &EntityType::ITEM,
    );
    let item = Arc::new(ItemEntity::new(entity, ItemStack::new(1, &Item::STICK)));
    world.spawn_entity(item.clone());
    item
}

fn age(item: &ItemEntity) -> i32 {
    item.get_entity()
        .tick_count
        .load(std::sync::atomic::Ordering::Relaxed)
}

/// `EntityTickEvent.Pre` and `.Post` (`EntityTickEventPre`, `EntityTickEventPost`) fire around
/// the tick of an entity in the world tick.
#[test]
fn one_event_per_fire_site_entity_tick_events() {
    let _serial = support::serial();
    let item = item_at(spot(12));
    let id = item.get_entity().entity_id;
    let seen = log();
    let (pre, post) = (seen.clone(), seen.clone());
    on::<EntityTickEventPre, _>(move |event| {
        if event.entity.get_entity().entity_id == id {
            push(
                &pre,
                format!(
                    "pre {}",
                    event
                        .entity
                        .get_entity()
                        .tick_count
                        .load(std::sync::atomic::Ordering::Relaxed)
                ),
            );
        }
    });
    on::<EntityTickEventPost, _>(move |event| {
        if event.entity.get_entity().entity_id == id {
            push(
                &post,
                format!(
                    "post {}",
                    event
                        .entity
                        .get_entity()
                        .tick_count
                        .load(std::sync::atomic::Ordering::Relaxed)
                ),
            );
        }
    });

    support::world().tick(support::server());

    assert_eq!(entries(&seen), ["pre 0", "post 1"]);
}

/// A cancelled `EntityTickEventPre` skips the tick and `EntityTickEventPost`.
#[test]
fn cancel_entity_tick_event_pre() {
    let _serial = support::serial();
    let item = item_at(spot(13));
    let id = item.get_entity().entity_id;
    let seen = log();
    let post = seen.clone();
    on::<EntityTickEventPre, _>(move |event| {
        if event.entity.get_entity().entity_id == id {
            event.set_cancelled(true);
        }
    });
    on::<EntityTickEventPost, _>(move |event| {
        if event.entity.get_entity().entity_id == id {
            push(&post, "post");
        }
    });

    support::world().tick(support::server());

    assert!(entries(&seen).is_empty());
    assert_eq!(age(&item), 0);
}

/// A cancelled `EntityTickEventPre` of a rider keeps its age: `ServerLevel.tickPassenger` runs
/// `commonTick` before `rideTick`, where `NeoForge` fires the event.
#[test]
fn cancel_entity_tick_event_pre_of_a_rider_keeps_its_age() {
    let _serial = support::serial();
    let vehicle = item_at(spot(33));
    let world = support::world();
    let rider = Arc::new(ItemEntity::new(
        Entity::new(
            world.clone(),
            vehicle.get_entity().pos.load(),
            &EntityType::ITEM,
        ),
        ItemStack::new(1, &Item::APPLE),
    ));
    world.spawn_entity(rider.clone());
    vehicle
        .get_entity()
        .add_passenger(vehicle.clone(), rider.clone());
    let id = rider.get_entity().entity_id;
    let seen = log();
    let pre = seen.clone();
    on::<EntityTickEventPre, _>(move |event| {
        if event.entity.get_entity().entity_id == id {
            push(
                &pre,
                format!(
                    "pre {}",
                    event
                        .entity
                        .get_entity()
                        .tick_count
                        .load(std::sync::atomic::Ordering::Relaxed)
                ),
            );
            event.set_cancelled(true);
        }
    });

    world.tick(support::server());

    assert_eq!(entries(&seen), ["pre 1"]);
    assert_eq!(age(&rider), 1);
}

/// A zombie at `pos` in a chunk that the world ticks, and a player 200 blocks east of it: the
/// zombie is beyond the despawn distance of its category (128 blocks) from every player.
fn far_zombie(pos: BlockPos, player: &str) -> Arc<dyn EntityBase> {
    far_mob(&EntityType::ZOMBIE, pos, player)
}

/// Like [`far_zombie`] for any mob type.
fn far_mob(entity_type: &'static EntityType, pos: BlockPos, player: &str) -> Arc<dyn EntityBase> {
    load(pos);
    let world = support::world();
    world.set_chunk_forced(pos.chunk_position(), true);
    let mob = from_type(entity_type, center(pos), &world, uuid::Uuid::new_v4());
    assert!(world.spawn_entity(mob.clone()));
    support::player(player)
        .get_entity()
        .set_pos(center(pos) + Vector3::new(200.0, 0.0, 0.0));
    mob
}

fn idle_ticks(mob: &Arc<dyn EntityBase>) -> &std::sync::atomic::AtomicI32 {
    &mob.get_mob()
        .unwrap()
        .get_mob_entity()
        .living_entity
        .no_action_time
}

fn is_live(entity: &Arc<dyn EntityBase>) -> bool {
    support::world()
        .get_entity_by_uuid(entity.get_entity().entity_uuid)
        .is_some()
}

/// A cancelled `EntityTickEventPre` keeps the despawn check: `NeoForge` patches
/// `ServerLevel.tickNonPassenger`, so the event covers `commonTick` and `tick`, and
/// `ServerLevel.tick` runs `Entity.checkDespawn` before it, outside the event.
#[test]
fn cancel_entity_tick_event_pre_keeps_the_despawn_check() {
    let _serial = support::serial();
    let zombie = far_zombie(spot(150), "DespawnCancelFar");
    let id = zombie.get_entity().entity_id;
    on::<EntityTickEventPre, _>(move |event| {
        if event.entity.get_entity().entity_id == id {
            event.set_cancelled(true);
        }
    });

    support::world().tick(support::server());

    assert!(!is_live(&zombie));
}

/// The despawn check keeps its persistence rule when the tick is cancelled: a mob that must
/// persist stays, as `Mob.checkDespawn` reads `isPersistenceRequired`.
#[test]
fn cancel_entity_tick_event_pre_keeps_a_persistent_mob() {
    let _serial = support::serial();
    let zombie = far_zombie(spot(151), "DespawnPersistFar");
    zombie
        .get_mob()
        .unwrap()
        .get_mob_entity()
        .set_persistence_required();
    let id = zombie.get_entity().entity_id;
    on::<EntityTickEventPre, _>(move |event| {
        if event.entity.get_entity().entity_id == id {
            event.set_cancelled(true);
        }
    });

    support::world().tick(support::server());

    assert!(is_live(&zombie));
}

/// A mob whose tick is not cancelled runs the despawn check once per world tick, at its turn
/// before the tick, not once there and once more in its own tick.
#[test]
fn the_despawn_check_runs_once_per_tick() {
    let _serial = support::serial();
    let zombie = far_zombie(spot(152), "DespawnOnceFar");
    let id = zombie.get_entity().entity_id;
    let checks = Arc::new(AtomicUsize::new(0));
    let deny = Arc::new(std::sync::atomic::AtomicBool::new(true));
    let (counted, denying) = (checks.clone(), deny.clone());
    on::<MobDespawnEvent, _>(move |event| {
        if event.entity.get_entity().entity_id == id {
            counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            if denying.load(std::sync::atomic::Ordering::Relaxed) {
                event.result = MobDespawnResult::Deny;
            }
        }
    });

    support::world().tick(support::server());

    assert_eq!(checks.load(std::sync::atomic::Ordering::Relaxed), 1);
    assert!(is_live(&zombie));
    assert!(
        zombie
            .get_entity()
            .tick_count
            .load(std::sync::atomic::Ordering::Relaxed)
            > 0
    );

    deny.store(false, std::sync::atomic::Ordering::Relaxed);
    support::world().tick(support::server());

    assert_eq!(checks.load(std::sync::atomic::Ordering::Relaxed), 2);
    assert!(!is_live(&zombie));
}

/// `EnderDragon.checkDespawn` is empty, and `NeoForge` does not patch it: a dragon far from
/// every player stays, and no `MobDespawnEvent` fires for it, where `Mob.checkDespawn` removes
/// a mob beyond the despawn distance of its category.
#[test]
fn the_ender_dragon_has_no_despawn_check() {
    let _serial = support::serial();
    let dragon = far_mob(&EntityType::ENDER_DRAGON, spot(153), "DespawnDragonFar");
    let id = dragon.get_entity().entity_id;
    let checks = Arc::new(AtomicUsize::new(0));
    let counted = checks.clone();
    on::<MobDespawnEvent, _>(move |event| {
        if event.entity.get_entity().entity_id == id {
            counted.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
            event.result = MobDespawnResult::Allow;
        }
    });

    dragon.check_despawn();

    assert!(is_live(&dragon));
    assert_eq!(checks.load(std::sync::atomic::Ordering::Relaxed), 0);
}

/// `WitherBoss.checkDespawn` resets `noActionTime` at every check, with or without a player in
/// the no-despawn distance, and never removes the wither by distance.
#[test]
fn the_wither_resets_its_idle_time_at_every_despawn_check() {
    let _serial = support::serial();
    let wither = far_mob(&EntityType::WITHER, spot(154), "DespawnWitherFar");
    idle_ticks(&wither).store(700, std::sync::atomic::Ordering::Relaxed);

    wither.check_despawn();

    assert!(is_live(&wither));
    assert_eq!(
        idle_ticks(&wither).load(std::sync::atomic::Ordering::Relaxed),
        0
    );
}

/// `NeoForge` patches `WitherBoss.checkDespawn` with `EventHooks.checkMobDespawn`, as
/// `Mob.checkDespawn`: `Allow` removes the wither and skips the vanilla check.
#[test]
fn the_wither_fires_the_mob_despawn_event() {
    let _serial = support::serial();
    let wither = far_mob(&EntityType::WITHER, spot(155), "DespawnWitherEvent");
    let id = wither.get_entity().entity_id;
    on::<MobDespawnEvent, _>(move |event| {
        if event.entity.get_entity().entity_id == id {
            event.result = MobDespawnResult::Allow;
        }
    });

    wither.check_despawn();

    assert!(!is_live(&wither));
}

/// `WitherBoss.checkDespawn` removes a wither on Peaceful: the type is not allowed there.
#[test]
fn a_wither_is_removed_on_peaceful() {
    let _serial = support::serial();
    let wither = far_mob(&EntityType::WITHER, spot(156), "DespawnWitherPeaceful");
    let world = support::world();
    let before = world.level_info.load().difficulty;
    world.set_difficulty(pumpkin_util::difficulty::Difficulty::Peaceful);

    world.tick(support::server());

    world.set_difficulty(before);
    assert!(!is_live(&wither));
}

/// Uses the note block at `pos` with `player`, as a right click without an item.
fn tune(player: &Arc<Player>, pos: BlockPos) -> BlockActionResult {
    let server = support::server();
    server.block_registry.on_use(
        &Block::NOTE_BLOCK,
        player,
        &pos,
        &BlockHitResult {
            face: &BlockDirection::Up,
            cursor_pos: &Vector3::new(0.5, 1.0, 0.5),
        },
        server,
        &support::world(),
    )
}

fn note_at(pos: BlockPos) -> u8 {
    NoteBlockLikeProperties::from_state_id(state_at(pos)).note
}

/// A note block at `pos` with the note 0 and air above.
fn note_block_at(pos: BlockPos) {
    set(pos, Block::NOTE_BLOCK.default_state.id);
    set(pos.up(), Block::AIR.default_state.id);
    assert_eq!(note_at(pos), 0);
}

/// `NoteBlockEvent.Change` (`NoteBlockEventChange`) fires before a tune, with the old and the
/// new note.
#[test]
fn one_event_per_fire_site_note_block_event_change() {
    let _serial = support::serial();
    let player = builder("Tuner");
    let pos = spot(14);
    note_block_at(pos);
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<NoteBlockEventChange, _>(move |event| {
        if event.pos == pos {
            push(
                &seen_by_handler,
                format!("{} {} {}", event.old_note, event.note, note_at(pos)),
            );
        }
    });

    assert!(matches!(tune(&player, pos), BlockActionResult::Success));
    assert_eq!(entries(&seen), ["0 1 0"]);
    assert_eq!(note_at(pos), 1);
}

/// A cancelled `NoteBlockEventChange` keeps the note and fails the use.
#[test]
fn cancel_note_block_event_change() {
    let _serial = support::serial();
    let player = builder("CancelTuner");
    let pos = spot(15);
    note_block_at(pos);
    on::<NoteBlockEventChange, _>(move |event| {
        if event.pos == pos {
            event.set_cancelled(true);
        }
    });

    assert!(matches!(tune(&player, pos), BlockActionResult::Fail));
    assert_eq!(note_at(pos), 0);
}

/// The note of `NoteBlockEventChange` is settable: the block takes the note of the last handler.
#[test]
fn change_a_settable_field_note_block_event_change() {
    let _serial = support::serial();
    let player = builder("SetTuner");
    let pos = spot(16);
    note_block_at(pos);
    on::<NoteBlockEventChange, _>(move |event| {
        if event.pos == pos {
            event.note = 12;
        }
    });

    assert!(matches!(tune(&player, pos), BlockActionResult::Success));
    assert_eq!(note_at(pos), 12);
}

/// `CropGrowEvent.Post` (`CropGrowEventPost`) fires after a crop grew in its random tick, with
/// the state before and after.
#[test]
fn one_event_per_fire_site_crop_grow_event_post() {
    let _serial = support::serial();
    let pos = spot(17);
    set(pos.down(), Block::FARMLAND.default_state.id);
    set(pos, Block::WHEAT.default_state.id);
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<CropGrowEventPost, _>(move |event| {
        if event.pos == pos {
            push(
                &seen_by_handler,
                format!(
                    "{} {} {}",
                    WheatLikeProperties::from_state_id(event.original_state.id).age,
                    WheatLikeProperties::from_state_id(event.state.id).age,
                    event.state.id == state_at(pos),
                ),
            );
        }
    });

    let world = support::world();
    let wheat = support::server()
        .block_registry
        .get_pumpkin_block(Block::WHEAT.id)
        .unwrap();
    // A random tick grows the crop with a chance of 1 in 26 or more.
    for _ in 0..5000 {
        wheat.random_tick(RandomTickArgs {
            world: &world,
            block: &Block::WHEAT,
            state_id: world.get_block_state_id(&pos),
            position: &pos,
        });
        if !entries(&seen).is_empty() {
            break;
        }
    }
    assert_eq!(entries(&seen), ["0 1 true"]);
}

/// Logs `<original> <new>` of each `CropGrowEventPost` at `pos`.
fn log_crop_grow_post(pos: BlockPos) -> Log {
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<CropGrowEventPost, _>(move |event| {
        if event.pos == pos {
            push(
                &seen_by_handler,
                format!(
                    "{} {}",
                    event.original_state.id.to_block().name,
                    event.state.id.to_block().name
                ),
            );
        }
    });
    seen
}

/// Random-ticks the block at `pos` until `seen` has an entry: the growth of most blocks has a
/// chance of 1 in 3 to 1 in 26 or less per tick.
fn tick_until_logged(pos: BlockPos, seen: &Log) {
    let world = support::world();
    let block = world.get_block(&pos);
    let behaviour = support::server()
        .block_registry
        .get_pumpkin_block(block.id)
        .unwrap();
    for _ in 0..20_000 {
        behaviour.random_tick(RandomTickArgs {
            world: &world,
            block,
            state_id: world.get_block_state_id(&pos),
            position: &pos,
        });
        if !entries(seen).is_empty() {
            return;
        }
    }
}

/// Air around `pos` and `floor` below it, for a plant that grows at `pos`.
fn plant_at(pos: BlockPos, floor: &Block, plant: &Block) {
    for dx in -1..=1 {
        for dz in -1..=1 {
            for dy in 0..=3 {
                set(
                    pos.offset(Vector3::new(dx, dy, dz)),
                    Block::AIR.default_state.id,
                );
            }
            set(pos.offset(Vector3::new(dx, -1, dz)), floor.default_state.id);
        }
    }
    set(pos, plant.default_state.id);
}

/// `CropGrowEvent.Post` fires in the random tick of a stem, as `StemBlock.randomTick` posts it.
#[test]
fn one_event_per_fire_site_crop_grow_event_post_of_a_stem() {
    let _serial = support::serial();
    let pos = spot(52);
    plant_at(pos, &Block::FARMLAND, &Block::PUMPKIN_STEM);
    let seen = log_crop_grow_post(pos);

    tick_until_logged(pos, &seen);

    assert_eq!(entries(&seen), ["pumpkin_stem pumpkin_stem"]);
}

/// A sweet berry bush grows with light above it.
#[test]
fn one_event_per_fire_site_crop_grow_event_post_of_a_sweet_berry_bush() {
    let _serial = support::serial();
    let pos = spot(53);
    plant_at(pos, &Block::GRASS_BLOCK, &Block::SWEET_BERRY_BUSH);
    let seen = log_crop_grow_post(pos);

    tick_until_logged(pos, &seen);

    assert_eq!(entries(&seen), ["sweet_berry_bush sweet_berry_bush"]);
}

/// Sugar cane at its last age grows the block above it, and `NeoForge` posts the event for the
/// new block with its default state.
#[test]
fn one_event_per_fire_site_crop_grow_event_post_of_sugar_cane() {
    let _serial = support::serial();
    let pos = spot(54);
    plant_at(pos, &Block::SAND, &Block::SUGAR_CANE);
    set(
        pos,
        CactusLikeProperties { age: 15 }.to_state_id(&Block::SUGAR_CANE),
    );
    let seen = log_crop_grow_post(pos.up());

    tick_until_logged(pos, &seen);

    assert_eq!(entries(&seen), ["sugar_cane sugar_cane"]);
    assert_eq!(support::world().get_block(&pos.up()), &Block::SUGAR_CANE);
}

/// A nether wart grows on soul sand.
#[test]
fn one_event_per_fire_site_crop_grow_event_post_of_a_nether_wart() {
    let _serial = support::serial();
    let pos = spot(55);
    plant_at(pos, &Block::SOUL_SAND, &Block::NETHER_WART);
    let seen = log_crop_grow_post(pos);

    tick_until_logged(pos, &seen);

    assert_eq!(entries(&seen), ["nether_wart nether_wart"]);
}

/// A growing plant head (kelp, weeping vines, twisting vines, cave vines) grows its next head,
/// and `NeoForge` posts the event at the new head.
#[test]
fn one_event_per_fire_site_crop_grow_event_post_of_a_growing_plant_head() {
    let _serial = support::serial();
    let cases: [(i32, &'static Block, BlockDirection); 4] = [
        (56, &Block::KELP, BlockDirection::Up),
        (57, &Block::WEEPING_VINES, BlockDirection::Down),
        (58, &Block::TWISTING_VINES, BlockDirection::Up),
        (59, &Block::CAVE_VINES, BlockDirection::Down),
    ];
    for (slot, head, growth) in cases {
        let pos = spot(slot);
        plant_at(pos, &Block::STONE, head);
        let grown_into = pos.offset(growth.to_offset());
        // Kelp grows into water, the others into air.
        set(
            grown_into,
            if head == &Block::KELP {
                Block::WATER.default_state.id
            } else {
                Block::AIR.default_state.id
            },
        );
        let seen = log_crop_grow_post(grown_into);

        tick_until_logged(pos, &seen);

        assert_eq!(entries(&seen), [format!("{0} {0}", head.name)]);
    }
}

/// A cactus grows its age with air above it.
#[test]
fn one_event_per_fire_site_crop_grow_event_post_of_a_cactus() {
    let _serial = support::serial();
    let pos = spot(60);
    plant_at(pos, &Block::SAND, &Block::CACTUS);
    let seen = log_crop_grow_post(pos);

    tick_until_logged(pos, &seen);

    assert_eq!(entries(&seen), ["cactus cactus"]);
}

/// A bamboo grows with air and light above it.
#[test]
fn one_event_per_fire_site_crop_grow_event_post_of_a_bamboo() {
    let _serial = support::serial();
    let pos = spot(61);
    plant_at(pos, &Block::DIRT, &Block::BAMBOO);
    let seen = log_crop_grow_post(pos);

    tick_until_logged(pos, &seen);

    assert_eq!(entries(&seen), ["bamboo bamboo"]);
}

/// A chorus flower with free air around grows upwards: its block becomes a chorus plant.
#[test]
fn one_event_per_fire_site_crop_grow_event_post_of_a_chorus_flower() {
    let _serial = support::serial();
    let pos = spot(62);
    plant_at(pos, &Block::END_STONE, &Block::CHORUS_FLOWER);
    let seen = log_crop_grow_post(pos);

    tick_until_logged(pos, &seen);

    assert_eq!(entries(&seen), ["chorus_flower chorus_plant"]);
}

/// A cocoa pod grows its age.
#[test]
fn one_event_per_fire_site_crop_grow_event_post_of_a_cocoa() {
    let _serial = support::serial();
    let pos = spot(63);
    plant_at(pos, &Block::JUNGLE_LOG, &Block::COCOA);
    let seen = log_crop_grow_post(pos);

    tick_until_logged(pos, &seen);

    assert_eq!(entries(&seen), ["cocoa cocoa"]);
}

/// Random-ticks the block at `pos` once.
fn random_tick_at(pos: BlockPos) {
    let world = support::world();
    let block = world.get_block(&pos);
    support::server()
        .block_registry
        .get_pumpkin_block(block.id)
        .unwrap()
        .random_tick(RandomTickArgs {
            world: &world,
            block,
            state_id: world.get_block_state_id(&pos),
            position: &pos,
        });
}

/// Sets `result` in each `CropGrowEventPre` at `pre_at`. Returns the logs of the `CropGrowEventPre`
/// at `pre_at` and of the `CropGrowEventPost` at `post_at`.
fn crop_pre_watch(pre_at: BlockPos, post_at: BlockPos, result: CropGrowResult) -> (Log, Log) {
    let pre = log();
    let post = log();
    let seen_pre = pre.clone();
    on::<CropGrowEventPre, _>(move |event| {
        if event.pos == pre_at {
            push(&seen_pre, "pre");
            event.result = result;
        }
    });
    let seen_post = post.clone();
    on::<CropGrowEventPost, _>(move |event| {
        if event.pos == post_at {
            push(&seen_post, "post");
        }
    });
    (pre, post)
}

/// A block that fires `CropGrowEventPre`: how to set it up at `pos`, and the positions of its
/// `CropGrowEventPre` and `CropGrowEventPost` for it.
struct PreCase {
    slot: i32,
    setup: fn(BlockPos),
    pre_at: fn(BlockPos) -> BlockPos,
    post_at: fn(BlockPos) -> BlockPos,
}

/// The rounds in which `Grow` must grow the plant. A growth roll of 1 in 26 or less passes all of
/// them with a chance below 1 in 10^40.
const PRE_GROW_ROUNDS: usize = 30;
/// The ticks in which `DoNotGrow` must stop the growth. A growth roll of 1 in 26 or more would pass
/// in them with a chance of 1 in 10^30 or more.
const PRE_STOP_TICKS: usize = 1000;

/// `Grow` grows the plant in every tick, with the roll or without one.
fn crop_pre_grows(case: &PreCase) {
    let pos = spot(case.slot);
    let (pre, post) = crop_pre_watch(
        (case.pre_at)(pos),
        (case.post_at)(pos),
        CropGrowResult::Grow,
    );
    for _ in 0..PRE_GROW_ROUNDS {
        (case.setup)(pos);
        random_tick_at(pos);
    }
    assert_eq!(entries(&pre).len(), PRE_GROW_ROUNDS);
    assert_eq!(entries(&post).len(), PRE_GROW_ROUNDS);
}

/// `DoNotGrow` stops the growth in every tick, also where the roll would pass.
fn crop_pre_stops(case: &PreCase) {
    let pos = spot(case.slot);
    let (pre, post) = crop_pre_watch(
        (case.pre_at)(pos),
        (case.post_at)(pos),
        CropGrowResult::DoNotGrow,
    );
    (case.setup)(pos);
    let before = state_at(pos);
    for _ in 0..PRE_STOP_TICKS {
        random_tick_at(pos);
    }
    assert_eq!(entries(&pre).len(), PRE_STOP_TICKS);
    assert!(entries(&post).is_empty());
    assert_eq!(state_at(pos), before);
}

/// A test that `Grow` grows a block and a test that `DoNotGrow` stops it.
macro_rules! crop_pre_tests {
    ($grows:ident, $stops:ident, $case:expr) => {
        #[test]
        fn $grows() {
            let _serial = support::serial();
            crop_pre_grows(&$case);
        }

        #[test]
        fn $stops() {
            let _serial = support::serial();
            crop_pre_stops(&$case);
        }
    };
}

const fn same_pos(pos: BlockPos) -> BlockPos {
    pos
}

/// `CropGrowEvent.Pre` (`CropGrowEventPre`) fires in a random tick of a crop, with the state of the
/// crop and the result `Default`.
#[test]
fn one_event_per_fire_site_crop_grow_event_pre() {
    let _serial = support::serial();
    let pos = spot(100);
    plant_at(pos, &Block::FARMLAND, &Block::WHEAT);
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<CropGrowEventPre, _>(move |event| {
        if event.pos == pos {
            push(
                &seen_by_handler,
                format!(
                    "{} {}",
                    event.state.id.to_block().name,
                    event.result == CropGrowResult::Default
                ),
            );
        }
    });

    random_tick_at(pos);

    assert_eq!(entries(&seen), ["wheat true"]);
}

crop_pre_tests!(
    crop_grow_event_pre_grows_a_crop,
    crop_grow_event_pre_stops_a_crop,
    PreCase {
        slot: 101,
        setup: |pos| plant_at(pos, &Block::FARMLAND, &Block::WHEAT),
        pre_at: same_pos,
        post_at: same_pos,
    }
);

crop_pre_tests!(
    crop_grow_event_pre_grows_a_stem,
    crop_grow_event_pre_stops_a_stem,
    PreCase {
        slot: 102,
        setup: |pos| plant_at(pos, &Block::FARMLAND, &Block::PUMPKIN_STEM),
        pre_at: same_pos,
        post_at: same_pos,
    }
);

crop_pre_tests!(
    crop_grow_event_pre_grows_a_sweet_berry_bush,
    crop_grow_event_pre_stops_a_sweet_berry_bush,
    PreCase {
        slot: 103,
        setup: |pos| plant_at(pos, &Block::GRASS_BLOCK, &Block::SWEET_BERRY_BUSH),
        pre_at: same_pos,
        post_at: same_pos,
    }
);

crop_pre_tests!(
    crop_grow_event_pre_grows_sugar_cane,
    crop_grow_event_pre_stops_sugar_cane,
    PreCase {
        slot: 104,
        setup: |pos| {
            plant_at(pos, &Block::SAND, &Block::SUGAR_CANE);
            set(
                pos,
                CactusLikeProperties { age: 15 }.to_state_id(&Block::SUGAR_CANE),
            );
        },
        pre_at: same_pos,
        post_at: |pos| pos.up(),
    }
);

crop_pre_tests!(
    crop_grow_event_pre_grows_a_nether_wart,
    crop_grow_event_pre_stops_a_nether_wart,
    PreCase {
        slot: 105,
        setup: |pos| plant_at(pos, &Block::SOUL_SAND, &Block::NETHER_WART),
        pre_at: same_pos,
        post_at: same_pos,
    }
);

/// The setup of a growing plant head that grows into `growth`: kelp grows into water, the others
/// into air.
fn plant_head_at(pos: BlockPos, head: &Block, growth: BlockDirection) {
    plant_at(pos, &Block::STONE, head);
    set(
        pos.offset(growth.to_offset()),
        if head == &Block::KELP {
            Block::WATER.default_state.id
        } else {
            Block::AIR.default_state.id
        },
    );
}

crop_pre_tests!(
    crop_grow_event_pre_grows_kelp,
    crop_grow_event_pre_stops_kelp,
    PreCase {
        slot: 106,
        setup: |pos| plant_head_at(pos, &Block::KELP, BlockDirection::Up),
        pre_at: |pos| pos.up(),
        post_at: |pos| pos.up(),
    }
);

crop_pre_tests!(
    crop_grow_event_pre_grows_weeping_vines,
    crop_grow_event_pre_stops_weeping_vines,
    PreCase {
        slot: 107,
        setup: |pos| plant_head_at(pos, &Block::WEEPING_VINES, BlockDirection::Down),
        pre_at: |pos| pos.down(),
        post_at: |pos| pos.down(),
    }
);

crop_pre_tests!(
    crop_grow_event_pre_grows_twisting_vines,
    crop_grow_event_pre_stops_twisting_vines,
    PreCase {
        slot: 108,
        setup: |pos| plant_head_at(pos, &Block::TWISTING_VINES, BlockDirection::Up),
        pre_at: |pos| pos.up(),
        post_at: |pos| pos.up(),
    }
);

crop_pre_tests!(
    crop_grow_event_pre_grows_cave_vines,
    crop_grow_event_pre_stops_cave_vines,
    PreCase {
        slot: 109,
        setup: |pos| plant_head_at(pos, &Block::CAVE_VINES, BlockDirection::Down),
        pre_at: |pos| pos.down(),
        post_at: |pos| pos.down(),
    }
);

crop_pre_tests!(
    crop_grow_event_pre_grows_a_cactus,
    crop_grow_event_pre_stops_a_cactus,
    PreCase {
        slot: 110,
        setup: |pos| plant_at(pos, &Block::SAND, &Block::CACTUS),
        pre_at: |pos| pos.up(),
        post_at: same_pos,
    }
);

crop_pre_tests!(
    crop_grow_event_pre_grows_a_bamboo,
    crop_grow_event_pre_stops_a_bamboo,
    PreCase {
        slot: 111,
        setup: |pos| plant_at(pos, &Block::DIRT, &Block::BAMBOO),
        pre_at: same_pos,
        post_at: same_pos,
    }
);

crop_pre_tests!(
    crop_grow_event_pre_grows_a_chorus_flower,
    crop_grow_event_pre_stops_a_chorus_flower,
    PreCase {
        slot: 112,
        setup: |pos| plant_at(pos, &Block::END_STONE, &Block::CHORUS_FLOWER),
        pre_at: |pos| pos.up(),
        post_at: same_pos,
    }
);

crop_pre_tests!(
    crop_grow_event_pre_grows_a_cocoa,
    crop_grow_event_pre_stops_a_cocoa,
    PreCase {
        slot: 113,
        setup: |pos| plant_at(pos, &Block::JUNGLE_LOG, &Block::COCOA),
        pre_at: same_pos,
        post_at: same_pos,
    }
);

/// `PistonEvent.Post` (`PistonEventPost`) fires after a piston extended.
#[test]
fn one_event_per_fire_site_piston_event_post() {
    let _serial = support::serial();
    let pos = spot(18);
    let mut piston = StickyPistonLikeProperties::default(&Block::PISTON);
    piston.facing = BlockDirection::Up.to_facing();
    set(pos, piston.to_state_id(&Block::PISTON));
    set(pos.up(), Block::AIR.default_state.id);
    set(pos.down(), Block::REDSTONE_BLOCK.default_state.id);
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<PistonEventPost, _>(move |event| {
        if event.pos == pos {
            push(
                &seen_by_handler,
                format!(
                    "{:?} {:?} {}",
                    event.move_type,
                    event.direction,
                    StickyPistonLikeProperties::from_state_id(event.state.id).extended,
                ),
            );
        }
    });

    let world = support::world();
    assert!(support::server().block_registry.on_synced_block_event(
        &Block::PISTON,
        &world,
        &pos,
        0,
        BlockDirection::Up as u8,
    ));
    assert_eq!(
        entries(&seen),
        [format!(
            "{:?} {:?} true",
            PistonMoveType::Extend,
            BlockDirection::Up
        )]
    );
}

/// `PistonEvent.Post` (`PistonEventPost`) fires after a piston retracted, with the retract
/// type and the state of the base after the move.
#[test]
fn one_event_per_fire_site_piston_event_post_of_a_retract() {
    let _serial = support::serial();
    let pos = spot(44);
    let mut piston = StickyPistonLikeProperties::default(&Block::PISTON);
    piston.facing = BlockDirection::Up.to_facing();
    piston.extended = true;
    set(pos, piston.to_state_id(&Block::PISTON));
    set(pos.up(), Block::AIR.default_state.id);
    set(pos.down(), Block::AIR.default_state.id);
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<PistonEventPost, _>(move |event| {
        if event.pos == pos {
            push(
                &seen_by_handler,
                format!(
                    "{:?} {:?} {}",
                    event.move_type,
                    event.direction,
                    event.state.id.to_block().name,
                ),
            );
        }
    });

    assert!(support::server().block_registry.on_synced_block_event(
        &Block::PISTON,
        &support::world(),
        &pos,
        1,
        BlockDirection::Up as u8,
    ));
    assert_eq!(
        entries(&seen),
        [format!(
            "{:?} {:?} moving_piston",
            PistonMoveType::Retract,
            BlockDirection::Up
        )]
    );
}

fn rule_value(value: &GameRuleValue<i64, bool>) -> String {
    value.to_string()
}

/// `GameRuleChangedEvent` fires after `World::set_game_rule` and after the `/gamerule` command,
/// with the new value. The rule of one world carries that world, and the rule of the server
/// (the command) carries none.
#[test]
fn one_event_per_fire_site_game_rule_changed_event() {
    let _serial = support::serial();
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<GameRuleChangedEvent, _>(move |event| {
        if event.rule == GameRule::KeepInventory {
            push(
                &seen_by_handler,
                format!(
                    "{} {}",
                    rule_value(&event.value),
                    event
                        .world
                        .as_ref()
                        .map_or("server", |world| world.dimension.minecraft_name)
                ),
            );
        }
    });

    support::world().set_game_rule(&GameRule::KeepInventory, GameRuleValue::Bool(true));
    let server = support::server();
    let source = CommandSender::Console.into_source(server).with_silent();
    server.command_dispatcher.load().handle_command(
        &source,
        &format!("gamerule {} false", GameRule::KeepInventory),
    );

    assert_eq!(
        entries(&seen),
        [
            format!("true {}", support::world().dimension.minecraft_name),
            "false server".to_owned()
        ]
    );
}

fn center(pos: BlockPos) -> Vector3<f64> {
    Vector3::new(
        f64::from(pos.0.x) + 0.5,
        f64::from(pos.0.y) + 0.5,
        f64::from(pos.0.z) + 0.5,
    )
}

/// Dirt at `pos` and air around it, for an explosion at its center.
fn dirt_at(pos: BlockPos) {
    for dx in -2..=2 {
        for dy in -2..=2 {
            for dz in -2..=2 {
                set(
                    pos.offset(Vector3::new(dx, dy, dz)),
                    Block::AIR.default_state.id,
                );
            }
        }
    }
    set(pos, Block::DIRT.default_state.id);
}

fn explode(pos: BlockPos) {
    support::world().explode(center(pos), 4.0, ExplosionInteraction::Tnt);
}

/// `ExplosionEvent.Start` (`ExplosionEventStart`) fires before the explosion with its world,
/// center and power, and a cancel keeps the blocks and fires no `ExplosionEventDetonate`.
#[test]
fn cancel_explosion_event_start() {
    let _serial = support::serial();
    let pos = spot(19);
    dirt_at(pos);
    let seen = log();
    let start = seen.clone();
    let world_name = support::world().dimension.minecraft_name;
    on::<ExplosionEventStart, _>(move |event| {
        if event.center == center(pos) {
            push(
                &start,
                format!(
                    "start {} {} {}",
                    event.world.dimension.minecraft_name == world_name,
                    event.power,
                    event.source_entity_id
                ),
            );
            event.set_cancelled(true);
        }
    });
    let detonate = seen.clone();
    on::<ExplosionEventDetonate, _>(move |event| {
        if event.center == center(pos) {
            push(&detonate, "detonate");
        }
    });

    explode(pos);

    assert_eq!(entries(&seen), ["start true 4 0"]);
    assert_eq!(state_at(pos), Block::DIRT.default_state.id);
}

/// An explosion with an entity source fires `ExplosionEventStart` once, before its blocks, and
/// upstream's `EntityExplodeEvent` once, with the blocks and the yield of `1 / power`.
#[test]
fn an_entity_explosion_fires_the_start_and_the_explode_event_once() {
    let _serial = support::serial();
    let pos = spot(97);
    dirt_at(pos);
    let seen = log();
    let start = seen.clone();
    on::<ExplosionEventStart, _>(move |event| {
        if event.center == center(pos) {
            push(&start, format!("start {}", event.source_entity_id != 0));
        }
    });
    let explode = seen.clone();
    on::<EntityExplodeEvent, _>(move |event| {
        if event.position == center(pos) {
            push(
                &explode,
                format!(
                    "explode blocks={} yield={}",
                    event.affected_blocks.len(),
                    event.yield_rate
                ),
            );
        }
    });
    let world = support::world();
    let source = Entity::new(world.clone(), center(pos), &EntityType::CREEPER);
    world.explode_from(&source, center(pos), 4.0, ExplosionInteraction::Tnt);

    assert_eq!(
        entries(&seen),
        ["start true", "explode blocks=1 yield=0.25"]
    );
}

/// `ExplosionEvent.Detonate` (`ExplosionEventDetonate`) fires with the blocks and the entities
/// of the explosion, and the explosion changes only the blocks that the handler left.
#[test]
fn change_a_settable_field_explosion_event_detonate() {
    let _serial = support::serial();
    let pos = spot(20);
    dirt_at(pos);
    let item = item_at(pos.up());
    let id = item.get_entity().entity_id;
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<ExplosionEventDetonate, _>(move |event| {
        if event.center != center(pos) {
            return;
        }
        push(
            &seen_by_handler,
            format!(
                "{} {}",
                event.affected_blocks.contains(&pos),
                event
                    .affected_entities
                    .iter()
                    .any(|entity| entity.get_entity().entity_id == id),
            ),
        );
        event.affected_blocks.clear();
    });

    explode(pos);

    assert_eq!(entries(&seen), ["true true"]);
    assert_eq!(state_at(pos), Block::DIRT.default_state.id);
}

/// `ExplosionEvent.Detonate` posts only from `ServerExplosion.hurtEntities`, which does nothing
/// for a radius below `1.0E-5`: an explosion of no power fires no `ExplosionEventDetonate`.
#[test]
fn explosion_event_detonate_does_not_fire_below_the_minimum_radius() {
    let _serial = support::serial();
    let pos = spot(40);
    dirt_at(pos);
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<ExplosionEventDetonate, _>(move |event| {
        if event.center == center(pos) {
            push(&seen_by_handler, format!("detonate {}", event.power));
        }
    });

    support::world().explode(center(pos), 0.0, ExplosionInteraction::Tnt);
    assert!(entries(&seen).is_empty());

    support::world().explode(center(pos), 4.0, ExplosionInteraction::Tnt);
    assert_eq!(entries(&seen), ["detonate 4"]);
}

/// The entity list of `ExplosionEventDetonate` is written back: an entity that the handler
/// removes takes no push, and the entity that it leaves does.
#[test]
fn explosion_event_detonate_writes_back_the_entity_list() {
    let _serial = support::serial();
    let pos = spot(41);
    dirt_at(pos);
    let kept = item_at(pos.up().offset(Vector3::new(1, 0, 0)));
    let removed = item_at(pos.up().offset(Vector3::new(-1, 0, 0)));
    let (kept_id, removed_id) = (kept.get_entity().entity_id, removed.get_entity().entity_id);
    on::<ExplosionEventDetonate, _>(move |event| {
        if event.center == center(pos.up()) {
            event
                .affected_entities
                .retain(|entity| entity.get_entity().entity_id != removed_id);
        }
    });
    let pushed = log();
    let pushed_by_handler = pushed.clone();
    on::<ExplosionKnockbackEvent, _>(move |event| {
        let id = event.entity.get_entity().entity_id;
        if id == kept_id || id == removed_id {
            push(&pushed_by_handler, id.to_string());
        }
    });

    explode(pos.up());

    assert_eq!(entries(&pushed), [kept_id.to_string()]);
}

/// `ExplosionKnockbackEvent` fires for an entity that the explosion pushes, and the entity takes
/// the knockback of the last handler.
#[test]
fn change_a_settable_field_explosion_knockback_event() {
    let _serial = support::serial();
    let pos = spot(21);
    dirt_at(pos);
    // The explosion is in the air above the dirt, so the dirt does not hide the item.
    let item = item_at(pos.up().offset(Vector3::new(1, 0, 0)));
    let id = item.get_entity().entity_id;
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<ExplosionKnockbackEvent, _>(move |event| {
        if event.entity.get_entity().entity_id != id {
            return;
        }
        push(
            &seen_by_handler,
            format!(
                "{} {}",
                event.knockback.x > 0.0,
                event.affected_blocks.contains(&pos)
            ),
        );
        event.knockback = Vector3::new(0.0, 7.0, 0.0);
    });

    explode(pos.up());

    assert_eq!(entries(&seen), ["true true"]);
    // The damage of the explosion adds a small push of its own; the vanilla push of a power 4
    // explosion stays far below 7.
    let velocity = item.get_entity().velocity.load();
    assert!(velocity.y >= 7.0 && velocity.x < 1.0, "{velocity:?}");
}

/// The knockback that `ExplosionKnockbackEvent` carries includes the factor
/// `1 - EXPLOSION_KNOCKBACK_RESISTANCE` of the pushed entity, as `ServerExplosion.hurtEntities`
/// computes `knockbackPower` before `EventHooks.getExplosionKnockback`.
#[test]
fn the_knockback_of_an_explosion_event_includes_the_explosion_knockback_resistance() {
    let _serial = support::serial();
    let pos = spot(134);
    dirt_at(pos);
    let world = support::world();
    // Two pigs the same distance from the center, on both sides of it.
    let at = |dx: f64| center(pos.up()) + Vector3::new(dx, -0.5, 0.0);
    let plain = from_type(&EntityType::PIG, at(1.5), &world, uuid::Uuid::new_v4());
    let resistant = from_type(&EntityType::PIG, at(-1.5), &world, uuid::Uuid::new_v4());
    resistant
        .get_living_entity()
        .unwrap()
        .set_attribute_base(&Attributes::EXPLOSION_KNOCKBACK_RESISTANCE, 0.75);
    assert!(world.spawn_entity(plain.clone()));
    assert!(world.spawn_entity(resistant.clone()));
    let (plain_id, resistant_id) = (
        plain.get_entity().entity_id,
        resistant.get_entity().entity_id,
    );
    let pushes = Arc::new(Mutex::new(Vec::new()));
    let pushed_by_handler = pushes.clone();
    on::<ExplosionKnockbackEvent, _>(move |event| {
        let id = event.entity.get_entity().entity_id;
        if id == plain_id || id == resistant_id {
            pushed_by_handler
                .lock()
                .unwrap()
                .push((id, event.knockback.x.abs()));
        }
    });

    explode(pos.up());

    let pushes = pushes.lock().unwrap().clone();
    let push_of = |wanted| {
        pushes
            .iter()
            .find(|(id, _)| *id == wanted)
            .map(|(_, push)| *push)
            .unwrap()
    };
    let (plain, resistant) = (push_of(plain_id), push_of(resistant_id));
    assert!(plain > 0.0, "{pushes:?}");
    assert!(
        (resistant - plain * 0.25).abs() < plain * 0.01,
        "{pushes:?}"
    );
}

/// `ChunkWatchEvent.UnWatch` (`ChunkWatchEventUnWatch`) fires for each chunk that leaves the
/// view of a player that moves, and for each chunk of the view when the player leaves.
#[test]
fn one_event_per_fire_site_chunk_watch_event_unwatch() {
    let _serial = support::serial();
    let player = support::player("Watcher");
    // The view change spawns the chunk watcher updates on the runtime of the server.
    let _runtime = support::RUNTIME.enter();
    let dropped = log();
    let dropped_by_handler = dropped.clone();
    on::<ChunkWatchEventUnWatch, _>(move |event| {
        if event.player.gameprofile.name == "Watcher" {
            push(
                &dropped_by_handler,
                format!("{} {}", event.pos.x, event.pos.y),
            );
        }
    });

    player
        .living_entity
        .entity
        .set_pos(Vector3::new(8.0, 100.0, 8.0));
    chunker::update_position(&player);
    let first = player.watched_section.load();
    let first_chunks: Vec<Vector2<i32>> = first.all_chunks_within().collect();
    assert!(entries(&dropped).is_empty());
    // Far enough that no chunk of the old view stays in the new one.
    player
        .living_entity
        .entity
        .set_pos(Vector3::new(8.0 + 16.0 * 200.0, 100.0, 8.0));
    chunker::update_position(&player);

    let mut unwatched = entries(&dropped);
    let mut expected: Vec<String> = first_chunks
        .iter()
        .map(|pos| format!("{} {}", pos.x, pos.y))
        .collect();
    unwatched.sort();
    expected.sort();
    assert_eq!(unwatched, expected);

    dropped.lock().unwrap().clear();
    let second = player.watched_section.load().all_chunks_within().len();
    support::RUNTIME.block_on(player.remove(true));
    assert_eq!(entries(&dropped).len(), second);
}

/// A player that moves to another world no longer watches the chunks of the old one: each of
/// them fires `ChunkWatchEventUnWatch` with the old world, as `ChunkMap.dropChunk` does.
#[test]
fn chunk_watch_event_unwatch_fires_when_the_player_changes_world() {
    let _serial = support::serial();
    let player = support::player_with_writer("WorldChanger");
    // The view change spawns the chunk watcher updates on the runtime of the server.
    let _runtime = support::RUNTIME.enter();
    let old_world = support::world();
    let dropped = log();
    let dropped_by_handler = dropped.clone();
    on::<ChunkWatchEventUnWatch, _>(move |event| {
        if event.player.gameprofile.name == "WorldChanger" {
            push(
                &dropped_by_handler,
                format!(
                    "{} {} {}",
                    event.world.dimension.minecraft_name, event.pos.x, event.pos.y
                ),
            );
        }
    });
    player
        .living_entity
        .entity
        .set_pos(Vector3::new(8.0, 100.0, 8.0));
    chunker::update_position(&player);
    let mut expected: Vec<String> = player
        .watched_section
        .load()
        .all_chunks_within()
        .map(|pos| format!("{} {} {}", old_world.dimension.minecraft_name, pos.x, pos.y))
        .collect();
    assert!(entries(&dropped).is_empty());

    let nether = support::server().create_world("unwatch_nether".to_owned(), Dimension::THE_NETHER);
    support::RUNTIME.block_on(player.teleport_world(
        nether,
        Vector3::new(8.0, 100.0, 8.0),
        None,
        None,
    ));

    let mut unwatched = entries(&dropped);
    unwatched.sort();
    expected.sort();
    assert_eq!(unwatched, expected);
}

/// Logs `load` and `unload` for the chunk events of `chunk`.
fn log_chunk_events(chunk: Vector2<i32>) -> Log {
    let seen = log();
    let loaded = seen.clone();
    on::<ChunkLoad, _>(move |event| {
        if event.chunk.x == chunk.x && event.chunk.z == chunk.y {
            push(&loaded, format!("load new={}", event.is_new_chunk));
        }
    });
    let unloaded = seen.clone();
    on::<ChunkUnloadEvent, _>(move |event| {
        if event.chunk_pos == chunk {
            push(&unloaded, "unload");
        }
    });
    seen
}

/// Removes the force ticket of `chunk` and waits until the chunk left the loaded chunks.
fn unload(chunk: Vector2<i32>) {
    let world = support::world();
    {
        let mut loading = world.level.chunk_loading.lock().unwrap();
        loading.remove_force_ticket(chunk);
        loading.send_change();
    };
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while world.level.is_chunk_loaded(&chunk) {
        assert!(Instant::now() < deadline, "the chunk did not unload");
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// Runs `World::update_active_chunks` until `seen` holds `expected`: the chunk scheduler
/// publishes a chunk before it queues the change, so one update can miss it.
fn update_chunks_until(seen: &Log, expected: &[&str]) {
    let world = support::world();
    let deadline = Instant::now() + support::SLOW_RUNNER;
    loop {
        world.update_active_chunks();
        if entries(seen) == expected {
            return;
        }
        assert!(
            Instant::now() < deadline,
            "the chunk events are {:?}",
            entries(seen)
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

/// `ChunkEvent.Load` (`ChunkLoad`) and `ChunkEvent.Unload` (`ChunkUnloadEvent`) fire in the world
/// tick after a chunk joined or left the loaded chunks of the world. `isNewChunk` is `true` for
/// the load that generated the chunk, and `false` for the next load.
#[test]
fn one_event_per_fire_site_chunk_load_and_unload_events() {
    let _serial = support::serial();
    // The other slots keep their force tickets, which keep their neighbours loaded.
    let chunk = spot(64).chunk_position();
    let seen = log_chunk_events(chunk);

    load(spot(64));
    update_chunks_until(&seen, &["load new=true"]);

    unload(chunk);
    update_chunks_until(&seen, &["load new=true", "unload"]);

    load(spot(64));
    update_chunks_until(&seen, &["load new=true", "unload", "load new=false"]);

    unload(chunk);
    update_chunks_until(
        &seen,
        &["load new=true", "unload", "load new=false", "unload"],
    );
}

/// A chunk that the generation made full and that unloads before the next world tick fires its
/// `ChunkLoad` with `isNewChunk` and its `ChunkUnloadEvent`, as `NeoForge` fires the load at
/// once: each generated chunk reports `isNewChunk` once. A chunk read from disk that loads and
/// unloads again between two world ticks fires neither event.
#[test]
fn a_chunk_loaded_and_unloaded_within_one_tick_fires_both_events_only_when_new() {
    let _serial = support::serial();
    let chunk = spot(32).chunk_position();
    let seen = log_chunk_events(chunk);

    load(spot(32));
    unload(chunk);
    update_chunks_until(&seen, &["load new=true", "unload"]);

    load(spot(32));
    unload(chunk);
    // The scheduler queues the unload right after it removes the chunk.
    std::thread::sleep(Duration::from_millis(100));
    support::world().update_active_chunks();
    assert_eq!(entries(&seen), ["load new=true", "unload"]);
}

/// Two water sources around a flowing water at `pos`, on a stone floor.
fn water_between_sources(pos: BlockPos) {
    let east = BlockPos::new(1, 0, 0).0;
    let flowing = Block::WATER
        .from_properties(&[Property::Level(1)])
        .to_state_id(&Block::WATER);
    for offset in [-1, 0, 1] {
        let at = pos.offset(east * offset);
        set(at.down(), Block::STONE.default_state.id);
        set(
            at.offset(Vector3::new(0, 0, 1)),
            Block::STONE.default_state.id,
        );
        set(
            at.offset(Vector3::new(0, 0, -1)),
            Block::STONE.default_state.id,
        );
        let water = if offset == 0 {
            flowing
        } else {
            Block::WATER.default_state.id
        };
        set(at, water);
    }
}

/// Runs the scheduled fluid tick of the water at `pos`.
fn tick_water(pos: BlockPos) {
    let world = support::world();
    support::server()
        .block_registry
        .get_pumpkin_fluid(Fluid::WATER.id)
        .unwrap()
        .on_scheduled_tick(&world, &Fluid::WATER, &pos);
}

/// `CreateFluidSourceEvent` fires for each source next to a flowing water, with the vanilla
/// result and the flowing fluid (`getFluid`), and the water becomes a source.
#[test]
fn one_event_per_fire_site_create_fluid_source_event() {
    let _serial = support::serial();
    let pos = spot(23);
    water_between_sources(pos);
    let seen = log();
    let seen_by_handler = seen.clone();
    let sources = [
        pos.offset(Vector3::new(-1, 0, 0)),
        pos.offset(Vector3::new(1, 0, 0)),
    ];
    on::<CreateFluidSourceEvent, _>(move |event| {
        if sources.contains(&event.pos) {
            push(
                &seen_by_handler,
                format!(
                    "{} {} {} {}",
                    event.pos.0.x - pos.0.x,
                    event.vanilla_result,
                    event.state.id == Block::WATER.default_state.id,
                    event.fluid.name
                ),
            );
        }
    });

    tick_water(pos);

    let seen = entries(&seen);
    assert!(seen.contains(&"-1 true true water".to_owned()), "{seen:?}");
    assert!(seen.contains(&"1 true true water".to_owned()), "{seen:?}");
    assert_eq!(state_at(pos), Block::WATER.default_state.id);
}

/// `can_convert` of `CreateFluidSourceEvent` is settable: a source that cannot convert does not
/// count, and the water stays flowing.
#[test]
fn change_a_settable_field_create_fluid_source_event() {
    let _serial = support::serial();
    let pos = spot(24);
    water_between_sources(pos);
    let sources = [
        pos.offset(Vector3::new(-1, 0, 0)),
        pos.offset(Vector3::new(1, 0, 0)),
    ];
    on::<CreateFluidSourceEvent, _>(move |event| {
        if sources.contains(&event.pos) {
            event.can_convert = false;
        }
    });

    tick_water(pos);

    assert_ne!(state_at(pos), Block::WATER.default_state.id);
}

/// An unlit campfire at `pos`, with air above it.
fn unlit_campfire_at(pos: BlockPos) -> BlockStateId {
    let mut campfire = CampfireLikeProperties::default(&Block::CAMPFIRE);
    campfire.lit = false;
    let state = campfire.to_state_id(&Block::CAMPFIRE);
    set(pos.down(), Block::STONE.default_state.id);
    set(pos, state);
    set(pos.up(), Block::AIR.default_state.id);
    state
}

/// Uses a flint and steel of `player` on the top of the block at `pos`.
fn light(player: &Player, pos: BlockPos) {
    let mut item = ItemStack::new(1, &Item::FLINT_AND_STEEL);
    let server = support::server();
    FlintAndSteelItem.use_on_block(
        &mut item,
        player,
        pos,
        BlockDirection::Up,
        Vector3::new(0.5, 1.0, 0.5),
        &Block::CAMPFIRE,
        server,
    );
}

fn lit(pos: BlockPos) -> bool {
    CampfireLikeProperties::from_state_id(state_at(pos)).lit
}

/// `BlockEvent.BlockToolModificationEvent` (`BlockEventBlockToolModificationEvent`) fires for a
/// flint and steel on a campfire with the player, the tool and the ability, and the campfire
/// lights.
#[test]
fn one_event_per_fire_site_block_tool_modification_event() {
    let _serial = support::serial();
    let player = builder("Lighter");
    let pos = spot(25);
    let unlit = unlit_campfire_at(pos);
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<BlockEventBlockToolModificationEvent, _>(move |event| {
        if event.pos == pos {
            push(
                &seen_by_handler,
                format!(
                    "{} {} {} {} {}",
                    event.player.as_ref().unwrap().gameprofile.name,
                    event.held_item.item.registry_key,
                    event.item_ability,
                    event.state.id == unlit,
                    event.final_state.map(|state| state.id) == Some(unlit),
                ),
            );
        }
    });

    light(&player, pos);

    assert_eq!(
        entries(&seen),
        ["Lighter flint_and_steel firestarter_light true true"]
    );
    assert!(lit(pos));
}

/// A cancelled `BlockEventBlockToolModificationEvent` leaves the campfire unlit: the flint and
/// steel places fire above it instead.
#[test]
fn cancel_block_tool_modification_event() {
    let _serial = support::serial();
    let player = builder("CancelLighter");
    let pos = spot(26);
    let unlit = unlit_campfire_at(pos);
    on::<BlockEventBlockToolModificationEvent, _>(move |event| {
        if event.pos == pos && event.item_ability == FIRESTARTER_LIGHT {
            event.set_cancelled(true);
        }
    });

    light(&player, pos);

    assert_eq!(state_at(pos), unlit);
}

/// The final state of `BlockEventBlockToolModificationEvent` is settable: the block takes it.
#[test]
fn change_a_settable_field_block_tool_modification_event() {
    let _serial = support::serial();
    let player = builder("SetLighter");
    let pos = spot(27);
    unlit_campfire_at(pos);
    on::<BlockEventBlockToolModificationEvent, _>(move |event| {
        if event.pos == pos {
            event.final_state = Some(Block::GLOWSTONE.default_state);
        }
    });

    light(&player, pos);

    assert_eq!(state_at(pos), Block::GLOWSTONE.default_state.id);
}

/// A dispenser at `pos` that faces up and holds a flint and steel, with `target` above it.
fn flint_and_steel_dispenser_at(pos: BlockPos, target: BlockStateId) {
    let mut dispenser = DispenserLikeProperties::default(&Block::DISPENSER);
    dispenser.facing = Facing::Up;
    set(pos, dispenser.to_state_id(&Block::DISPENSER));
    set(pos.up(), target);
    let entity = DispenserBlockEntity::new(pos);
    entity.items.write().unwrap()[0] = ItemStack::new(1, &Item::FLINT_AND_STEEL);
    support::world().add_block_entity(Arc::new(entity));
}

fn dispense(pos: BlockPos) {
    let world = support::world();
    DispenserBlock.on_scheduled_tick(OnScheduledTickArgs {
        world: &world,
        block: &Block::DISPENSER,
        state_id: world.get_block_state_id(&pos),
        position: &pos,
    });
}

/// A dispensed flint and steel places fire in air without `BlockEventBlockToolModificationEvent`,
/// and fires it for a TNT target before it primes the TNT (`FlintAndSteelDispenseItemBehavior`).
#[test]
fn dispensed_flint_and_steel_fires_the_tool_event_after_the_fire() {
    let _serial = support::serial();
    let (air, tnt) = (spot(30), spot(31));
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<BlockEventBlockToolModificationEvent, _>(move |event| {
        if event.pos == air.up() || event.pos == tnt.up() {
            push(
                &seen_by_handler,
                format!("{} {}", event.pos, event.state.id.to_block().name),
            );
            event.final_state = Some(Block::GLOWSTONE.default_state);
        }
    });

    flint_and_steel_dispenser_at(air, Block::AIR.default_state.id);
    dispense(air);
    assert!(entries(&seen).is_empty());
    assert_eq!(support::world().get_block(&air.up()), &Block::FIRE);

    flint_and_steel_dispenser_at(tnt, Block::TNT.default_state.id);
    dispense(tnt);
    assert_eq!(entries(&seen), [format!("{} tnt", tnt.up())]);
    assert_eq!(state_at(tnt.up()), Block::GLOWSTONE.default_state.id);
}

/// A dispenser of shears at `pos` that faces up, with `target` above it.
fn shears_dispenser_at(pos: BlockPos, target: BlockStateId) {
    let mut dispenser = DispenserLikeProperties::default(&Block::DISPENSER);
    dispenser.facing = Facing::Up;
    set(pos, dispenser.to_state_id(&Block::DISPENSER));
    set(pos.up(), target);
    let entity = DispenserBlockEntity::new(pos);
    entity.items.write().unwrap()[0] = ItemStack::new(1, &Item::SHEARS);
    support::world().add_block_entity(Arc::new(entity));
}

/// `ShearsDispenseItemBehavior` runs `CommonHooks.tryDispenseShearsHarvestBlock` first, which
/// posts `BlockToolModificationEvent` with `shears_harvest` for the block in front of the
/// dispenser (the state of the event is the one of the dispenser, as `source.state()`); the
/// final state of the last handler replaces the block, and a cancel changes nothing.
#[test]
fn dispensed_shears_fire_the_tool_event_with_shears_harvest() {
    let _serial = support::serial();
    let (set_to, cancelled) = (spot(42), spot(43));
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<BlockEventBlockToolModificationEvent, _>(move |event| {
        if event.item_ability != SHEARS_HARVEST {
            return;
        }
        if event.pos == set_to.up() {
            push(
                &seen_by_handler,
                format!(
                    "set {} {} {}",
                    event.pos,
                    event.state.id.to_block().name,
                    event.held_item.item.registry_key
                ),
            );
            event.final_state = Some(Block::GLOWSTONE.default_state);
        } else if event.pos == cancelled.up() {
            push(&seen_by_handler, "cancel");
            event.set_cancelled(true);
        }
    });

    shears_dispenser_at(set_to, Block::DIRT.default_state.id);
    dispense(set_to);
    assert_eq!(
        entries(&seen),
        [format!("set {} dispenser shears", set_to.up())]
    );
    assert_eq!(state_at(set_to.up()), Block::GLOWSTONE.default_state.id);

    shears_dispenser_at(cancelled, Block::DIRT.default_state.id);
    dispense(cancelled);
    assert_eq!(entries(&seen).last().map(String::as_str), Some("cancel"));
    assert_eq!(state_at(cancelled.up()), Block::DIRT.default_state.id);
}

/// A break with no player as the cause (a piston, a lost support, a machine) fires
/// `BreakBlockEvent` with `player == None`, and the block breaks.
#[test]
fn break_block_event_of_a_break_without_a_player() {
    let _serial = support::serial();
    let pos = spot(45);
    set(pos, Block::STONE.default_state.id);
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<BlockBreakEvent, _>(move |event| {
        if event.block_position == pos {
            push(
                &seen_by_handler,
                format!("{} {}", event.player.is_none(), event.block.name),
            );
        }
    });

    assert!(
        support::world()
            .break_block(&pos, None, BlockFlags::NOTIFY_ALL)
            .is_some()
    );

    assert_eq!(entries(&seen), ["true stone"]);
    assert!(Block::from_state_id(state_at(pos)).is_air());
}

/// Shears on a growing plant fire `BlockToolModificationEvent` with `shears_trim` and the state
/// of the plant, the plant takes the final state (age 25 as vanilla), and a cancel keeps it.
#[test]
fn shears_on_a_growing_plant_fire_the_tool_event_with_shears_trim() {
    let _serial = support::serial();
    let player = builder("Trimmer");
    let (trimmed, kept) = (spot(46), spot(47));
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<BlockEventBlockToolModificationEvent, _>(move |event| {
        if event.item_ability != SHEARS_TRIM {
            return;
        }
        if event.pos == trimmed {
            push(
                &seen_by_handler,
                format!(
                    "trim {} {}",
                    event.state.id.to_block().name,
                    event.held_item.item.registry_key
                ),
            );
        } else if event.pos == kept {
            event.set_cancelled(true);
        }
    });
    let trim = |pos: BlockPos| {
        set(pos, Block::KELP.default_state.id);
        let mut item = ItemStack::new(1, &Item::SHEARS);
        ShearsItem.use_on_block(
            &mut item,
            &player,
            pos,
            BlockDirection::Up,
            Vector3::new(0.5, 1.0, 0.5),
            &Block::KELP,
            support::server(),
        );
        (
            KelpLikeProperties::from_state_id(state_at(pos)).age,
            item.get_damage(),
        )
    };

    assert_eq!(trim(trimmed), (25, 1));
    assert_eq!(entries(&seen), ["trim kelp shears"]);
    assert_eq!(trim(kept), (0, 0), "a cancel keeps the plant and the tool");
}

/// A spawn entry of the test, as a mod adds one.
static TEST_SPAWNER: Spawner = Spawner {
    r#type: "minecraft:enderman",
    min_count: 1,
    max_count: 1,
    weight: 1,
};

/// `LevelEvent.PotentialSpawns` (`LevelEventPotentialSpawns`) fires when the natural spawner picks
/// a mob, with the category and the biome list, and the spawner picks from the list of the last
/// handler.
#[test]
fn change_a_settable_field_level_event_potential_spawns() {
    let _serial = support::serial();
    let pos = spot(28);
    load(pos);
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<LevelEventPotentialSpawns, _>(move |event| {
        if event.pos == pos {
            push(
                &seen_by_handler,
                format!(
                    "{} {}",
                    event.category.id == MobCategory::MONSTER.id,
                    !event.spawns.is_empty()
                ),
            );
            event.spawns = vec![&TEST_SPAWNER];
        }
    });

    let spawner =
        natural_spawner::get_random_spawn_mob_at(&support::world(), &MobCategory::MONSTER, &pos);

    assert_eq!(entries(&seen), ["true true"]);
    assert_eq!(
        spawner.map(|spawner| spawner.r#type),
        Some("minecraft:enderman")
    );
}

/// A cancelled `LevelEventPotentialSpawns` spawns nothing.
#[test]
fn cancel_level_event_potential_spawns() {
    let _serial = support::serial();
    let pos = spot(29);
    load(pos);
    on::<LevelEventPotentialSpawns, _>(move |event| {
        if event.pos == pos {
            event.set_cancelled(true);
        }
    });

    let spawner =
        natural_spawner::get_random_spawn_mob_at(&support::world(), &MobCategory::MONSTER, &pos);

    assert!(spawner.is_none());
}

/// `CactusBlock.randomTick` of `NeoForge` posts `CropGrowEvent.Pre` with `above`.
#[test]
fn cactus_pre_carries_the_block_above() {
    let _serial = support::serial();
    let pos = spot(130);
    plant_at(pos, &Block::SAND, &Block::CACTUS);
    let (pre, _post) = crop_pre_watch(pos.up(), pos, CropGrowResult::Default);
    random_tick_at(pos);
    assert_eq!(entries(&pre).len(), 1);
}

/// `ChorusFlowerBlock.randomTick` of `NeoForge` posts `CropGrowEvent.Pre` with `above`.
#[test]
fn chorus_flower_pre_carries_the_block_above() {
    let _serial = support::serial();
    let pos = spot(131);
    plant_at(pos, &Block::END_STONE, &Block::CHORUS_FLOWER);
    let (pre, _post) = crop_pre_watch(pos.up(), pos, CropGrowResult::Default);
    random_tick_at(pos);
    assert_eq!(entries(&pre).len(), 1);
}

/// `NeoForge` posts the cactus `Pre` before it counts the column: the top of a full column of
/// age 15 fires it too.
#[test]
fn a_full_cactus_column_still_fires_pre() {
    let _serial = support::serial();
    let pos = spot(132);
    plant_at(pos, &Block::SAND, &Block::CACTUS);
    let top = pos.up().up();
    set(pos.up(), Block::CACTUS.default_state.id);
    set(
        top,
        CactusLikeProperties { age: 15 }.to_state_id(&Block::CACTUS),
    );
    let (pre_above, _) = crop_pre_watch(top.up(), top, CropGrowResult::Default);
    let (pre_self, _) = crop_pre_watch(top, top, CropGrowResult::Default);
    random_tick_at(top);
    assert_eq!(
        entries(&pre_above).len() + entries(&pre_self).len(),
        1,
        "above {:?} self {:?}",
        entries(&pre_above),
        entries(&pre_self)
    );
}

/// `NeoForge` posts the bamboo `Pre` only below the height of 16.
#[test]
fn a_bamboo_of_height_16_does_not_fire_pre() {
    let _serial = support::serial();
    let pos = spot(133);
    plant_at(pos, &Block::DIRT, &Block::BAMBOO);
    for dy in 1..16 {
        set(
            pos.offset(Vector3::new(0, dy, 0)),
            Block::BAMBOO.default_state.id,
        );
    }
    let top = pos.offset(Vector3::new(0, 15, 0));
    set(top.up(), Block::AIR.default_state.id);
    let (pre, _) = crop_pre_watch(top, top, CropGrowResult::Default);
    random_tick_at(top);
    assert!(entries(&pre).is_empty(), "{:?}", entries(&pre));
}

/// The reason of every `TNTPrimeEvent` at `pos`.
fn tnt_prime_reasons(pos: BlockPos) -> Log {
    let seen = log();
    let seen_by_handler = seen.clone();
    on::<TNTPrimeEvent, _>(move |event| {
        if event.block_pos == pos {
            push(&seen_by_handler, event.prime_reason.clone());
        }
    });
    seen
}

/// Vanilla `TntBlock.neighborChanged` primes a powered TNT.
#[test]
fn a_powered_tnt_primes_with_the_cause_redstone() {
    let _serial = support::serial();
    let pos = spot(160);
    set(pos, Block::TNT.default_state.id);
    set(pos.down(), Block::REDSTONE_BLOCK.default_state.id);
    let seen = tnt_prime_reasons(pos);

    TNTBlock.on_neighbor_update(OnNeighborUpdateArgs {
        world: &support::world(),
        block: &Block::TNT,
        position: &pos,
        source_block: &Block::REDSTONE_BLOCK,
        notify: false,
    });

    assert_eq!(entries(&seen), ["REDSTONE"]);
}

/// `FlintAndSteelDispenseItemBehavior` primes a TNT in front of the dispenser.
#[test]
fn a_dispenser_primes_a_tnt_with_the_cause_item() {
    let _serial = support::serial();
    let dispenser = spot(161);
    let seen = tnt_prime_reasons(dispenser.up());
    flint_and_steel_dispenser_at(dispenser, Block::TNT.default_state.id);

    dispense(dispenser);

    assert_eq!(entries(&seen), ["ITEM"]);
}

/// `TntBlock.useItemOn` primes a TNT for a player with a flint and steel or a fire charge.
#[test]
fn a_player_primes_a_tnt_with_the_cause_player() {
    let _serial = support::serial();
    let player = builder("TntLighter");
    for (slot, item) in [(162, &Item::FLINT_AND_STEEL), (163, &Item::FIRE_CHARGE)] {
        let pos = spot(slot);
        set(pos, Block::TNT.default_state.id);
        let seen = tnt_prime_reasons(pos);
        let mut stack = ItemStack::new(1, item);

        TNTBlock.use_with_item(UseWithItemArgs {
            server: support::server(),
            world: &support::world(),
            block: &Block::TNT,
            position: &pos,
            player: &player,
            hit: &BlockHitResult {
                face: &BlockDirection::Up,
                cursor_pos: &Vector3::new(0.5, 1.0, 0.5),
            },
            item_stack: &mut stack,
            equipment_slot: &EquipmentSlot::MAIN_HAND,
        });

        assert_eq!(entries(&seen), ["PLAYER"], "{}", item.registry_key);
    }
}

/// `TntBlock.playerWillDestroy` primes an unstable TNT that a survival player breaks.
#[test]
fn a_player_breaking_an_unstable_tnt_primes_it_with_the_cause_player() {
    let _serial = support::serial();
    let player = builder("TntBreaker");
    player.set_gamemode(GameMode::Survival);
    let pos = spot(164);
    let unstable = TntLikeProperties { r#unstable: true }.to_state_id(&Block::TNT);
    set(pos, unstable);
    let seen = tnt_prime_reasons(pos);

    TNTBlock.broken(BrokenArgs {
        block: &Block::TNT,
        player: &player,
        position: &pos,
        server: support::server(),
        world: &support::world(),
        state: BlockState::from_id(unstable),
    });

    assert_eq!(entries(&seen), ["PLAYER"]);
}

/// `TntBlock.onProjectileHit` primes a TNT that a burning projectile hits.
#[test]
fn a_burning_projectile_primes_a_tnt_with_the_cause_projectile() {
    let _serial = support::serial();
    let pos = spot(165);
    set(pos, Block::TNT.default_state.id);
    let seen = tnt_prime_reasons(pos);
    let arrow = from_type(
        &EntityType::ARROW,
        center(pos),
        &support::world(),
        uuid::Uuid::new_v4(),
    );
    arrow.set_on_fire_for(5.0);

    TNTBlock.on_projectile_hit(OnProjectileHitArgs {
        server: support::server(),
        world: &support::world(),
        block: &Block::TNT,
        state: Block::TNT.default_state,
        position: &pos,
        projectile: arrow.as_ref(),
        hit_pos: &center(pos),
    });

    assert_eq!(entries(&seen), ["PROJECTILE"]);
}

/// `TntBlock.wasExploded` primes a TNT that an explosion destroys. The primed TNT is the one of
/// the explosion, with a random short fuse.
#[test]
fn an_exploded_tnt_primes_with_the_cause_explosion() {
    let _serial = support::serial();
    let pos = spot(166);
    set(pos, Block::TNT.default_state.id);
    set(pos.east(), Block::AIR.default_state.id);
    let seen = tnt_prime_reasons(pos);

    support::world().explode(center(pos.east()), 4.0, ExplosionInteraction::Tnt);

    assert_eq!(entries(&seen), ["EXPLOSION"]);
}

/// `FireBlock.checkBurnOut` primes a TNT that burns. The fire sits on netherrack, which burns
/// forever, and ticks until it reaches the TNT.
#[test]
fn a_burning_tnt_primes_with_the_cause_fire() {
    let _serial = support::serial();
    let pos = spot(167);
    let fire = pos.east();
    set(pos, Block::TNT.default_state.id);
    set(fire.down(), Block::NETHERRACK.default_state.id);
    set(fire, Block::FIRE.default_state.id);
    // The fire spreads only near a player.
    support::player("TntFireWatcher")
        .get_entity()
        .set_pos(center(fire));
    let seen = tnt_prime_reasons(pos);

    for _ in 0..2000 {
        if !entries(&seen).is_empty() {
            break;
        }
        FireBlock.on_scheduled_tick(OnScheduledTickArgs {
            world: &support::world(),
            block: &Block::FIRE,
            state_id: support::world().get_block_state_id(&fire),
            position: &fire,
        });
    }

    assert_eq!(entries(&seen), ["FIRE"]);
}
