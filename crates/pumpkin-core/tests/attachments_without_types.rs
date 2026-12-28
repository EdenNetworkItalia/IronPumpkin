//! A server with no attachment type, so with no attachment hook: every holder keeps the saved
//! `neoforge:attachments` value as it is (issue #279).
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

mod support;

use std::{io::Cursor, sync::Arc, time::Duration};

use pumpkin_core::{
    entity::{
        Entity, EntityBase,
        mob::conversion::{ConversionParams, convert_to},
        r#type::from_type,
    },
    net::java::chunk_data::CChunkData,
    plugin::attachments as hooks,
    world::World,
};
use pumpkin_data::{Block, entity::EntityType};
use pumpkin_nbt::{
    Nbt, compound::NbtCompound, deserializer::NbtReadHelperJava,
    nbt_compress::write_gzip_compound_tag_to_bytes, tag::NbtTag,
};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3};
use pumpkin_world::{attachments::ATTACHMENTS_NBT_KEY, chunk::ChunkData, world::BlockFlags};

fn saved_values() -> [NbtTag; 3] {
    let mut mana = NbtCompound::new();
    mana.put_int("mana", 3);
    let mut entries = NbtCompound::new();
    entries.put_compound("gonemod:mana", mana);
    entries.put_int("gonemod:count", 5);
    [
        NbtTag::Compound(entries),
        NbtTag::Compound(NbtCompound::new()),
        NbtTag::String("not a compound".into()),
    ]
}

fn with_attachments(value: &NbtTag) -> NbtCompound {
    let mut nbt = NbtCompound::new();
    nbt.put(ATTACHMENTS_NBT_KEY, value.clone());
    nbt
}

fn saved_of(entity: &Entity) -> Option<NbtTag> {
    let mut nbt = NbtCompound::new();
    entity.write_nbt(&mut nbt);
    nbt.get(ATTACHMENTS_NBT_KEY).cloned()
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

#[test]
fn attachments_survive_without_types_on_an_entity_and_a_converted_mob() {
    let world = support::world();
    for value in saved_values() {
        let zombie = from_type(
            &EntityType::ZOMBIE,
            Vector3::new(0.5, 80.0, 0.5),
            &world,
            uuid::Uuid::new_v4(),
        );
        zombie
            .get_entity()
            .read_nbt_non_mut(&with_attachments(&value));
        assert_eq!(saved_of(zombie.get_entity()), Some(value.clone()));
        let drowned = convert_to(
            zombie.get_mob().unwrap(),
            &EntityType::DROWNED,
            ConversionParams::single(true, true),
            |_| {},
        )
        .unwrap();
        assert_eq!(saved_of(drowned.get_entity()), Some(value));
    }
}

#[test]
fn attachments_survive_without_types_on_a_player() {
    let world = support::world();
    let _serial = support::serial();
    let [value, _, _] = saved_values();
    let player = support::player_with_writer("NoTypes");
    player
        .get_entity()
        .read_nbt_non_mut(&with_attachments(&value));
    support::RUNTIME.block_on(world.respawn_player(&player, false));
    let server = support::server();
    let storage = &server.player_data_storage;
    support::RUNTIME
        .block_on(async { storage.handle_player_leave(server, &player) })
        .unwrap();
    support::RUNTIME.block_on(world.remove_player(&player, false));
    let data = support::server()
        .player_data_storage
        .load_data(&player.gameprofile.id)
        .unwrap()
        .unwrap();
    assert_eq!(data.get(ATTACHMENTS_NBT_KEY), Some(&value));
}

/// The NBT that the live block entity at `pos` saves into the chunk data.
fn saved_block_entity(world: &World, pos: BlockPos) -> NbtCompound {
    if let Some(live) = world.get_live_block_entity(&pos) {
        world.update_block_entity(&live);
    }
    pending_block_entity(world, pos)
}

/// The NBT of the block entity at `pos` in the chunk data. No test here calls `world.save()`
/// for it: that also saves chunks later, in the background, and a change during that save can
/// be lost or written over.
fn pending_block_entity(world: &World, pos: BlockPos) -> NbtCompound {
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

/// A block entity that wakes and is saved again keeps the value, and its update tag does not
/// carry it: no type reads it, so no client gets it.
#[test]
fn attachments_survive_without_types_on_a_block_entity() {
    let world = support::world();
    for (x, value) in (40..).step_by(2).zip(saved_values()) {
        let pos = BlockPos(Vector3::new(x, 70, 40));
        load(&world, pos.chunk_position());
        world.set_block_state(&pos, Block::OAK_SIGN.default_state.id, BlockFlags::empty());
        let mut nbt = pending_block_entity(&world, pos);
        nbt.put(ATTACHMENTS_NBT_KEY, value.clone());
        world
            .block_entities
            .get_mut(&pos.chunk_position())
            .unwrap()
            .remove(&pos);
        world.add_block_entity_nbt(pos, &nbt);

        let chunk = world
            .level
            .read_chunk_sync(&pos.chunk_position(), Arc::clone)
            .unwrap();
        let sent = |packet: CChunkData<'_>| {
            packet
                .block_entities
                .into_iter()
                .find(|entity| entity.position == pos)
                .unwrap()
                .tag
        };
        assert!(!sent(CChunkData::new(&world, &chunk, &[], true)).has(ATTACHMENTS_NBT_KEY));

        let sign = world.get_block_entity(&pos).unwrap();
        let state = world.get_block_state_id(&pos);
        let live = world.block_entity_update_tag(&sign, state).unwrap();
        assert!(!live.has(ATTACHMENTS_NBT_KEY));
        assert_eq!(
            saved_block_entity(&world, pos).get(ATTACHMENTS_NBT_KEY),
            Some(&value)
        );
    }
}

fn nbt_root(bytes: &[u8]) -> NbtCompound {
    Nbt::read(&mut NbtReadHelperJava::new(&mut Cursor::new(
        bytes.to_vec(),
    )))
    .unwrap()
    .root_tag
}

#[test]
fn attachments_survive_without_types_on_a_chunk() {
    let _world = support::world();
    for value in saved_values() {
        let mut root = nbt_root(&ChunkData::empty(3, 3).internal_to_bytes().unwrap());
        root.put(ATTACHMENTS_NBT_KEY, value.clone());
        let bytes = Nbt::new(String::new(), root).try_write().unwrap();
        let loaded = ChunkData::internal_from_bytes(&bytes, Vector2::new(3, 3)).unwrap();
        let saved = nbt_root(&loaded.internal_to_bytes().unwrap());
        assert_eq!(saved.get(ATTACHMENTS_NBT_KEY), Some(&value));
    }
}

#[test]
fn the_level_file_is_untouched_without_types() {
    let world = support::world();
    let path = world
        .level
        .level_folder
        .dim_folder
        .join("data/neoforge/data_attachments.dat");
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    let mut root = with_attachments(&saved_values()[0]);
    root.put_int("DataVersion", 5141);
    let bytes = write_gzip_compound_tag_to_bytes(root).unwrap();
    std::fs::write(&path, &bytes).unwrap();
    hooks::load_level(&world);
    support::RUNTIME.block_on(world.save()).unwrap();
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}
