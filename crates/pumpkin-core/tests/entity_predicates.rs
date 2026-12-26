//! `EntitySelector` of vanilla on whole entities: players, game modes and living entities.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    sync::Arc,
    time::{Duration, Instant},
};

use pumpkin_core::{
    block::{
        BlockBehaviour, OnScheduledTickArgs,
        blocks::redstone::pressure_plate::plate::PressurePlateBlock,
    },
    entity::{EntityBase, player::Player, predicate::EntityPredicate, r#type::from_type},
};
use pumpkin_data::{Block, damage::DamageType, entity::EntityType};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::{GameMode, math::position::BlockPos};
use pumpkin_world::world::BlockFlags;
use uuid::Uuid;

fn load_chunk(pos: BlockPos) {
    let world = support::world();
    let chunk = pos.chunk_position();
    let mut loading = world.level.chunk_loading.lock().unwrap();
    loading.add_force_ticket(chunk);
    loading.send_change();
    drop(loading);
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !world.level.is_chunk_loaded(&chunk) {
        assert!(Instant::now() < deadline, "the chunk of {pos} did not load");
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn player_at(name: &str, pos: BlockPos, mode: GameMode) -> Arc<Player> {
    let player = support::player_with_writer(name);
    player.set_client_loaded(true);
    player.gamemode.store(mode);
    player.get_entity().set_pos(pos.to_centered_f64());
    player
}

fn spawn(kind: &'static EntityType, pos: BlockPos) -> Arc<dyn EntityBase> {
    let world = support::world();
    let entity = from_type(kind, pos.to_centered_f64(), &world, Uuid::new_v4());
    assert!(world.spawn_entity(entity.clone()));
    entity
}

/// An anvil that faces east and falls at `pos`, as `AnvilBlock.falling` sets it up.
fn falling_anvil(pos: BlockPos) -> Arc<dyn EntityBase> {
    let anvil = spawn(&EntityType::FALLING_BLOCK, pos);
    let mut nbt = NbtCompound::new();
    let mut properties = NbtCompound::new();
    properties.put_string("facing", "east".to_string());
    let mut state = NbtCompound::new();
    state.put_string("id", "minecraft:anvil".to_string());
    state.put_compound("properties", properties);
    nbt.put_compound("BlockState", state);
    nbt.put_bool("HurtEntities", true);
    nbt.put_float("FallHurtAmount", 2.0);
    nbt.put_int("FallHurtMax", 40);
    anvil.read_nbt_non_mut(&nbt);
    anvil
}

/// `FallingBlockEntity.causeFallDamage` hurts the living entities below, without the players in
/// creative and spectator mode.
#[test]
fn a_falling_anvil_hurts_mobs_and_survival_players() {
    let _serial = support::serial();
    let pos = BlockPos::new(8, 150, 8);
    load_chunk(pos);
    let zombie = spawn(&EntityType::ZOMBIE, pos);
    let players = [
        player_at("Survivor", pos, GameMode::Survival),
        player_at("Creator", pos, GameMode::Creative),
        player_at("Ghost", pos, GameMode::Spectator),
    ];
    let anvil = falling_anvil(pos);

    anvil.cause_fall_damage_from(anvil.as_ref(), 5.0, 1.0, DamageType::FALL);

    let hurt = |entity: &dyn EntityBase| {
        let living = entity.get_living_entity().unwrap();
        living.health.load() < living.get_max_health()
    };
    assert!(hurt(zombie.as_ref()), "the zombie");
    assert_eq!(
        players.each_ref().map(|player| hurt(player.as_ref())),
        [true, false, false],
        "[survival, creative, spectator]"
    );
}

/// `Mob.getTarget` and `EntitySelector`: a mob has no creative and no spectator target.
#[test]
fn the_selectors_know_players_and_vehicles() {
    let _serial = support::serial();
    let pos = BlockPos::new(8, 150, 40);
    load_chunk(pos);
    let zombie = spawn(&EntityType::ZOMBIE, pos);
    let player = player_at("Changer", pos, GameMode::Survival);
    let test = |predicate: EntityPredicate<'_>, entity: &dyn EntityBase| predicate.test(entity);

    let mut found = Vec::new();
    for mode in [GameMode::Survival, GameMode::Creative, GameMode::Spectator] {
        player.gamemode.store(mode);
        found.push([
            test(EntityPredicate::ExceptCreativeOrSpectator, player.as_ref()),
            test(EntityPredicate::ExceptSpectator, player.as_ref()),
        ]);
    }
    assert_eq!(found, [[true, true], [false, true], [false, false]]);

    assert!(test(EntityPredicate::ValidLivingEntity, zombie.as_ref()));
    let minecart = spawn(&EntityType::MINECART, pos);
    assert!(!test(EntityPredicate::ValidLivingEntity, minecart.as_ref()));

    let cart = minecart.get_entity();
    assert!(test(EntityPredicate::NotRiding(cart), zombie.as_ref()));
    cart.add_passenger(minecart.clone(), zombie.clone());
    assert!(!test(EntityPredicate::NotRiding(cart), zombie.as_ref()));
}

/// `BasePressurePlateBlock.getEntityCount` counts no spectators.
#[test]
fn a_spectator_does_not_press_a_plate() {
    let _serial = support::serial();
    let pos = BlockPos::new(8, 150, 72);
    load_chunk(pos);
    let world = support::world();
    let plate = &Block::OAK_PRESSURE_PLATE;
    world.set_block_state(
        &pos.down(),
        Block::STONE.default_state.id,
        BlockFlags::empty(),
    );
    world.set_block_state(&pos, plate.default_state.id, BlockFlags::empty());
    let player = player_at("Presser", pos, GameMode::Survival);
    player.get_entity().set_pos(pos.to_f64());
    let pressed = || {
        let state = world.get_block_state(&pos);
        world.block_registry.on_entity_collision(
            plate,
            &world,
            player.as_ref(),
            &pos,
            state,
            support::server(),
        );
        world.get_block_state_id(&pos) != plate.default_state.id
    };

    assert!(pressed(), "a survival player presses it");
    player.gamemode.store(GameMode::Spectator);
    PressurePlateBlock.on_scheduled_tick(OnScheduledTickArgs {
        world: &world,
        block: plate,
        state_id: world.get_block_state_id(&pos),
        position: &pos,
    });
    assert!(!pressed(), "a spectator does not hold it down");
}

/// `FallingBlockEntity.causeFallDamage` damages the anvil with a chance of 5 % for each block of
/// the fall and 5 % more, so a fall of 20 blocks always does.
#[test]
fn a_falling_anvil_chips_and_breaks() {
    let _serial = support::serial();
    let pos = BlockPos::new(8, 150, 104);
    load_chunk(pos);
    let world = support::world();
    world.set_block_state(
        &pos.down(),
        Block::STONE.default_state.id,
        BlockFlags::empty(),
    );
    let anvil = falling_anvil(pos);
    let fall = |distance| {
        anvil.cause_fall_damage_from(anvil.as_ref(), distance, 1.0, DamageType::FALL);
        let mut nbt = NbtCompound::new();
        anvil.write_custom_nbt(&mut nbt);
        let state = nbt.get_compound("BlockState").unwrap();
        let facing = state.get_compound("properties").unwrap();
        (
            state.get_string("id").unwrap().to_string(),
            facing.get_string("facing").unwrap().to_string(),
            nbt.get_bool("CancelDrop").unwrap(),
        )
    };
    let state = |name: &str, broken| (format!("minecraft:{name}"), "east".to_string(), broken);

    // A fall of one block does no damage, so it never chips.
    for _ in 0..200 {
        assert_eq!(fall(1.0), state("anvil", false));
    }
    assert_eq!(fall(20.0), state("chipped_anvil", false));
    assert_eq!(fall(20.0), state("damaged_anvil", false));
    assert_eq!(fall(20.0), state("damaged_anvil", true));

    for _ in 0..100 {
        if !anvil.get_entity().is_removed() {
            anvil.tick(anvil.as_ref(), support::server());
        }
    }
    assert!(anvil.get_entity().is_removed(), "the anvil landed");
    assert_eq!(world.get_block(&pos), &Block::AIR);
    let items = world
        .entities
        .load()
        .iter()
        .filter(|entity| entity.get_entity().entity_type == &EntityType::ITEM)
        .count();
    assert_eq!(items, 0, "a broken anvil leaves no item");
}
