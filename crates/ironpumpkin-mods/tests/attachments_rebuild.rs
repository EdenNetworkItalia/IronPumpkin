//! A block entity that Pumpkin builds again keeps, copies or drops its attachments as `NeoForge`
//! does on the same path (`BlockEntity#saveAdditional` and `loadAdditional`), the kept entries
//! included (issue #282). One test per path.
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

use std::{
    sync::{Arc, OnceLock},
    time::Duration,
};

use ironpumpkin_mods::{
    ModInit, NativeMod,
    attachments::{
        self, ATTACHMENTS_NBT_KEY, AttachmentAccess, AttachmentType, AttachmentTypeBuilder,
        NbtSerializer,
    },
    pumpkin_core::{
        block::entities::{
            block_entity_from_nbt,
            structure_block::{
                StructurePlacementSettings, load_or_cache_structure_template,
                place_structure_template_in_world, save_structure_from_world,
            },
        },
        command::CommandSender,
        entity::{EntityBase, r#type::load_static_entity_from_nbt},
        plugin::startup::STARTUP_HOOK,
        world::World,
    },
    pumpkin_data::{Block, data_component_impl::BlockEntityDataImpl, item::Item},
    pumpkin_util::{
        GameMode,
        math::{position::BlockPos, vector2::Vector2, vector3::Vector3},
        permission::PermissionLvl,
    },
    pumpkin_world::{generation::structure::template::BlockPlacer, world::BlockFlags},
    register_mod,
};
use pumpkin_inventory::Inventory;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_protocol::{
    codec::var_int::VarInt,
    java::server::play::{SPickItemFromBlock, SUseItemOn},
};

static MANA: OnceLock<AttachmentType<i32>> = OnceLock::new();

fn mana() -> AttachmentType<i32> {
    *MANA.get().unwrap()
}

struct RebuildMod;

impl NativeMod for RebuildMod {
    fn id(&self) -> &'static str {
        "rebuildtest"
    }

    fn display_name(&self) -> &'static str {
        "Rebuild Test"
    }

    fn version(&self) -> &'static str {
        "1.0.0"
    }

    fn init(&self, cx: &mut ModInit) {
        let mana = cx
            .register_attachment_type(
                "rebuildtest:mana",
                AttachmentTypeBuilder::new(|| 0).serialize(NbtSerializer::new(
                    |nbt: &NbtCompound| nbt.get_int("mana").ok_or_else(|| "no mana".to_owned()),
                    |mana: &i32, nbt: &mut NbtCompound| nbt.put_int("mana", *mana),
                )),
            )
            .unwrap();
        MANA.set(mana).unwrap();
    }
}

register_mod!(RebuildMod);

fn started() -> Arc<World> {
    let _ = STARTUP_HOOK.set(ironpumpkin_mods::init_mods);
    support::world()
}

fn load(world: &World, chunk: Vector2<i32>) {
    {
        let mut loading = world.level.chunk_loading.lock().unwrap();
        loading.add_force_ticket(chunk);
        loading.send_change();
    };
    let deadline = std::time::Instant::now() + support::SLOW_RUNNER;
    while !world.level.is_chunk_loaded(&chunk) {
        assert!(
            std::time::Instant::now() < deadline,
            "the chunk did not load"
        );
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn compound(key: &str, value: impl Into<NbtTag>) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    nbt.put(key, value);
    nbt
}

fn saved_mana(value: i32) -> NbtCompound {
    compound("mana", NbtTag::Int(value))
}

/// A readable mana and an entry of a mod that is gone.
fn entries(value: i32) -> NbtCompound {
    let mut entries = compound("rebuildtest:mana", NbtTag::Compound(saved_mana(value)));
    entries.put_int("gonemod:count", value);
    entries
}

/// The pending NBT of the block entity at `pos` without its attachments.
fn saved_without_attachments(world: &World, pos: BlockPos) -> NbtCompound {
    let mut nbt = world
        .level
        .read_chunk_sync(&pos.chunk_position(), |chunk| {
            chunk
                .pending_block_entities
                .lock()
                .unwrap()
                .get(&pos)
                .cloned()
        })
        .flatten()
        .unwrap();
    nbt.child_tags.remove(ATTACHMENTS_NBT_KEY);
    nbt
}

/// The NBT that the live block entity at `pos` saves into the chunk data. No `world.save()`: it
/// also saves chunks later, in the background, and a change during that save can be lost or
/// written over.
fn saved(world: &World, pos: BlockPos) -> NbtCompound {
    if let Some(live) = world.get_live_block_entity(&pos) {
        world.update_block_entity(&live);
    }
    world
        .level
        .read_chunk_sync(&pos.chunk_position(), |chunk| {
            chunk
                .pending_block_entities
                .lock()
                .unwrap()
                .get(&pos)
                .cloned()
        })
        .flatten()
        .unwrap()
}

fn saved_attachments(world: &Arc<World>, pos: BlockPos) -> Option<NbtCompound> {
    saved(world, pos).get_compound(ATTACHMENTS_NBT_KEY).cloned()
}

/// A block of `block` at `pos` whose block entity reads `attachments`.
fn holder(world: &Arc<World>, pos: BlockPos, block: &Block, attachments: NbtCompound) {
    load(world, pos.chunk_position());
    world.set_block_state(&pos, block.default_state.id, BlockFlags::empty());
    // No `world.save()` here: it also saves chunks later, in the background, and that save
    // would write the live block entity over the injected data.
    let mut nbt = saved_without_attachments(world, pos);
    nbt.put_compound(ATTACHMENTS_NBT_KEY, attachments);
    world
        .block_entities
        .get_mut(&pos.chunk_position())
        .unwrap()
        .remove(&pos);
    world.add_block_entity_nbt(pos, &nbt);
    world.get_block_entity(&pos).unwrap();
}

fn mana_of(world: &World, pos: BlockPos) -> Option<i32> {
    let block_entity = world.get_block_entity(&pos).unwrap();
    attachments::block_entity(world, &block_entity).get_existing_data(mana())
}

fn run(command: &str) {
    let server = support::server();
    let source = CommandSender::Console.into_source(server).with_silent();
    server
        .command_dispatcher
        .load()
        .handle_command(&source, command);
}

fn at(pos: BlockPos) -> String {
    format!("{} {} {}", pos.0.x, pos.0.y, pos.0.z)
}

/// A block entity that is built over a sleeping one, without a wake of it first.
#[test]
fn a_block_entity_built_over_a_sleeping_one_takes_its_attachments() {
    let world = started();
    let pos = BlockPos(Vector3::new(600, 70, 600));
    holder(&world, pos, &Block::CHEST, entries(7));
    let nbt = saved_without_attachments(&world, pos);
    world
        .block_entities
        .get_mut(&pos.chunk_position())
        .unwrap()
        .remove(&pos);
    let rebuilt = block_entity_from_nbt(&nbt).unwrap();
    world.add_block_entity(rebuilt);
    assert_eq!(saved_attachments(&world, pos), Some(entries(7)));
}

/// `BlockDataAccessor#setData`: `loadWithComponents` on the block entity that is there.
#[test]
fn data_merge_block_keeps_and_reads_the_attachments() {
    let world = started();
    let pos = BlockPos(Vector3::new(610, 70, 610));
    holder(&world, pos, &Block::CHEST, entries(7));
    run(&format!("data merge block {} {{CustomName:'x'}}", at(pos)));
    assert!(saved(&world, pos).has("CustomName"));
    assert_eq!(saved_attachments(&world, pos), Some(entries(7)));

    run(&format!(
        "data merge block {} {{\"neoforge:attachments\":{{\"rebuildtest:mana\":{{mana:9}}}}}}",
        at(pos)
    ));
    assert_eq!(mana_of(&world, pos), Some(9));
    let mut expected = entries(7);
    expected.put_compound("rebuildtest:mana", saved_mana(9));
    assert_eq!(saved_attachments(&world, pos), Some(expected));
}

/// `BlockInput#place`: `loadWithComponents` on the block entity of the placed block.
#[test]
fn setblock_with_nbt_keeps_and_reads_the_attachments() {
    let world = started();
    let pos = BlockPos(Vector3::new(620, 70, 620));
    holder(&world, pos, &Block::CHEST, entries(7));
    run(&format!(
        "setblock {} minecraft:chest[facing=east]{{CustomName:'x'}}",
        at(pos)
    ));
    assert!(saved(&world, pos).has("CustomName"));
    assert_eq!(saved_attachments(&world, pos), Some(entries(7)));

    run(&format!(
        "setblock {} minecraft:chest[facing=west]{{\"neoforge:attachments\":{{\"rebuildtest:mana\":{{mana:2}}}}}}",
        at(pos)
    ));
    assert_eq!(mana_of(&world, pos), Some(2));
}

/// `CloneCommands`: `saveCustomOnly` of the source into a new block entity.
#[test]
fn clone_copies_the_attachments_of_the_source() {
    let world = started();
    let source = BlockPos(Vector3::new(630, 70, 630));
    let target = BlockPos(Vector3::new(632, 70, 630));
    holder(&world, source, &Block::CHEST, entries(7));
    let mut own = entries(1);
    own.put_int("gonemod:target", 1);
    holder(&world, target, &Block::CHEST, own);
    run(&format!("clone {0} {0} {1}", at(source), at(target)));
    assert_eq!(saved_attachments(&world, target), Some(entries(7)));
    assert_eq!(saved_attachments(&world, source), Some(entries(7)));

    // A move takes them to the target.
    let moved = BlockPos(Vector3::new(634, 70, 630));
    run(&format!(
        "clone {0} {0} {1} replace move",
        at(source),
        at(moved)
    ));
    assert_eq!(saved_attachments(&world, moved), Some(entries(7)));
}

/// `TypedEntityData#loadInto`: the item data merges over `saveCustomOnly` of the placed block
/// entity.
#[test]
fn placing_block_entity_data_reads_its_attachments() {
    let world = started();
    let _serial = support::serial();
    let pos = BlockPos(Vector3::new(648, 70, 648));
    load(&world, pos.chunk_position());
    for air in [pos, pos.up()] {
        world.set_block_state(&air, Block::AIR.default_state.id, BlockFlags::empty());
    }
    world.set_block_state(
        &pos.down(),
        Block::STONE.default_state.id,
        BlockFlags::empty(),
    );
    let player = support::player_with_writer("RebuildPlacer");
    player.set_client_loaded(true);
    player.permission_lvl.store(PermissionLvl::Four);
    player.gamemode.store(GameMode::Creative);
    player
        .get_entity()
        .set_pos(Vector3::new(648.5, 70.0, 650.5));
    let mut data = compound("id", NbtTag::String("minecraft:chest".into()));
    data.put_compound(ATTACHMENTS_NBT_KEY, entries(5));
    let mut stack = ironpumpkin_mods::pumpkin_data::item_stack::ItemStack::new(1, &Item::CHEST);
    stack.set_data_component(BlockEntityDataImpl { nbt: data });
    player.inventory().set_stack(0, stack);
    player
        .client
        .java()
        .unwrap()
        .handle_use_item_on(
            &player,
            &SUseItemOn {
                hand: VarInt(0),
                position: pos.down(),
                face: VarInt(1),
                cursor_pos: Vector3::new(0.5, 1.0, 0.5),
                inside_block: false,
                is_against_world_border: false,
                sequence: VarInt(1),
            },
            support::server(),
        )
        .unwrap();
    assert_eq!(saved_attachments(&world, pos), Some(entries(5)));
    support::RUNTIME.block_on(world.remove_player(&player, false));
}

/// `FallingBlockEntity#tick`: `loadWithComponents` of the landed block entity with its
/// `TileEntityData`.
#[test]
fn a_landing_falling_block_reads_the_attachments_of_its_data() {
    let world = started();
    let pos = BlockPos(Vector3::new(664, 70, 664));
    load(&world, pos.chunk_position());
    for air in [pos, pos.up()] {
        world.set_block_state(&air, Block::AIR.default_state.id, BlockFlags::empty());
    }
    world.set_block_state(
        &pos.down(),
        Block::STONE.default_state.id,
        BlockFlags::empty(),
    );
    let mut nbt = compound("id", NbtTag::String("minecraft:falling_block".into()));
    nbt.put_compound(
        "BlockState",
        compound("Name", NbtTag::String("minecraft:chest".into())),
    );
    nbt.put_int("Time", 1);
    nbt.put_compound(
        "TileEntityData",
        compound(ATTACHMENTS_NBT_KEY, NbtTag::Compound(entries(4))),
    );
    let falling =
        load_static_entity_from_nbt(&nbt, Vector3::new(664.5, 70.5, 664.5), &world).unwrap();
    assert!(world.spawn_entity(falling.clone()));
    for _ in 0..200 {
        if falling.get_entity().is_removed() {
            break;
        }
        falling.tick(falling.as_ref(), support::server());
    }
    assert_eq!(world.get_block(&pos), &Block::CHEST);
    assert_eq!(saved_attachments(&world, pos), Some(entries(4)));
}

/// `StructureTemplate#fillFromWorld` saves `saveWithId`, and `placeInWorld` loads it into a
/// new block entity: a barrier comes first.
#[test]
fn a_structure_template_carries_the_attachments() {
    let world = started();
    let source = BlockPos(Vector3::new(680, 70, 680));
    let target = BlockPos(Vector3::new(682, 70, 680));
    holder(&world, source, &Block::CHEST, entries(7));
    let mut own = entries(1);
    own.put_int("gonemod:target", 1);
    holder(&world, target, &Block::CHEST, own);
    assert!(save_structure_from_world(
        &world,
        "rebuildtest:chest",
        source,
        Vector3::new(1, 1, 1),
        "rebuildtest",
        false,
        &[],
    ));
    let template = load_or_cache_structure_template(&world, "rebuildtest:chest").unwrap();
    assert!(place_structure_template_in_world(
        &world,
        &template,
        target,
        &StructurePlacementSettings::default(),
    ));
    assert_eq!(saved_attachments(&world, target), Some(entries(7)));
}

/// The block entity of a structure piece: what was there is gone, as after the barrier of
/// `StructureTemplate#placeInWorld`.
#[test]
fn a_structure_piece_replaces_the_attachments() {
    let world = started();
    let pos = BlockPos(Vector3::new(696, 70, 696));
    holder(&world, pos, &Block::CHEST, entries(7));
    let mut nbt = saved_without_attachments(&world, pos);
    nbt.put_compound(
        ATTACHMENTS_NBT_KEY,
        compound("gonemod:piece", NbtTag::Int(2)),
    );
    let mut placer =
        ironpumpkin_mods::pumpkin_core::world::block_placer::WorldBlockPlacer::new(&world);
    BlockPlacer::add_block_entity(&mut placer, nbt);
    placer.finalize();
    assert_eq!(
        saved_attachments(&world, pos),
        Some(compound("gonemod:piece", NbtTag::Int(2)))
    );
}

/// `ServerGamePacketListenerImpl`, pick block with data: `saveCustomOnly`. The item reaches a
/// client, so it gets no kept entry.
#[test]
fn picking_a_block_with_data_takes_the_readable_values() {
    let world = started();
    let _serial = support::serial();
    let pos = BlockPos(Vector3::new(712, 70, 712));
    holder(&world, pos, &Block::CHEST, entries(6));
    let player = support::player_with_writer("RebuildPicker");
    player.gamemode.store(GameMode::Creative);
    player
        .get_entity()
        .set_pos(Vector3::new(712.5, 70.0, 714.5));
    player.client.java().unwrap().handle_pick_item_from_block(
        &player,
        &SPickItemFromBlock {
            pos,
            include_data: true,
        },
    );
    let data = (0..9)
        .find_map(|slot| {
            player
                .inventory()
                .get_slot(slot)
                .get_data_component::<BlockEntityDataImpl>()
                .map(|data| data.nbt.clone())
        })
        .unwrap();
    assert_eq!(
        data.get_compound(ATTACHMENTS_NBT_KEY),
        Some(&compound(
            "rebuildtest:mana",
            NbtTag::Compound(saved_mana(6))
        ))
    );
    support::RUNTIME.block_on(world.remove_player(&player, false));
}

/// `BlockDataAccessor#setData` on a trial spawner, which Pumpkin loads in place:
/// `loadWithComponents` reads the attachments of the data there too.
#[test]
fn data_merge_trial_spawner_keeps_and_reads_the_attachments() {
    let world = started();
    let pos = BlockPos(Vector3::new(728, 70, 728));
    holder(&world, pos, &Block::TRIAL_SPAWNER, entries(7));
    let spawner = world.get_block_entity(&pos).unwrap();
    run(&format!(
        "data merge block {} {{required_player_range:5}}",
        at(pos)
    ));
    assert_eq!(saved(&world, pos).get_int("required_player_range"), Some(5));
    assert_eq!(saved_attachments(&world, pos), Some(entries(7)));

    run(&format!(
        "data merge block {} {{\"neoforge:attachments\":{{\"rebuildtest:mana\":{{mana:9}}}}}}",
        at(pos)
    ));
    assert!(Arc::ptr_eq(
        &spawner,
        &world.get_block_entity(&pos).unwrap()
    ));
    assert_eq!(mana_of(&world, pos), Some(9));
    let mut expected = entries(7);
    expected.put_compound("rebuildtest:mana", saved_mana(9));
    assert_eq!(saved_attachments(&world, pos), Some(expected));
}
