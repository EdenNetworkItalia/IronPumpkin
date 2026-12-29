//! The loot table of a container: vanilla `RandomizableContainer`. It stays in the save until the
//! first access, gives its loot once, and stays when no data pack has it.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{
    fs,
    marker::PhantomData,
    path::Path,
    sync::{
        Arc, Barrier, Mutex,
        atomic::{AtomicUsize, Ordering},
    },
    time::{Duration, Instant},
};

use pumpkin_core::{
    block::{
        calculate_comparator_output,
        entities::{
            BlockEntity, LootAccess, block_entity_from_nbt, crafter::CrafterBlockEntity,
            dispenser::DispenserBlockEntity, hopper::HopperBlockEntity,
        },
    },
    command::CommandSender,
    entity::{EntityBase, item::ItemEntity, player::Player, r#type::from_type},
    plugin::{
        BoxFuture, EventHandler, EventPriority, Payload, world::loot_generate::LootGenerateEvent,
    },
    server::Server,
};
use pumpkin_data::{
    Block, BlockDirection, BlockStateId,
    block_properties::{ChestLikeProperties, ChestType, HorizontalFacing},
    data_component_impl::{ContainerImpl, ContainerLootImpl, EquipmentSlot},
    entity::EntityType,
    item::Item,
    item_stack::ItemStack,
};
use pumpkin_inventory::Inventory;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::{codec::var_int::VarInt, java::server::play::SUseItemOn};
use pumpkin_util::{
    GameMode,
    math::{position::BlockPos, vector3::Vector3},
    permission::PermissionLvl,
};
use pumpkin_world::world::BlockFlags;

/// A table with one to two pools, so that its loot fits in the five slots of a hopper.
const TABLE: &str = "minecraft:chests/jungle_temple_dispenser";
/// A table of a data pack that is not there.
const UNKNOWN: &str = "gone_pack:chests/vault";
const SEED: i64 = 42;

/// The six types of the issue, and the chest that shares their code.
const TYPES: [(&str, &Block); 7] = [
    ("barrel", &Block::BARREL),
    ("dispenser", &Block::DISPENSER),
    ("dropper", &Block::DROPPER),
    ("hopper", &Block::HOPPER),
    ("shulker_box", &Block::SHULKER_BOX),
    ("crafter", &Block::CRAFTER),
    ("chest", &Block::CHEST),
];

/// The [`TYPES`] that a read unpacks. A crafter is not one, as in vanilla.
const READ_UNPACKS: [(&str, &Block); 6] = [
    ("barrel", &Block::BARREL),
    ("dispenser", &Block::DISPENSER),
    ("dropper", &Block::DROPPER),
    ("hopper", &Block::HOPPER),
    ("shulker_box", &Block::SHULKER_BOX),
    ("chest", &Block::CHEST),
];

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

/// Each test is its own process under nextest, and [`support::serial`] orders them otherwise.
fn on_loot(table: &'static str, handler: impl Fn(&mut LootGenerateEvent) + Send + Sync + 'static) {
    support::server()
        .plugin_manager
        .register_with::<LootGenerateEvent, _>(
            Arc::new(Blocking(
                move |event: &mut LootGenerateEvent| {
                    if event.loot_table == table {
                        handler(event);
                    }
                },
                PhantomData,
            )),
            EventPriority::Normal,
            true,
            false,
        );
}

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

fn saved(id: &str, pos: BlockPos, table: &str) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", format!("minecraft:{id}"));
    nbt.put_int("x", pos.0.x);
    nbt.put_int("y", pos.0.y);
    nbt.put_int("z", pos.0.z);
    nbt.put_string("LootTable", table.to_string());
    nbt.put_long("LootTableSeed", SEED);
    nbt
}

fn save(entity: &dyn BlockEntity) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    entity.write_internal(&mut nbt);
    nbt
}

fn item_count(nbt: &NbtCompound) -> usize {
    nbt.get_list("Items").map_or(0, <[NbtTag]>::len)
}

/// A live container with the saved loot table `table` at `pos`.
fn place(id: &str, block: &Block, pos: BlockPos, table: &str) -> Arc<dyn BlockEntity> {
    load_chunk(pos);
    let world = support::world();
    world.set_block_state(
        &pos.down(),
        Block::STONE.default_state.id,
        BlockFlags::empty(),
    );
    world.set_block_state(&pos, block.default_state.id, BlockFlags::empty());
    let entity = block_entity_from_nbt(&saved(id, pos, table)).unwrap();
    world.add_block_entity(entity.clone());
    entity
}

fn inventory(entity: &Arc<dyn BlockEntity>) -> Arc<dyn Inventory> {
    entity.clone().get_inventory().unwrap()
}

fn contents(inventory: &dyn Inventory) -> Vec<(u16, u8)> {
    (0..inventory.size())
        .map(|slot| {
            let stack = inventory.get_stack(slot);
            if stack.is_empty() {
                (0, 0)
            } else {
                (stack.item.id, stack.item_count)
            }
        })
        .collect()
}

fn total(inventory: &dyn Inventory) -> u32 {
    contents(inventory)
        .iter()
        .map(|(_, count)| u32::from(*count))
        .sum()
}

/// The number of items that one roll of [`TABLE`] with [`SEED`] gives in a container of the type.
fn one_roll(id: &str, block: &Block, pos: BlockPos) -> u32 {
    let twin = place(id, block, pos.add(0, 4, 0), TABLE);
    // A read leaves a crafter packed.
    twin.unpack_loot(LootAccess::Slot);
    let count = total(inventory(&twin).as_ref());
    assert!(count > 0, "{id}: the table gives nothing");
    count
}

/// The stacks of the items on the ground within three blocks of `pos`.
fn dropped(pos: BlockPos) -> Vec<ItemStack> {
    let center = pos.to_centered_f64();
    support::world()
        .entities
        .load()
        .iter()
        .filter(|entity| !entity.get_entity().is_removed())
        .filter(|entity| {
            entity
                .get_entity()
                .pos
                .load()
                .squared_distance_to_vec(&center)
                < 9.0
        })
        .filter_map(|entity| entity.cast_any().downcast_ref::<ItemEntity>())
        .map(|entity| entity.get_item_stack().lock().unwrap().clone())
        .collect()
}

fn count_of(stacks: &[ItemStack]) -> u32 {
    stacks.iter().map(|stack| u32::from(stack.item_count)).sum()
}

fn player_at(name: &str, pos: BlockPos) -> Arc<Player> {
    let player = support::player_with_writer(name);
    player.set_client_loaded(true);
    player.permission_lvl.store(PermissionLvl::Four);
    player
        .living_entity
        .entity
        .set_pos(pos.to_f64() + Vector3::new(1.5, 0.0, 0.5));
    player
}

fn use_block(player: &Arc<Player>, pos: BlockPos) {
    let packet = SUseItemOn {
        hand: VarInt(0),
        position: pos,
        face: VarInt(i32::from(BlockDirection::Up.to_index())),
        cursor_pos: Vector3::new(0.5, 1.0, 0.5),
        inside_block: false,
        is_against_world_border: false,
        sequence: VarInt(1),
    };
    let java = player.client.java().unwrap();
    let _ = java.handle_use_item_on(player, &packet, support::server());
}

fn command(command: &str) {
    let server = support::server();
    let source = CommandSender::Console.into_source(server).with_silent();
    server
        .command_dispatcher
        .load()
        .handle_command(&source, command);
}

/// The load of a chunk builds each block entity and saves it again: the table must come through,
/// with no access.
fn keeps_its_table(id: &str) {
    let _serial = support::serial();
    let pos = BlockPos::new(8_000, 150, 0);
    load_chunk(pos);
    let world = support::world();
    world.add_block_entity_nbt(pos, &saved(id, pos, TABLE));
    let entity = world.get_block_entity(&pos).unwrap();
    let again = block_entity_from_nbt(&save(entity.as_ref())).unwrap();

    let nbt = save(again.as_ref());
    assert_eq!(nbt.get_string("LootTable"), Some(TABLE), "{id}");
    assert_eq!(nbt.get_long("LootTableSeed"), Some(SEED), "{id}");
    assert_eq!(item_count(&nbt), 0, "{id}");
}

#[test]
fn a_barrel_keeps_its_loot_table() {
    keeps_its_table("barrel");
}

#[test]
fn a_dispenser_keeps_its_loot_table() {
    keeps_its_table("dispenser");
}

#[test]
fn a_dropper_keeps_its_loot_table() {
    keeps_its_table("dropper");
}

#[test]
fn a_hopper_keeps_its_loot_table() {
    keeps_its_table("hopper");
}

#[test]
fn a_shulker_box_keeps_its_loot_table() {
    keeps_its_table("shulker_box");
}

#[test]
fn a_crafter_keeps_its_loot_table() {
    keeps_its_table("crafter");
}

/// `RandomizableContainerBlockEntity.getItem` unpacks, once, with the seed.
#[test]
fn the_first_slot_access_gives_the_loot_once() {
    let _serial = support::serial();
    for (index, (id, block)) in (0..).zip(READ_UNPACKS) {
        let pos = BlockPos::new(8_100 + index * 16, 150, 0);
        let expected = one_roll(id, block, pos);
        let entity = place(id, block, pos, TABLE);
        // `HopperBlockEntity.getContainerAt`, the view of a hopper.
        let seen = HopperBlockEntity::get_container_at(&support::world(), &pos).unwrap();
        let hopper = HopperBlockEntity::new(pos.down());

        assert!(entity.has_loot_table(), "{id}: unpacked with no access");
        let first = contents(seen.as_ref());
        assert!(!entity.has_loot_table(), "{id}");
        assert_eq!(total(seen.as_ref()), expected, "{id}");
        assert_eq!(contents(seen.as_ref()), first, "{id}: a second roll");
        assert!(save(entity.as_ref()).get("LootTable").is_none(), "{id}");

        assert!(HopperBlockEntity::try_take_from_source(&hopper, seen.as_ref()).is_ok());
        assert_eq!(total(seen.as_ref()) + total(&hopper), expected, "{id}");
    }
}

/// The same seed gives the same items in the same slots.
#[test]
fn the_seed_sets_the_slots() {
    let _serial = support::serial();
    let [first, second] = [0, 16].map(|x| {
        let entity = place(
            "barrel",
            &Block::BARREL,
            BlockPos::new(8_300 + x, 150, 0),
            TABLE,
        );
        contents(inventory(&entity).as_ref())
    });
    assert_eq!(first, second);
}

/// `HopperBlockEntity.suckInItems` reaches the loot through `getItem`.
#[test]
fn a_hopper_that_pulls_first_unpacks() {
    let _serial = support::serial();
    for (index, (id, block)) in (0..).zip(READ_UNPACKS) {
        let pos = BlockPos::new(8_400 + index * 16, 150, 0);
        let expected = one_roll(id, block, pos);
        let entity = place(id, block, pos, TABLE);
        let hopper = HopperBlockEntity::new(pos.down());

        let source = inventory(&entity);
        assert_eq!(
            HopperBlockEntity::try_take_from_source(&hopper, source.as_ref()).ok(),
            Some(true),
            "{id}"
        );
        assert_eq!(total(source.as_ref()) + total(&hopper), expected, "{id}");
    }
}

/// `HopperBlockEntity.tryMoveInItem` reads the slot first, so an insert goes beside the loot.
#[test]
fn an_insert_unpacks_first_and_keeps_both() {
    let _serial = support::serial();
    for (index, (id, block)) in (0..).zip(TYPES) {
        let pos = BlockPos::new(8_600 + index * 16, 150, 0);
        let expected = one_roll(id, block, pos);
        let entity = place(id, block, pos, TABLE);
        let target = inventory(&entity);

        let rest = HopperBlockEntity::add_item(
            None,
            target.as_ref(),
            ItemStack::new(1, &Item::DIAMOND),
            Some(BlockDirection::Up),
        );
        assert!(rest.is_empty(), "{id}");
        assert!(!entity.has_loot_table(), "{id}");
        assert_eq!(total(target.as_ref()), expected + 1, "{id}");
    }
}

/// `AbstractContainerMenu.getRedstoneSignalFromContainer`.
#[test]
fn a_comparator_unpacks() {
    let _serial = support::serial();
    for (index, (id, block)) in (0..).zip(READ_UNPACKS) {
        let pos = BlockPos::new(8_800 + index * 16, 150, 0);
        let entity = place(id, block, pos, TABLE);
        let signal = calculate_comparator_output(inventory(&entity).as_ref());
        assert!(signal > 0, "{id}");
        assert!(!entity.has_loot_table(), "{id}");
    }
}

/// `DispenserBlockEntity.getRandomSlot`.
#[test]
fn an_activation_of_a_dispenser_unpacks() {
    let _serial = support::serial();
    let pos = BlockPos::new(9_000, 150, 0);
    let entity = place("dispenser", &Block::DISPENSER, pos, TABLE);
    let dispenser = entity
        .as_any()
        .downcast_ref::<DispenserBlockEntity>()
        .unwrap();

    assert!(dispenser.get_random_slot().is_some());
    assert!(!entity.has_loot_table());
}

/// `BaseContainerBlockEntity.clearContent` empties the slots and leaves the table.
#[test]
fn a_clear_does_not_unpack() {
    let _serial = support::serial();
    let pos = BlockPos::new(9_050, 150, 0);
    let entity = place("barrel", &Block::BARREL, pos, TABLE);
    command(&format!(
        "data get block {} {} {}",
        pos.0.x, pos.0.y, pos.0.z
    ));
    pumpkin_inventory::Clearable::clear(
        entity
            .as_any()
            .downcast_ref::<pumpkin_core::block::entities::barrel::BarrelBlockEntity>()
            .unwrap(),
    );
    assert_eq!(save(entity.as_ref()).get_string("LootTable"), Some(TABLE));
}

/// `/item` and `/loot` write through `Container.setItem`, which unpacks first.
#[test]
fn item_and_loot_commands_unpack_first() {
    let _serial = support::serial();
    let pos = BlockPos::new(9_100, 150, 0);
    let at = format!("{} {} {}", pos.0.x, pos.0.y, pos.0.z);
    let expected = one_roll("barrel", &Block::BARREL, pos);

    let entity = place("barrel", &Block::BARREL, pos, TABLE);
    command(&format!("item replace block {at} container.0 with diamond"));
    assert!(!entity.has_loot_table());
    let barrel = inventory(&entity);
    assert_eq!(barrel.get_stack(0).item.id, Item::DIAMOND.id);

    let entity = place("barrel", &Block::BARREL, pos, TABLE);
    command(&format!(
        "loot insert {at} loot minecraft:blocks/cobblestone"
    ));
    assert!(!entity.has_loot_table());
    assert_eq!(total(inventory(&entity).as_ref()), expected + 1);
}

/// `RandomizableContainerBlockEntity.createMenu`, and `canOpen` for a spectator.
#[test]
fn a_player_unpacks_on_open_and_a_spectator_does_not() {
    let _serial = support::serial();
    for (index, (id, block)) in (0..).zip(TYPES) {
        let pos = BlockPos::new(9_200 + index * 16, 150, 0);
        let entity = place(id, block, pos, TABLE);
        let spectator = player_at("Watcher", pos);
        spectator.gamemode.store(GameMode::Spectator);
        use_block(&spectator, pos);
        assert!(entity.has_loot_table(), "{id}: a spectator unpacked");

        let player = player_at("Opener", pos);
        use_block(&player, pos);
        assert!(!entity.has_loot_table(), "{id}");
        assert!(total(inventory(&entity).as_ref()) > 0, "{id}");
    }
}

/// `BlockEntity.preRemoveSideEffects` drops the content through `getItem`.
#[test]
fn a_break_drops_the_loot_once() {
    let _serial = support::serial();
    for (index, (id, block)) in (0..).zip(TYPES) {
        if id == "shulker_box" {
            continue;
        }
        for by_player in [true, false] {
            let pos = BlockPos::new(9_400 + index * 16, 150, i32::from(by_player) * 16);
            let expected = one_roll(id, block, pos);
            let entity = place(id, block, pos, TABLE);
            let held = inventory(&entity);
            let world = support::world();
            if by_player {
                assert!(player_at("Breaker", pos).break_block(&world, &pos));
            } else {
                world.destroy_block(&pos, true, None);
            }

            let stacks = dropped(pos);
            let block_item = stacks
                .iter()
                .filter(|stack| Block::from_item_id(stack.item.id) == Some(block))
                .map(|stack| u32::from(stack.item_count))
                .sum::<u32>();
            assert_eq!(
                count_of(&stacks) - block_item,
                expected,
                "{id}, by player: {by_player}"
            );
            // A hopper or a screen that still holds the entity finds nothing.
            assert_eq!(total(held.as_ref()), 0, "{id}");
        }
    }
}

/// `ShulkerBoxBlock.playerWillDestroy` unpacks, so the item of a mined box has the content.
#[test]
fn a_shulker_box_that_a_player_mines_takes_its_loot_along() {
    let _serial = support::serial();
    let pos = BlockPos::new(9_600, 150, 0);
    let expected = one_roll("shulker_box", &Block::SHULKER_BOX, pos);
    let entity = place("shulker_box", &Block::SHULKER_BOX, pos, TABLE);
    let held = inventory(&entity);
    assert!(player_at("Miner", pos).break_block(&support::world(), &pos));

    let stacks = dropped(pos);
    assert_eq!(stacks.len(), 1);
    assert!(
        stacks[0]
            .get_data_component::<ContainerLootImpl>()
            .is_none()
    );
    let inside = stacks[0].get_data_component::<ContainerImpl>().unwrap();
    let inside: u32 = inside
        .items
        .iter()
        .map(|(_, stack)| u32::from(stack.item_count))
        .sum();
    assert_eq!(inside, expected);
    assert_eq!(total(held.as_ref()), 0);
}

/// Without a player the item keeps `minecraft:container_loot`, and a placed box has the table.
#[test]
fn a_shulker_box_that_breaks_alone_keeps_its_table_in_the_item() {
    let _serial = support::serial();
    let pos = BlockPos::new(9_650, 150, 0);
    let entity = place("shulker_box", &Block::SHULKER_BOX, pos, TABLE);
    let held = inventory(&entity);
    support::world().destroy_block(&pos, true, None);

    let stacks = dropped(pos);
    assert_eq!(stacks.len(), 1);
    let loot = stacks[0].get_data_component::<ContainerLootImpl>().unwrap();
    assert_eq!((loot.loot_table.as_str(), loot.seed), (TABLE, SEED));
    assert_eq!(total(held.as_ref()), 0);

    let placed = block_entity_from_nbt(&{
        let mut nbt = NbtCompound::new();
        nbt.put_string("id", "minecraft:shulker_box".to_string());
        nbt.put_int("x", pos.0.x);
        nbt.put_int("y", pos.0.y);
        nbt.put_int("z", pos.0.z);
        nbt
    })
    .unwrap();
    placed.apply_item_components(&stacks[0]);
    assert_eq!(save(placed.as_ref()).get_long("LootTableSeed"), Some(SEED));
    assert_eq!(placed.loot_table_key().as_deref(), Some(TABLE));
}

/// The fail-safe rule: a table of an absent data pack stays, and gives its loot when the pack
/// returns. The container stays usable.
#[test]
fn a_table_of_an_absent_data_pack_stays() {
    let _serial = support::serial();
    for (index, (id, block)) in (0..).zip(TYPES) {
        let pos = BlockPos::new(9_800 + index * 16, 150, 0);
        let entity = place(id, block, pos, UNKNOWN);
        let held = inventory(&entity);
        assert_eq!(total(held.as_ref()), 0, "{id}");
        assert_eq!(entity.loot_table_key().as_deref(), Some(UNKNOWN), "{id}");

        held.set_stack(0, ItemStack::new(3, &Item::DIAMOND));
        let again = block_entity_from_nbt(&save(entity.as_ref())).unwrap();
        let nbt = save(again.as_ref());
        assert_eq!(nbt.get_string("LootTable"), Some(UNKNOWN), "{id}");
        assert_eq!(nbt.get_long("LootTableSeed"), Some(SEED), "{id}");
        assert_eq!(total(inventory(&again).as_ref()), 3, "{id}");

        use_block(&player_at("Opener", pos), pos);
        assert!(entity.has_loot_table(), "{id}");
    }
}

/// A box with an unknown table has a content, so a creative break drops it too.
#[test]
fn a_creative_break_keeps_a_box_with_an_unknown_table() {
    let _serial = support::serial();
    let pos = BlockPos::new(10_000, 150, 0);
    place("shulker_box", &Block::SHULKER_BOX, pos, UNKNOWN);
    let player = player_at("Builder", pos);
    player.gamemode.store(GameMode::Creative);
    assert!(player.break_block(&support::world(), &pos));

    let stacks = dropped(pos);
    assert_eq!(stacks.len(), 1);
    let loot = stacks[0].get_data_component::<ContainerLootImpl>().unwrap();
    assert_eq!(loot.loot_table, UNKNOWN);
}

/// Two accesses that both roll: one roll lands.
#[test]
fn two_accesses_at_the_same_time_give_the_loot_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(10_100, 150, 0);
    let expected = one_roll("barrel", &Block::BARREL, pos);
    let entity = place("barrel", &Block::BARREL, pos, TABLE);
    let barrel = inventory(&entity);
    let both = Arc::new(Barrier::new(2));
    on_loot(TABLE, move |_| {
        both.wait();
    });

    std::thread::scope(|scope| {
        for _ in 0..2 {
            scope.spawn(|| barrel.get_stack(0));
        }
    });

    assert_eq!(total(barrel.as_ref()), expected);
}

/// A handler that reads the container which rolls, and one that fills it.
#[test]
fn a_loot_listener_can_read_and_fill_the_container() {
    let _serial = support::serial();
    let pos = BlockPos::new(10_150, 150, 0);
    let expected = one_roll("barrel", &Block::BARREL, pos);
    let entity = place("barrel", &Block::BARREL, pos, TABLE);
    let barrel = inventory(&entity);
    let seen = barrel.clone();
    on_loot(TABLE, move |_| {
        assert!(seen.is_empty());
        seen.set_stack(0, ItemStack::new(1, &Item::DIAMOND));
    });

    assert_eq!(total(barrel.as_ref()), expected + 1);
}

/// `setLootTable(null)` before the roll: a cancelled roll ends the table too.
#[test]
fn a_cancelled_roll_gives_nothing_and_ends_the_table() {
    let _serial = support::serial();
    let pos = BlockPos::new(10_200, 150, 0);
    let entity = place("barrel", &Block::BARREL, pos, TABLE);
    on_loot(TABLE, |event| event.cancelled = true);

    assert_eq!(total(inventory(&entity).as_ref()), 0);
    assert!(!entity.has_loot_table());
}

/// The block goes while the roll of its container runs: the loot drops once.
#[test]
fn a_listener_that_breaks_the_container_gets_one_loot() {
    let _serial = support::serial();
    let pos = BlockPos::new(10_250, 150, 0);
    let expected = one_roll("barrel", &Block::BARREL, pos);
    let entity = place("barrel", &Block::BARREL, pos, TABLE);
    let barrel = inventory(&entity);
    on_loot(TABLE, move |_| {
        support::world().destroy_block(&pos, false, None);
    });

    barrel.get_stack(0);

    assert_eq!(count_of(&dropped(pos)) + total(barrel.as_ref()), expected);
    assert_eq!(total(barrel.as_ref()), 0);
}

/// A hopper or a screen can hold the entity of a chunk that unloaded. The chunk is in the save
/// with the table, so the old entity must not roll.
#[test]
fn an_entity_that_left_the_world_does_not_roll() {
    let _serial = support::serial();
    let pos = BlockPos::new(10_300, 150, 0);
    let entity = place("barrel", &Block::BARREL, pos, TABLE);
    let barrel = inventory(&entity);
    support::world().remove_block_entity(&pos);

    assert_eq!(total(barrel.as_ref()), 0);
    assert!(entity.has_loot_table());
}

/// `/clone ... move` takes the table with the block: nothing drops where it was.
#[test]
fn a_moved_container_takes_its_table_along() {
    let _serial = support::serial();
    for (index, (id, block)) in (0..).zip(TYPES) {
        let from = BlockPos::new(10_400 + index * 16, 150, 0);
        let to = from.add(0, 4, 0);
        place(id, block, from, TABLE);
        command(&format!(
            "clone {0} {1} {2} {0} {1} {2} {3} {4} {5} replace move",
            from.0.x, from.0.y, from.0.z, to.0.x, to.0.y, to.0.z
        ));

        let moved = support::world().get_block_entity(&to).unwrap();
        assert_eq!(moved.loot_table_key().as_deref(), Some(TABLE), "{id}");
        assert!(dropped(from).is_empty(), "{id}");
    }
}

/// A live container with the loot table [`TABLE`] and a lock that a stick opens.
fn place_locked(id: &str, pos: BlockPos, state: BlockStateId) -> Arc<dyn BlockEntity> {
    load_chunk(pos);
    let world = support::world();
    world.set_block_state(&pos, state, BlockFlags::empty());
    let mut lock = NbtCompound::new();
    lock.put_string("items", "minecraft:stick".to_string());
    let mut nbt = saved(id, pos, TABLE);
    nbt.put_compound("lock", lock);
    let entity = block_entity_from_nbt(&nbt).unwrap();
    world.add_block_entity(entity.clone());
    entity
}

fn hold_key(player: &Arc<Player>) {
    let inventory = player.inventory();
    let slot = usize::from(inventory.get_selected_slot());
    inventory.set_stack(slot, ItemStack::new(1, &Item::STICK));
}

/// `RandomizableContainerBlockEntity.createMenu`: `canOpen` comes before the unpack.
#[test]
fn a_locked_container_stays_packed_without_the_key() {
    let _serial = support::serial();
    for (index, (id, block)) in (0..).zip(TYPES) {
        let pos = BlockPos::new(10_600 + index * 16, 150, 0);
        let entity = place_locked(id, pos, block.default_state.id);
        let player = player_at("Stranger", pos);
        use_block(&player, pos);
        assert!(entity.has_loot_table(), "{id}: unpacked without the key");

        hold_key(&player);
        use_block(&player, pos);
        assert!(!entity.has_loot_table(), "{id}: the key did not open it");
    }
}

/// `ChestBlock.getMenuProvider` of a double chest: `canOpen` of both halves, then both unpack.
#[test]
fn a_double_chest_with_one_locked_half_stays_packed() {
    let _serial = support::serial();
    let pos = BlockPos::new(10_800, 150, 0);
    let half = |chest_type| {
        let mut properties = ChestLikeProperties::default(&Block::CHEST);
        properties.facing = HorizontalFacing::North;
        properties.r#type = chest_type;
        properties.to_state_id(&Block::CHEST)
    };
    // The clicked half has no lock.
    load_chunk(pos);
    let world = support::world();
    world.set_block_state(&pos, half(ChestType::Left), BlockFlags::empty());
    let open = block_entity_from_nbt(&saved("chest", pos, TABLE)).unwrap();
    world.add_block_entity(open.clone());
    let locked = place_locked("chest", pos.add(1, 0, 0), half(ChestType::Right));

    let player = player_at("Stranger", pos);
    use_block(&player, pos);
    assert!(open.has_loot_table(), "the clicked half unpacked");
    assert!(locked.has_loot_table(), "the locked half unpacked");

    hold_key(&player);
    use_block(&player, pos);
    assert!(!open.has_loot_table());
    assert!(!locked.has_loot_table());
}

/// The fail-safe rule for `DecoratedPotBlockEntity`, a `RandomizableContainer` with one slot.
#[test]
fn a_decorated_pot_keeps_a_table_of_an_absent_data_pack() {
    let _serial = support::serial();
    let pos = BlockPos::new(10_900, 150, 0);
    let entity = place("decorated_pot", &Block::DECORATED_POT, pos, UNKNOWN);
    let held = inventory(&entity);
    assert!(held.get_stack(0).is_empty());
    assert_eq!(entity.loot_table_key().as_deref(), Some(UNKNOWN));

    held.set_stack(0, ItemStack::new(3, &Item::DIAMOND));
    let again = block_entity_from_nbt(&save(entity.as_ref())).unwrap();
    let nbt = save(again.as_ref());
    assert_eq!(nbt.get_string("LootTable"), Some(UNKNOWN));
    assert_eq!(nbt.get_long("LootTableSeed"), Some(SEED));
    assert_eq!(
        total(inventory(&again).as_ref()),
        3,
        "the item beside the table"
    );

    // The pot goes, and the item that was put in drops once.
    support::world().destroy_block(&pos, false, None);
    assert_eq!(count_of(&dropped(pos)), 3);
}

/// A table of a data pack that comes back.
const RETURNING: &str = "returning_pack:chests/vault";

/// Loads a data pack that has [`RETURNING`], as `/reload` does after the pack is back.
fn bring_the_pack_back() {
    let scratch = Path::new(env!("CARGO_TARGET_TMPDIR")).join("container_loot_tables");
    fs::create_dir_all(&scratch).unwrap();
    let folder = tempfile::tempdir_in(scratch).unwrap();
    let pack = folder.path().join("datapacks/returning");
    let tables = pack.join("data/returning_pack/loot_table/chests");
    fs::create_dir_all(&tables).unwrap();
    fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":""}}"#).unwrap();
    fs::write(
        tables.join("vault.json"),
        r#"{"type":"minecraft:chest","pools":[{"rolls":1,"entries":[{"type":"minecraft:item","name":"minecraft:diamond"}]}]}"#,
    )
    .unwrap();
    let server = support::server();
    server.datapack_manager.load_all(
        folder.path(),
        &["file/returning".to_string()],
        &server.recipe_manager,
    );
}

/// The next update of an open menu rolls a table that came back, and no handler runs under the
/// lock of the menu. A lookup that missed before the reload must not be remembered after it.
#[test]
fn a_table_that_returns_under_an_open_menu_rolls_with_the_menu_unlocked() {
    let _serial = support::serial();
    let pos = BlockPos::new(11_000, 150, 0);
    let entity = place("barrel", &Block::BARREL, pos, RETURNING);
    let player = player_at("Looker", pos);
    use_block(&player, pos);
    assert_eq!(player.open_container_pos.load(), Some(pos));
    assert!(entity.has_loot_table());
    let unlocked: Arc<Mutex<Vec<bool>>> = Arc::default();
    let (seen, viewer) = (unlocked.clone(), player.clone());
    on_loot(RETURNING, move |_| {
        let menu = viewer.current_screen_handler.lock().unwrap().clone();
        let is_free = menu.try_lock().is_ok();
        seen.lock().unwrap().push(is_free);
    });
    bring_the_pack_back();

    let menu = player.current_screen_handler.lock().unwrap().clone();
    menu.lock().unwrap().send_content_updates();
    assert!(entity.has_loot_table(), "rolled under the menu lock");

    player.sync_inventory_to_client();
    assert!(!entity.has_loot_table(), "the update did not unpack");
    assert_eq!(*unlocked.lock().unwrap(), [true]);
}

/// A live container with no table and no item.
fn place_empty(id: &str, block: &Block, pos: BlockPos) -> Arc<dyn BlockEntity> {
    load_chunk(pos);
    let world = support::world();
    world.set_block_state(&pos, block.default_state.id, BlockFlags::empty());
    let mut nbt = NbtCompound::new();
    nbt.put_string("id", format!("minecraft:{id}"));
    nbt.put_int("x", pos.0.x);
    nbt.put_int("y", pos.0.y);
    nbt.put_int("z", pos.0.z);
    let entity = block_entity_from_nbt(&nbt).unwrap();
    world.add_block_entity(entity.clone());
    entity
}

fn merge_table(pos: BlockPos, table: &str) {
    command(&format!(
        "data merge block {} {} {} {{LootTable:\"{table}\",LootTableSeed:{SEED}L}}",
        pos.0.x, pos.0.y, pos.0.z
    ));
}

fn saved_items(entity: &dyn BlockEntity) -> usize {
    let nbt = save(entity);
    item_count(&nbt) + usize::from(nbt.get_compound("item").is_some())
}

/// `loadAdditional` of a container reads no items beside a table that loads. Items beside a table
/// that no data pack has stay.
#[test]
fn a_merged_table_replaces_the_items_only_when_a_pack_has_it() {
    let _serial = support::serial();
    let types = TYPES.into_iter().chain([
        ("trapped_chest", &Block::TRAPPED_CHEST),
        ("decorated_pot", &Block::DECORATED_POT),
    ]);
    for (index, (id, block)) in (0..).zip(types) {
        for (z, table, kept) in [(0, TABLE, 0), (16, UNKNOWN, 1)] {
            let pos = BlockPos::new(11_100 + index * 16, 150, z);
            let entity = place_empty(id, block, pos);
            inventory(&entity).set_stack(0, ItemStack::new(1, &Item::DIAMOND));

            merge_table(pos, table);

            let merged = support::world().get_block_entity(&pos).unwrap();
            assert_eq!(merged.loot_table_key().as_deref(), Some(table), "{id}");
            assert_eq!(saved_items(merged.as_ref()), kept, "{id} {table}");
        }
    }
}

/// Items that are beside a table already came there while no pack had it: an edit of another
/// field keeps them.
#[test]
fn an_edit_of_a_packed_container_keeps_the_items_beside_its_table() {
    let _serial = support::serial();
    let pos = BlockPos::new(11_300, 150, 0);
    let entity = place_empty("chest", &Block::CHEST, pos);
    inventory(&entity).set_stack(0, ItemStack::new(1, &Item::DIAMOND));
    let mut nbt = save(entity.as_ref());
    nbt.put_string("LootTable", TABLE.to_string());
    support::world().add_block_entity(block_entity_from_nbt(&nbt).unwrap());

    command(&format!(
        "data merge block {} {} {} {{CustomName:\"Kept\"}}",
        pos.0.x, pos.0.y, pos.0.z
    ));

    let merged = support::world().get_block_entity(&pos).unwrap();
    assert_eq!(saved_items(merged.as_ref()), 1);
}

/// `CrafterBlockEntity` overrides `getItem` and `isEmpty` with a read of its list: a comparator, a
/// hopper and `canPlaceItem` leave it packed. `setItem` and `removeItem` unpack.
#[test]
fn a_read_leaves_a_crafter_packed() {
    let _serial = support::serial();
    let pos = BlockPos::new(11_400, 150, 0);
    let entity = place("crafter", &Block::CRAFTER, pos, TABLE);
    let crafter = entity
        .as_any()
        .downcast_ref::<CrafterBlockEntity>()
        .unwrap();
    let hopper = HopperBlockEntity::new(pos.down());

    assert_eq!(crafter.get_redstone_signal(), 0);
    assert!(crafter.is_empty());
    assert!(crafter.get_stack(0).is_empty());
    assert!(crafter.is_valid_slot_for(0, &ItemStack::new(1, &Item::DIAMOND)));
    let _ = HopperBlockEntity::try_take_from_source(&hopper, inventory(&entity).as_ref());
    assert_eq!(total(&hopper), 0);
    assert!(entity.has_loot_table());

    let _ = crafter.remove_stack(0);
    assert!(!entity.has_loot_table(), "removeItem unpacks");
}

/// `ServerPlayer.openMenu` closes the old menu before `createMenu` unpacks.
#[test]
fn the_old_menu_closes_before_the_next_container_unpacks() {
    let _serial = support::serial();
    let pos = BlockPos::new(11_500, 150, 0);
    let first = pos.add(0, 0, 2);
    place_empty("barrel", &Block::BARREL, first);
    let entity = place("barrel", &Block::BARREL, pos, TABLE);
    let player = player_at("Visitor", pos);
    use_block(&player, first);
    assert_eq!(player.open_container_pos.load(), Some(first));
    let open: Arc<Mutex<Vec<Option<BlockPos>>>> = Arc::default();
    let (seen, viewer) = (open.clone(), player.clone());
    on_loot(TABLE, move |_| {
        seen.lock().unwrap().push(viewer.open_container_pos.load());
    });

    use_block(&player, pos);

    assert!(!entity.has_loot_table());
    assert_eq!(*open.lock().unwrap(), [None]);
}

/// `ShulkerBoxBlock.playerWillDestroy` asks `isEmpty` after the unpack: a creative player gets no
/// box from a roll that gives nothing.
#[test]
fn a_creative_break_drops_no_box_that_rolls_empty() {
    let _serial = support::serial();
    let pos = BlockPos::new(11_600, 150, 0);
    place("shulker_box", &Block::SHULKER_BOX, pos, TABLE);
    on_loot(TABLE, |event| event.cancelled = true);
    let player = player_at("Sculptor", pos);
    player.gamemode.store(GameMode::Creative);

    assert!(player.break_block(&support::world(), &pos));

    assert!(dropped(pos).is_empty());
}

/// `minecraft:empty` is `LootTable.EMPTY`: the roll gives nothing and ends the table.
#[test]
fn the_empty_table_ends_with_no_loot() {
    let _serial = support::serial();
    let pos = BlockPos::new(11_700, 150, 0);
    let entity = place("chest", &Block::CHEST, pos, "minecraft:empty");

    assert_eq!(total(inventory(&entity).as_ref()), 0);
    assert!(!entity.has_loot_table());
}

/// A copper golem that stands east of `pos`, on a stone floor around it.
fn golem_beside(pos: BlockPos) -> Arc<dyn EntityBase> {
    load_chunk(pos);
    let world = support::world();
    for x in -3..=6 {
        for z in -3..=3 {
            world.set_block_state(
                &pos.add(x, -1, z),
                Block::STONE.default_state.id,
                BlockFlags::empty(),
            );
        }
    }
    let golem = from_type(
        &EntityType::COPPER_GOLEM,
        pos.to_f64() + Vector3::new(1.5, 0.0, 0.5),
        &world,
        uuid::Uuid::new_v4(),
    );
    world.spawn_entity(golem.clone());
    golem
}

/// Ticks the golem until it holds an item, and returns that stack.
fn tick_until_it_carries(golem: &Arc<dyn EntityBase>) -> ItemStack {
    let server = support::server();
    let held = (0..3_000).find_map(|_| {
        golem.tick(golem.as_ref(), server);
        let held = golem
            .get_living_entity()
            .unwrap()
            .entity_equipment
            .lock()
            .unwrap()
            .get(&EquipmentSlot::MAIN_HAND);
        (!held.is_empty()).then_some(held)
    });
    golem.get_entity().remove();
    assert!(held.is_some(), "the golem took nothing");
    held.unwrap()
}

/// `TransportItemsBetweenContainers` reads its target inside the brain tick: the roll, with its
/// event, comes first and outside the brain lock.
#[test]
fn a_copper_golem_takes_the_loot_of_a_packed_copper_chest_once() {
    let _serial = support::serial();
    let pos = BlockPos::new(12_000, 150, 0);
    let expected = one_roll("chest", &Block::COPPER_CHEST, pos.add(0, 0, 200));
    let golem = golem_beside(pos);
    let chest = place("chest", &Block::COPPER_CHEST, pos, TABLE);
    let rolls = Arc::new(AtomicUsize::new(0));
    let counted = rolls.clone();
    on_loot(TABLE, move |_| {
        counted.fetch_add(1, Ordering::Relaxed);
    });

    let carried = tick_until_it_carries(&golem);

    assert!(!chest.has_loot_table());
    assert_eq!(rolls.load(Ordering::Relaxed), 1);
    let left = total(inventory(&chest).as_ref());
    assert_eq!(u32::from(carried.item_count) + left, expected);
}

/// A table that no data pack has stays packed. The golem reads the chest as it is, and goes on to
/// the next one.
#[test]
fn a_copper_golem_goes_on_from_a_chest_with_an_unknown_table() {
    let _serial = support::serial();
    let pos = BlockPos::new(12_200, 150, 0);
    let golem = golem_beside(pos);
    let packed = place("chest", &Block::COPPER_CHEST, pos, UNKNOWN);
    let next = place_empty("chest", &Block::COPPER_CHEST, pos.add(4, 0, 0));
    inventory(&next).set_stack(0, ItemStack::new(1, &Item::DIAMOND));

    let carried = tick_until_it_carries(&golem);

    assert_eq!(carried.item.id, Item::DIAMOND.id);
    assert_eq!(save(packed.as_ref()).get_string("LootTable"), Some(UNKNOWN));
}
