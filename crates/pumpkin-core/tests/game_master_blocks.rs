//! Vanilla game master blocks and op-only block entity data: only a player who
//! `canUseGameMasterBlocks` (creative mode and the game master permission level) places or
//! breaks a game master block, and only that player applies the item data of an op-only block
//! entity type.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::sync::Arc;
use std::time::{Duration, Instant};

use pumpkin_core::block::blocks::command::CommandBlock;
use pumpkin_core::block::{BlockBehaviour, BlockPlaceContext, OnScheduledTickArgs};
use pumpkin_core::entity::player::Player;
use pumpkin_data::block_properties::{
    LecternLikeProperties, StructureBlockLikeProperties, StructureblockMode,
};
use pumpkin_data::data_component_impl::BlockEntityDataImpl;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::{Block, BlockDirection};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
use pumpkin_util::{GameMode, PermissionLvl};
use pumpkin_world::world::BlockFlags;

/// A position in the air, outside the spawn protection, that the test at `slot` owns.
fn spot(slot: i32) -> BlockPos {
    let spawn = support::world().get_spawn_location().0;
    BlockPos::new(spawn.0.x + 64 + slot * 16, 150, spawn.0.z + 64)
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

fn set(pos: BlockPos, block: &Block) {
    load(pos);
    support::world().set_block_state(&pos, block.default_state.id, BlockFlags::NOTIFY_ALL);
}

fn creative(name: &str, permission: PermissionLvl) -> Arc<Player> {
    let player = support::player(name);
    player.gamemode.store(GameMode::Creative);
    player.permission_lvl.store(permission);
    player
}

/// `item` with the `block_entity_data` component `nbt`.
fn with_block_entity_data(item: &'static Item, nbt: NbtCompound) -> ItemStack {
    let mut stack = ItemStack::new(1, item);
    stack.set_data_component(BlockEntityDataImpl { nbt });
    stack
}

/// Places the held block item of `player` on the top of `floor`, as `BlockItem.place` does.
fn place_on_top(player: &Arc<Player>, block: &'static Block, floor: BlockPos) -> bool {
    let server = support::server();
    server
        .block_registry
        .place_block(
            player,
            block,
            server,
            &BlockPlaceContext {
                clicked_pos: floor,
                clicked_face: BlockDirection::Up,
                cursor_pos: Vector3::new(0.5, 1.0, 0.5),
            },
            &player.inventory().held_item(),
        )
        .unwrap()
        .is_some()
}

/// The saved data of the block entity at `pos`.
fn saved_data(pos: BlockPos) -> NbtCompound {
    let block_entity = support::world().get_block_entity(&pos).unwrap();
    let mut nbt = NbtCompound::new();
    block_entity.write_nbt(&mut nbt);
    nbt
}

/// The item data of a command block whose command turns `target` into gold.
fn gold_command(target: BlockPos) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", "minecraft:command_block".to_owned());
    nbt.put_string(
        "Command",
        format!(
            "setblock {} {} {} minecraft:gold_block",
            target.0.x, target.0.y, target.0.z
        ),
    );
    nbt
}

/// Runs the block tick of the command block at `pos`, if one is scheduled. Returns whether
/// `target` is gold after it.
fn run_scheduled_command(pos: BlockPos, target: BlockPos) -> bool {
    let world = support::world();
    if world.is_block_tick_scheduled(&pos, &Block::COMMAND_BLOCK) {
        CommandBlock.on_scheduled_tick(OnScheduledTickArgs {
            world: &world,
            block: &Block::COMMAND_BLOCK,
            state_id: world.get_block_state_id(&pos),
            position: &pos,
        });
    }
    world.get_block(&target) == &Block::GOLD_BLOCK
}

/// Places a command block whose item data holds a command that turns `target` into gold, powers
/// it with a redstone block, and runs the block tick that the rising edge schedules, if any.
/// Returns whether the command block was placed and whether the command ran.
fn place_and_power_command_block(player: &Arc<Player>, slot: i32) -> (bool, bool) {
    let world = support::world();
    let floor = spot(slot);
    let pos = floor.up();
    let power = pos.west();
    let target = pos.up().up();
    set(floor, &Block::STONE);
    set(pos, &Block::AIR);
    set(power, &Block::AIR);
    set(target, &Block::AIR);
    player.inventory().set_held_item(with_block_entity_data(
        &Item::COMMAND_BLOCK,
        gold_command(target),
    ));

    let placed = place_on_top(player, &Block::COMMAND_BLOCK, floor);
    set(power, &Block::REDSTONE_BLOCK);
    let ran = run_scheduled_command(pos, target);

    world.remove_block_entity(&pos);
    set(pos, &Block::AIR);
    set(power, &Block::AIR);
    set(target, &Block::AIR);
    (placed, ran)
}

/// Vanilla `GameMasterBlockItem.getPlacementState` places nothing for a player who fails
/// `Player.canUseGameMasterBlocks`, and `BlockItem.updateCustomBlockEntityTag` loads the command
/// of the item only for a player who passes it. Before the fix a creative player at level 0
/// placed the command block with the command of the item, and a redstone signal ran it.
#[test]
fn a_command_block_with_a_command_needs_a_game_master() {
    let _serial = support::serial();
    let player = creative("gm_cmd_level_0", PermissionLvl::Zero);
    let by_level_0 = place_and_power_command_block(&player, 0);
    player.permission_lvl.store(PermissionLvl::Two);
    let by_level_2 = place_and_power_command_block(&player, 1);
    player.gamemode.store(GameMode::Survival);
    player.permission_lvl.store(PermissionLvl::Four);
    let by_survival_operator = place_and_power_command_block(&player, 2);

    assert_eq!(by_level_0, (false, false));
    assert_eq!(by_level_2, (true, true));
    assert_eq!(by_survival_operator, (false, false));
}

/// Vanilla `GameMasterBlockItem` is the item of every `GameMasterBlock`: the command blocks, the
/// structure block, the jigsaw block, the test block and the test instance block.
#[test]
fn every_game_master_block_needs_a_game_master_to_place() {
    let _serial = support::serial();
    let world = support::world();
    let floor = spot(3);
    let pos = floor.up();
    set(floor, &Block::STONE);
    let blocks: [(&'static Block, &'static Item); 7] = [
        (&Block::COMMAND_BLOCK, &Item::COMMAND_BLOCK),
        (&Block::CHAIN_COMMAND_BLOCK, &Item::CHAIN_COMMAND_BLOCK),
        (
            &Block::REPEATING_COMMAND_BLOCK,
            &Item::REPEATING_COMMAND_BLOCK,
        ),
        (&Block::STRUCTURE_BLOCK, &Item::STRUCTURE_BLOCK),
        (&Block::JIGSAW, &Item::JIGSAW),
        (&Block::TEST_BLOCK, &Item::TEST_BLOCK),
        (&Block::TEST_INSTANCE_BLOCK, &Item::TEST_INSTANCE_BLOCK),
    ];
    let player = support::player("gm_placer");
    player.gamemode.store(GameMode::Creative);

    let mut placed = Vec::new();
    for (block, item) in blocks {
        for permission in [PermissionLvl::Zero, PermissionLvl::Two] {
            player.permission_lvl.store(permission);
            player.inventory().set_held_item(ItemStack::new(1, item));
            set(pos, &Block::AIR);
            let was_placed = place_on_top(&player, block, floor);
            placed.push((block.name, permission, was_placed));
            world.remove_block_entity(&pos);
        }
    }
    set(pos, &Block::AIR);

    let expected: Vec<_> = blocks
        .iter()
        .flat_map(|(block, _)| {
            [
                (block.name, PermissionLvl::Zero, false),
                (block.name, PermissionLvl::Two, true),
            ]
        })
        .collect();
    assert_eq!(placed, expected);
}

/// Vanilla `BlockItem.updateCustomBlockEntityTag` applies the item data of a type in
/// `BlockEntityTypes.OP_ONLY_CUSTOM_DATA` (here the mob spawner) only for a player who
/// `canUseGameMasterBlocks`, and the data of any other type (here the furnace) for every player.
#[test]
fn op_only_block_entity_data_needs_a_game_master() {
    let _serial = support::serial();
    let floor = spot(4);
    let pos = floor.up();
    set(floor, &Block::STONE);

    let place_with_data =
        |player: &Arc<Player>, block: &'static Block, item: &'static Item, id: &str, key: &str| {
            set(pos, &Block::AIR);
            let mut nbt = NbtCompound::new();
            nbt.put_string("id", id.to_owned());
            nbt.put_short(key, 123);
            player
                .inventory()
                .set_held_item(with_block_entity_data(item, nbt));
            assert!(place_on_top(player, block, floor));
            let value = saved_data(pos).get_short(key);
            support::world().remove_block_entity(&pos);
            set(pos, &Block::AIR);
            value
        };
    let spawner = |player: &Arc<Player>| {
        place_with_data(
            player,
            &Block::SPAWNER,
            &Item::SPAWNER,
            "minecraft:mob_spawner",
            "SpawnCount",
        )
    };

    let level_0 = creative("gm_data_level_0", PermissionLvl::Zero);
    let spawner_by_level_0 = spawner(&level_0);
    let furnace_by_level_0 = place_with_data(
        &level_0,
        &Block::FURNACE,
        &Item::FURNACE,
        "minecraft:furnace",
        "cooking_total_time",
    );
    let level_2 = creative("gm_data_level_2", PermissionLvl::Two);
    let spawner_by_level_2 = spawner(&level_2);

    assert_ne!(spawner_by_level_0, Some(123));
    assert_eq!(furnace_by_level_0, Some(123));
    assert_eq!(spawner_by_level_2, Some(123));
}

/// Vanilla `ServerPlayerGameMode.destroyBlock` keeps a `GameMasterBlock` for a player who fails
/// `canUseGameMasterBlocks`.
#[test]
fn only_a_game_master_breaks_a_game_master_block() {
    let _serial = support::serial();
    let world = support::world();
    let pos = spot(5);
    let player = creative("gm_breaker", PermissionLvl::Zero);
    player.inventory().set_held_item(ItemStack::EMPTY.clone());

    let break_with = |permission| {
        player.permission_lvl.store(permission);
        set(pos, &Block::COMMAND_BLOCK);
        let broken = player.break_block(&world, &pos);
        let left = world.get_block(&pos);
        world.remove_block_entity(&pos);
        set(pos, &Block::AIR);
        (broken, left.name)
    };
    let by_level_0 = break_with(PermissionLvl::Zero);
    let by_level_2 = break_with(PermissionLvl::Two);

    assert_eq!(by_level_0, (false, Block::COMMAND_BLOCK.name));
    assert_eq!(by_level_2, (true, Block::AIR.name));
}

/// Vanilla `CommandBlockEntity.loadAdditional` calls `setAutomatic`, which schedules the tick of
/// a command block placed with `auto`, so the command runs with no redstone signal.
#[test]
fn a_command_block_placed_with_auto_runs_its_command() {
    let _serial = support::serial();
    let world = support::world();
    let player = creative("gm_cmd_auto", PermissionLvl::Two);
    let floor = spot(6);
    let pos = floor.up();
    let target = pos.up().up();
    set(floor, &Block::STONE);

    let place_with_auto = |auto| {
        set(pos, &Block::AIR);
        set(target, &Block::AIR);
        let mut nbt = gold_command(target);
        nbt.put_bool("auto", auto);
        player
            .inventory()
            .set_held_item(with_block_entity_data(&Item::COMMAND_BLOCK, nbt));
        assert!(place_on_top(&player, &Block::COMMAND_BLOCK, floor));
        let ran = run_scheduled_command(pos, target);
        world.remove_block_entity(&pos);
        ran
    };
    let without_auto = place_with_auto(false);
    let with_auto = place_with_auto(true);
    set(pos, &Block::AIR);
    set(target, &Block::AIR);

    assert!(!without_auto);
    assert!(with_auto);
}

/// Vanilla `StructureBlockEntity.loadAdditional` calls `updateBlockState`, which copies the
/// loaded mode to the block state.
#[test]
fn a_structure_block_placed_with_a_mode_shows_it() {
    let _serial = support::serial();
    let world = support::world();
    let player = creative("gm_structure_mode", PermissionLvl::Two);
    let floor = spot(7);
    let pos = floor.up();
    set(floor, &Block::STONE);
    set(pos, &Block::AIR);
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", "minecraft:structure_block".to_owned());
    nbt.put_string("mode", "CORNER".to_owned());
    player
        .inventory()
        .set_held_item(with_block_entity_data(&Item::STRUCTURE_BLOCK, nbt));

    assert!(place_on_top(&player, &Block::STRUCTURE_BLOCK, floor));
    let state = StructureBlockLikeProperties::from_state_id(world.get_block_state_id(&pos));
    let saved = saved_data(pos);
    world.remove_block_entity(&pos);
    set(pos, &Block::AIR);

    assert_eq!(saved.get_string("mode"), Some("CORNER"));
    assert_eq!(state.mode, StructureblockMode::Corner);
}

/// Vanilla `LecternBlock.getStateForPlacement` sets `has_book` when a player who
/// `canUseGameMasterBlocks` places a lectern whose item data has `Book`. A lectern is an op-only
/// block entity type, so the lectern of any other player gets no book.
#[test]
fn a_lectern_placed_with_a_book_has_it_for_a_game_master() {
    let _serial = support::serial();
    let world = support::world();
    let player = creative("gm_lectern", PermissionLvl::Two);
    let floor = spot(8);
    let pos = floor.up();
    set(floor, &Block::STONE);

    let place_as = |permission, id: Option<&str>, with_book: bool| {
        set(pos, &Block::AIR);
        player.permission_lvl.store(permission);
        let mut nbt = NbtCompound::new();
        if let Some(id) = id {
            nbt.put_string("id", id.to_owned());
        }
        if with_book {
            let book = ItemStack::new(1, &Item::WRITTEN_BOOK);
            nbt.put_compound("Book", book.to_nbt().unwrap());
        } else {
            nbt.put_int("Page", 0);
        }
        player
            .inventory()
            .set_held_item(with_block_entity_data(&Item::LECTERN, nbt));
        assert!(place_on_top(&player, &Block::LECTERN, floor));
        let state = LecternLikeProperties::from_state_id(world.get_block_state_id(&pos));
        let book_saved = saved_data(pos).get_compound("Book").is_some();
        world.remove_block_entity(&pos);
        (state.has_book, book_saved)
    };
    let lectern = Some("minecraft:lectern");
    let by_level_2 = place_as(PermissionLvl::Two, lectern, true);
    let by_level_0 = place_as(PermissionLvl::Zero, lectern, true);
    let without_book = place_as(PermissionLvl::Two, lectern, false);
    let without_type = place_as(PermissionLvl::Two, None, true);
    set(pos, &Block::AIR);

    assert_eq!(by_level_2, (true, true));
    assert_eq!(by_level_0, (false, false));
    assert_eq!(without_book, (false, false));
    assert_eq!(without_type, (false, false));
}

/// Vanilla `BlockItem.updateCustomBlockEntityTag` loads the item data only when its type is the
/// type of the placed block entity, and `TypedEntityData` has no form without a type.
#[test]
fn block_entity_data_needs_the_type_of_the_placed_block() {
    let _serial = support::serial();
    let world = support::world();
    let player = creative("gm_untyped_data", PermissionLvl::Two);
    let floor = spot(9);
    let pos = floor.up();
    set(floor, &Block::STONE);

    let cooking_time_with = |id: Option<&str>| {
        set(pos, &Block::AIR);
        let mut nbt = NbtCompound::new();
        if let Some(id) = id {
            nbt.put_string("id", id.to_owned());
        }
        nbt.put_short("cooking_total_time", 123);
        player
            .inventory()
            .set_held_item(with_block_entity_data(&Item::FURNACE, nbt));
        assert!(place_on_top(&player, &Block::FURNACE, floor));
        let value = saved_data(pos).get_short("cooking_total_time");
        world.remove_block_entity(&pos);
        value
    };
    let same_type = cooking_time_with(Some("minecraft:furnace"));
    let other_type = cooking_time_with(Some("minecraft:smoker"));
    let no_type = cooking_time_with(None);
    set(pos, &Block::AIR);

    assert_eq!(same_type, Some(123));
    assert_ne!(other_type, Some(123));
    assert_ne!(no_type, Some(123));
}
