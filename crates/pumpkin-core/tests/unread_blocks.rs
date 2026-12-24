//! A block of a missing mod in a running world: a placeholder stands for it, its block entity is
//! inactive, and a copy or a move takes the saved form along.
#![expect(clippy::unwrap_used, reason = "a test fails on the first error")]

mod support;

use std::{
    sync::{Arc, Once},
    thread::sleep,
    time::{Duration, Instant},
};

use pumpkin_core::block::entities::structure_block::capture_structure_template_from_world;
use pumpkin_core::command::CommandSender;
use pumpkin_core::world::{UnreadBlock, World};
use pumpkin_data::{
    Block,
    dynamic::{self, BlockDefinition},
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};
use pumpkin_world::world::BlockFlags;

const CHUNK: Vector2<i32> = Vector2::new(95, 95);

const fn at(x: i32, z: i32) -> BlockPos {
    BlockPos::new(CHUNK.x * 16 + x, 150, CHUNK.y * 16 + z)
}

fn lamp(facing: &str) -> NbtTag {
    let mut properties = NbtCompound::new();
    properties.put_string("facing", facing.to_string());
    let mut lamp = NbtCompound::new();
    lamp.put_string("id", "gone:lamp".to_string());
    lamp.put_compound("properties", properties);
    NbtTag::Compound(lamp)
}

/// A chest of the missing mod that uses the vanilla block entity type.
fn chest() -> NbtCompound {
    let mut chest = NbtCompound::new();
    chest.put_string("id", "minecraft:chest".to_string());
    chest.put_string("CustomName", "kept".to_string());
    chest
}

fn place(world: &Arc<World>, pos: &BlockPos, block: &UnreadBlock) {
    let placeholder = dynamic::unknown_block().unwrap().default_state.id;
    world.set_block_state(pos, placeholder, BlockFlags::FORCE_STATE);
    world.put_unread_block(pos, block);
}

/// The saved block entity at `pos`, without its position.
fn saved_block_entity(world: &World, pos: &BlockPos) -> Option<NbtCompound> {
    world
        .level
        .read_chunk_sync(&pos.chunk_position(), |chunk| {
            let pending = chunk.pending_block_entities.lock().unwrap();
            let mut nbt = pending.get(pos)?.clone();
            for key in ["x", "y", "z"] {
                nbt.child_tags.remove(key);
            }
            Some(nbt)
        })
        .unwrap()
}

fn run(command: &str) -> Result<i32, String> {
    let server = support::server();
    let source = CommandSender::Console.into_source(server).with_silent();
    server
        .command_dispatcher
        .load()
        .execute_input(command, &source)
        .map_err(|error| format!("{:?}", error.error_type))
}

fn coordinates(pos: &BlockPos) -> String {
    format!("{} {} {}", pos.0.x, pos.0.y, pos.0.z)
}

/// The world with [`CHUNK`] loaded, and with the block `present:post` of a mod that is there.
fn world() -> Arc<World> {
    static POST: Once = Once::new();
    POST.call_once(|| {
        dynamic::register_block(BlockDefinition {
            name: "present:post".to_string(),
            display: Block::STONE.default_state.id,
            properties: Vec::new(),
            tags: Vec::new(),
        })
        .unwrap();
    });
    let world = support::world();
    world.set_chunk_forced(CHUNK, true);
    let deadline = Instant::now() + support::SLOW_RUNNER;
    while !world.level.is_chunk_loaded(&CHUNK) {
        assert!(Instant::now() < deadline, "the forced chunk did not load");
        sleep(Duration::from_millis(10));
    }
    world
}

/// The lamp of the missing mod with its chest.
fn lamp_with_chest() -> UnreadBlock {
    UnreadBlock {
        entry: lamp("north"),
        block_entity: Some(chest()),
    }
}

#[test]
fn the_block_entity_of_a_missing_block_is_inactive() {
    let _serial = support::serial();
    let world = world();
    let first = at(1, 1);
    place(&world, &first, &lamp_with_chest());
    assert!(world.get_block(&first).is_placeholder());
    assert!(world.get_block_entity(&first).is_none());
    assert_eq!(saved_block_entity(&world, &first), Some(chest()));
    world.set_block_state(
        &first,
        Block::CHEST.default_state.id,
        BlockFlags::NOTIFY_ALL,
    );
    assert_eq!(world.unread_block(&first), None);
    let new = world.get_block_entity(&first).unwrap();
    let mut nbt = NbtCompound::new();
    new.write_nbt(&mut nbt);
    assert_eq!(
        nbt.get_string("CustomName"),
        None,
        "the old chest came back"
    );
}

/// `/clone` copies the saved form, and `move` takes it away from the source.
#[test]
fn clone_takes_the_saved_form_along() {
    let _serial = support::serial();
    let world = world();
    let (from, copy, moved) = (at(3, 1), at(5, 1), at(7, 1));
    let block = lamp_with_chest();
    place(&world, &from, &block);
    let from_text = coordinates(&from);
    let clone = |to: &BlockPos, mode: &str| {
        run(&format!(
            "clone {from_text} {from_text} {} {mode}",
            coordinates(to)
        ))
    };
    assert_eq!(clone(&copy, "replace"), Ok(1));
    assert_eq!(clone(&moved, "replace move"), Ok(1));
    for pos in [&copy, &moved] {
        let kept = world.unread_block(pos).unwrap();
        assert_eq!(kept.entry, block.entry);
        assert_eq!(saved_block_entity(&world, pos), Some(chest()));
    }
    assert_eq!(world.get_block(&from), &Block::AIR);
    assert_eq!(world.unread_block(&from), None);
    assert_eq!(saved_block_entity(&world, &from), None);
}

/// A structure file gets the saved form, not the placeholder, and a mod block has its own name.
#[test]
fn a_structure_file_gets_the_saved_form() {
    let _serial = support::serial();
    let world = world();
    let lowest = at(11, 1);
    place(&world, &lowest, &lamp_with_chest());
    let south = UnreadBlock {
        entry: lamp("south"),
        block_entity: None,
    };
    place(&world, &lowest.up(), &south);
    let post = Block::from_name("present:post").unwrap().default_state.id;
    world.set_block_state(&lowest.up().up(), post, BlockFlags::FORCE_STATE);
    let size = Vector3::new(1, 3, 1);
    let template = capture_structure_template_from_world(&world, lowest, size, "test", &[]).save();
    let palette = template.get_list("palette").unwrap();
    assert_eq!(palette.len(), 3);
    assert!(palette.contains(&lamp("north")) && palette.contains(&lamp("south")));
    let names = palette.iter().filter_map(|entry| {
        let entry = entry.extract_compound()?;
        entry.get_string("id").or_else(|| entry.get_string("Name"))
    });
    assert!(names.into_iter().any(|name| name == "present:post"));
    let blocks = template.get_list("blocks").unwrap();
    let nbt = blocks
        .iter()
        .find_map(|block| block.extract_compound()?.get_compound("nbt"));
    assert_eq!(nbt, Some(&chest()));
}

/// A chunk saved while a piston moved the lamp: the move ends with the lamp.
#[test]
fn a_saved_piston_move_ends_with_the_saved_form() {
    let _serial = support::serial();
    let world = world();
    let moving = at(9, 1);
    let mut piston = NbtCompound::new();
    piston.put_string("id", "minecraft:piston".to_string());
    piston.put("blockState", lamp("north"));
    piston.put_byte("facing", 1);
    piston.put_float("progress", 1.0);
    piston.put_bool("extending", true);
    world.set_block_state(
        &moving,
        Block::MOVING_PISTON.default_state.id,
        BlockFlags::FORCE_STATE,
    );
    for (key, value) in [("x", moving.0.x), ("y", moving.0.y), ("z", moving.0.z)] {
        piston.put_int(key, value);
    }
    world.level.read_chunk_sync(&CHUNK, |chunk| {
        let mut pending = chunk.pending_block_entities.lock().unwrap();
        pending.insert(moving, piston.clone());
    });
    // The first access restores the move, as after the load of the chunk.
    let live = world.get_block_entity(&moving).unwrap();
    let mut saved = NbtCompound::new();
    live.write_nbt(&mut saved);
    assert_eq!(saved.get("blockState"), Some(&lamp("north")));
    live.tick(&world);
    assert!(world.get_block(&moving).is_placeholder());
    assert_eq!(world.unread_block(&moving).unwrap().entry, lamp("north"));
}
