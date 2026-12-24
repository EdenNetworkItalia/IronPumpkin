//! Saved attachments that the server cannot use stay in the save, for every holder. `NeoForge`
//! drops them (`AttachmentHolder#deserializeAttachments` logs and skips): the fail-safe data
//! rule of `IronPumpkin` is stronger (issue #279).
#![expect(
    clippy::unwrap_used,
    reason = "a test fails on the first missing value"
)]

#[path = "../../pumpkin-core/tests/support/mod.rs"]
mod support;

use std::{
    collections::BTreeMap,
    io::Cursor,
    path::{Path, PathBuf},
    sync::{Arc, OnceLock},
    time::Duration,
};

use ironpumpkin_mods::{
    ModInit, NativeMod,
    attachments::{
        self, ATTACHMENTS_NBT_KEY, AttachmentAccess, AttachmentType, AttachmentTypeBuilder,
        NbtSerializer, SYNC_ATTACHMENTS_CHANNEL,
    },
    pumpkin_core::{
        entity::{
            Entity, EntityBase,
            mob::conversion::{ConversionParams, convert_to},
            player::Player,
            r#type::from_type,
        },
        net::java::{
            chunk_data::CChunkData,
            neoforge::{ConnectionType, NegotiatedState},
        },
        plugin::{
            BoxFuture, EventHandler, EventPriority, api::events::network::ConnectionProtocol,
            attachments as hooks, level::EntityEventEntityConstructing,
            network_events::send_to_player, startup::STARTUP_HOOK,
        },
        server::Server,
        world::World,
    },
    pumpkin_data::{Block, entity::EntityType, packet::CURRENT_MC_VERSION},
    pumpkin_util::math::{position::BlockPos, vector2::Vector2, vector3::Vector3},
    pumpkin_world::{chunk::ChunkData, world::BlockFlags},
    register_mod,
};
use pumpkin_nbt::{
    Nbt,
    compound::NbtCompound,
    deserializer::NbtReadHelperJava,
    nbt_compress::{read_gzip_compound_tag, write_gzip_compound_tag_to_bytes},
    tag::NbtTag,
};
use pumpkin_protocol::{
    java::{
        client::play::CCustomPayload,
        neoforge::{NetworkChannel, NetworkPayloadSetup},
        packet_decoder::TCPNetworkDecoder,
    },
    packet::MultiVersionJavaPacket,
    ser::NetworkReadExt,
};
use pumpkin_util::identifier::Identifier;

/// Saved, copy on death, synced.
static MANA: OnceLock<AttachmentType<i32>> = OnceLock::new();
/// Saved, no copy on death, synced.
static NAME: OnceLock<AttachmentType<String>> = OnceLock::new();

fn mana() -> AttachmentType<i32> {
    *MANA.get().unwrap()
}

fn name() -> AttachmentType<String> {
    *NAME.get().unwrap()
}

struct FailsafeMod;

impl NativeMod for FailsafeMod {
    fn id(&self) -> &'static str {
        "failsafetest"
    }

    fn display_name(&self) -> &'static str {
        "Fail-safe Test"
    }

    fn version(&self) -> &'static str {
        "1.0.0"
    }

    fn init(&self, cx: &mut ModInit) {
        let mana = cx
            .register_attachment_type(
                "failsafetest:mana",
                AttachmentTypeBuilder::new(|| 0)
                    .serialize(NbtSerializer::new(
                        |nbt: &NbtCompound| nbt.get_int("mana").ok_or_else(|| "no mana".to_owned()),
                        |mana: &i32, nbt: &mut NbtCompound| nbt.put_int("mana", *mana),
                    ))
                    .copy_on_death()
                    .sync_with(|buf, mana: &i32| buf.extend_from_slice(&mana.to_be_bytes())),
            )
            .unwrap();
        let name = cx
            .register_attachment_type(
                "failsafetest:name",
                AttachmentTypeBuilder::new(String::new)
                    .serialize(NbtSerializer::new(
                        |nbt: &NbtCompound| {
                            nbt.get_string("name")
                                .map(ToString::to_string)
                                .ok_or_else(|| "no name".to_owned())
                        },
                        |name: &String, nbt: &mut NbtCompound| {
                            nbt.put_string("name", name.clone());
                        },
                    ))
                    .sync_with(|buf, name: &String| buf.extend_from_slice(name.as_bytes())),
            )
            .unwrap();
        MANA.set(mana).unwrap();
        NAME.set(name).unwrap();
    }
}

register_mod!(FailsafeMod);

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

/// Entries of a mod that is gone: a compound, a value that is not one, and an invalid key.
fn absent() -> NbtCompound {
    let mut thing = compound("x", NbtTag::Long(1));
    thing.put_list("seen", vec![NbtTag::Int(2), NbtTag::String("a".into())]);
    let mut saved = compound("gonemod:thing", NbtTag::Compound(thing));
    saved.put_int("gonemod:count", 5);
    saved.put_int("Not A Key", 3);
    saved
}

/// [`absent`] with entries of both registered types that do not read: a name without its field
/// and a mana that is not a compound.
fn unusable() -> NbtCompound {
    let mut saved = absent();
    saved.put_compound(
        "failsafetest:name",
        compound("nick", NbtTag::String("Bob".into())),
    );
    saved.put_int("failsafetest:mana", 12);
    saved
}

fn holder_nbt(attachments: NbtCompound) -> NbtCompound {
    compound(ATTACHMENTS_NBT_KEY, NbtTag::Compound(attachments))
}

fn pig(world: &Arc<World>) -> Entity {
    Entity::new(
        world.clone(),
        Vector3::new(0.5, 80.0, 0.5),
        &EntityType::PIG,
    )
}

fn saved_of(entity: &Entity) -> Option<NbtTag> {
    let mut nbt = NbtCompound::new();
    entity.write_nbt(&mut nbt);
    nbt.get(ATTACHMENTS_NBT_KEY).cloned()
}

fn saved_compound(entity: &Entity) -> NbtCompound {
    saved_of(entity)
        .and_then(|saved| saved.extract_compound().cloned())
        .unwrap()
}

#[test]
fn an_unknown_attachment_survives_on_an_entity() {
    let world = started();
    let mut saved = unusable();
    saved.put_compound("failsafetest:mana", compound("mana", NbtTag::Int(7)));
    let entity = pig(&world);
    entity.read_nbt_non_mut(&holder_nbt(saved.clone()));

    assert_eq!(entity.get_existing_data(mana()), Some(7));
    assert!(!entity.has_data(name()), "no mod sees the broken value");
    assert_eq!(saved_of(&entity), Some(NbtTag::Compound(saved.clone())));

    // A second load and save gives the same.
    let again = pig(&world);
    again.read_nbt_non_mut(&holder_nbt(saved_compound(&entity)));
    assert_eq!(saved_of(&again), Some(NbtTag::Compound(saved)));
}

#[test]
fn a_root_value_that_is_not_a_compound_survives() {
    let world = started();
    let entity = pig(&world);
    let value = NbtTag::String("not a compound".into());
    entity.read_nbt_non_mut(&compound(ATTACHMENTS_NBT_KEY, value.clone()));
    assert_eq!(saved_of(&entity), Some(value.clone()));

    // A new value of a mod does not destroy it.
    entity.set_data(mana(), 4);
    let saved = saved_compound(&entity);
    assert_eq!(
        saved.get_compound("failsafetest:mana"),
        Some(&compound("mana", NbtTag::Int(4)))
    );
    assert!(saved.child_tags.values().any(|tag| *tag == value));
}

#[test]
fn a_new_value_and_a_removal_drop_the_raw_entry() {
    let world = started();
    let entity = pig(&world);
    entity.read_nbt_non_mut(&holder_nbt(unusable()));

    // `set` on the mana that did not read.
    assert_eq!(entity.set_data(mana(), 1), None);
    // `get_or_create` of the name that did not read.
    assert_eq!(entity.get_data(name()), "");
    let mut expected = absent();
    expected.put_compound("failsafetest:mana", compound("mana", NbtTag::Int(1)));
    expected.put_compound(
        "failsafetest:name",
        compound("name", NbtTag::String("".into())),
    );
    assert_eq!(saved_compound(&entity), expected);

    // A removal does not bring the old entry back.
    entity.remove_data(mana());
    entity.remove_data(name());
    assert_eq!(saved_compound(&entity), absent());

    // A removal of an entry that did not read, with no value in memory.
    let other = pig(&world);
    other.read_nbt_non_mut(&holder_nbt(unusable()));
    assert_eq!(other.remove_data(mana()), None);
    assert_eq!(other.remove_data(name()), None);
    assert_eq!(saved_compound(&other), absent());
}

/// Sets a name on each frog in `EntityEvent.EntityConstructing`.
struct NameFrogs;

impl EventHandler<EntityEventEntityConstructing> for NameFrogs {
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        event: &'a mut EntityEventEntityConstructing,
    ) -> BoxFuture<'a, ()> {
        if event.entity.entity_type == &EntityType::FROG {
            event.entity.set_data(name(), "constructed".to_owned());
        }
        Box::pin(async {})
    }
}

/// The constructing value exists before the load: it must not overwrite the saved entry that
/// does not read.
#[test]
fn a_broken_value_is_not_replaced_by_a_value_of_the_constructing_event() {
    let world = started();
    support::server()
        .plugin_manager
        .register_with::<EntityEventEntityConstructing, _>(
            Arc::new(NameFrogs),
            EventPriority::Normal,
            true,
            false,
        );
    let broken = compound(
        "failsafetest:name",
        NbtTag::Compound(compound("nick", NbtTag::String("Bob".into()))),
    );
    let entity = Entity::new(world, Vector3::new(0.5, 80.0, 0.5), &EntityType::FROG);
    entity.read_nbt_non_mut(&holder_nbt(broken.clone()));
    assert_eq!(saved_compound(&entity), broken);
}

#[test]
fn an_unknown_attachment_survives_on_a_player() {
    let world = started();
    let _serial = support::serial();
    let player = support::player("FailsafeRelog");
    player.read_nbt_non_mut(&{
        let mut nbt = NbtCompound::new();
        player.get_entity().write_nbt(&mut nbt);
        nbt.put_compound(ATTACHMENTS_NBT_KEY, unusable());
        nbt
    });
    let server = support::server();
    server
        .player_data_storage
        .handle_player_leave(&player)
        .unwrap();
    support::RUNTIME.block_on(world.remove_player(&player, false));
    let data = server
        .player_data_storage
        .load_data(&player.gameprofile.id)
        .unwrap()
        .unwrap();
    assert_eq!(data.get_compound(ATTACHMENTS_NBT_KEY), Some(&unusable()));
}

/// The new player of a death keeps the entries of absent types and of `copyOnDeath` types. An
/// entry of a type without `copyOnDeath` goes, as its value would.
#[test]
fn a_player_clone_keeps_the_raw_entries() {
    let world = started();
    let _serial = support::serial();
    let player = support::player_with_writer("FailsafeDeath");
    let entity = player.get_entity();
    entity.read_nbt_non_mut(&holder_nbt(unusable()));

    // The exit of the End keeps every entry.
    support::RUNTIME.block_on(world.respawn_player(&player, true));
    assert_eq!(saved_compound(entity), unusable());

    support::RUNTIME.block_on(world.respawn_player(&player, false));
    let mut expected = absent();
    expected.put_int("failsafetest:mana", 12);
    assert_eq!(saved_compound(entity), expected);
    support::RUNTIME.block_on(world.remove_player(&player, false));
}

#[test]
fn a_converted_mob_keeps_the_raw_entries() {
    let world = started();
    let zombie = from_type(
        &EntityType::ZOMBIE,
        Vector3::new(0.5, 80.0, 0.5),
        &world,
        uuid::Uuid::new_v4(),
    );
    zombie
        .get_entity()
        .read_nbt_non_mut(&holder_nbt(unusable()));
    let drowned = convert_to(
        zombie.get_mob().unwrap(),
        &EntityType::DROWNED,
        ConversionParams::single(true, true),
        |_| {},
    )
    .unwrap();
    let mut expected = absent();
    expected.put_int("failsafetest:mana", 12);
    assert_eq!(saved_compound(drowned.get_entity()), expected);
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

/// A sign at `pos` that sleeps in the chunk data with `attachments` in its saved NBT.
fn sleeping_sign(world: &Arc<World>, pos: BlockPos, attachments: NbtCompound) {
    load(world, pos.chunk_position());
    world.set_block_state(&pos, Block::OAK_SIGN.default_state.id, BlockFlags::empty());
    let mut nbt = pending_block_entity(world, pos);
    nbt.put_compound(ATTACHMENTS_NBT_KEY, attachments);
    world
        .block_entities
        .get_mut(&pos.chunk_position())
        .unwrap()
        .remove(&pos);
    world.add_block_entity_nbt(pos, &nbt);
}

#[test]
fn an_unknown_attachment_survives_on_a_block_entity() {
    let world = started();
    let pos = BlockPos(Vector3::new(200, 70, 200));
    sleeping_sign(&world, pos, unusable());
    let sign = world.get_block_entity(&pos).unwrap();
    let holder = attachments::block_entity(&world, &sign);
    assert!(!holder.has_attachments());
    assert_eq!(
        saved_block_entity(&world, pos).get_compound(ATTACHMENTS_NBT_KEY),
        Some(&unusable())
    );

    holder.set_data(mana(), 2);
    holder.remove_data(name());
    let mut expected = absent();
    expected.put_compound("failsafetest:mana", compound("mana", NbtTag::Int(2)));
    assert_eq!(
        saved_block_entity(&world, pos).get_compound(ATTACHMENTS_NBT_KEY),
        Some(&expected)
    );
}

fn nbt_root(bytes: &[u8]) -> NbtCompound {
    Nbt::read(&mut NbtReadHelperJava::new(&mut Cursor::new(
        bytes.to_vec(),
    )))
    .unwrap()
    .root_tag
}

#[test]
fn an_unknown_attachment_survives_on_a_chunk() {
    let _world = started();
    let pos = Vector2::new(31, 31);
    let mut root = nbt_root(&ChunkData::empty(31, 31).internal_to_bytes().unwrap());
    root.put_compound(ATTACHMENTS_NBT_KEY, unusable());
    let bytes = Nbt::new(String::new(), root).write().unwrap();

    let loaded = ChunkData::internal_from_bytes(&bytes, pos).unwrap();
    assert!(!loaded.attachments.has_attachments());
    let saved = nbt_root(&loaded.internal_to_bytes().unwrap());
    assert_eq!(saved.get_compound(ATTACHMENTS_NBT_KEY), Some(&unusable()));
}

fn level_file(world: &World) -> PathBuf {
    world
        .level
        .level_folder
        .dim_folder
        .join("data/neoforge/data_attachments.dat")
}

fn corrupted_copies(file: &Path) -> Vec<PathBuf> {
    std::fs::read_dir(file.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| {
            path.file_name()
                .unwrap()
                .to_string_lossy()
                .starts_with("data_attachments_corrupted_")
        })
        .collect()
}

fn level_bytes(data: NbtTag) -> Vec<u8> {
    let mut root = compound("data", data);
    root.put_int("DataVersion", 5141);
    write_gzip_compound_tag_to_bytes(root).unwrap()
}

#[test]
fn an_unknown_attachment_survives_on_a_level() {
    let world = started();
    let _serial = support::serial();
    let path = level_file(&world);
    std::fs::create_dir_all(path.parent().unwrap()).unwrap();
    std::fs::write(&path, level_bytes(NbtTag::Compound(unusable()))).unwrap();

    world.attachments.level.replace(None);
    hooks::load_level(&world);
    assert!(!world.has_attachments());
    hooks::save_level(&world);
    let root = read_gzip_compound_tag(std::fs::File::open(&path).unwrap()).unwrap();
    assert_eq!(root.get_compound("data"), Some(&unusable()));
    world.attachments.level.replace(None);
}

/// The level file that the server wrote, broken at its header, in its records, at its end, and
/// with a `data` that is not a compound: the exact bytes are safe before the next save.
#[test]
fn a_broken_level_file_is_copied() {
    let world = started();
    let _serial = support::serial();
    let path = level_file(&world);
    world.attachments.level.replace(None);
    world.set_data(mana(), 31);
    world.set_data(name(), "a value long enough to damage".repeat(8));
    hooks::save_level(&world);
    let good = std::fs::read(&path).unwrap();

    let mut header = good.clone();
    header[0] ^= 0xFF;
    let mut record = good.clone();
    for byte in &mut record[12..28] {
        *byte ^= 0x55;
    }
    let end = good[..good.len() - 9].to_vec();
    let half = good[..good.len() / 2].to_vec();
    let shape = level_bytes(NbtTag::Int(5));

    for (place, damaged) in [
        ("header", header),
        ("record", record),
        ("end", end),
        ("half", half),
        ("shape", shape),
    ] {
        let _ = std::fs::remove_file(pumpkin_world_old(&path));
        std::fs::write(&path, &damaged).unwrap();
        world.attachments.level.replace(None);
        hooks::load_level(&world);
        world.set_data(mana(), 1);
        hooks::save_level(&world);
        assert!(
            corrupted_copies(&path)
                .iter()
                .any(|copy| std::fs::read(copy).unwrap() == damaged),
            "{place}: no copy of the damaged file"
        );
    }
    world.attachments.level.replace(None);
}

fn pumpkin_world_old(path: &Path) -> PathBuf {
    let mut old = path.as_os_str().to_owned();
    old.push("_old");
    PathBuf::from(old)
}

/// A level file that does not read falls back to its `_old` copy.
#[test]
fn a_broken_level_file_reads_its_old_copy() {
    let world = started();
    let _serial = support::serial();
    let path = level_file(&world);
    world.attachments.level.replace(None);
    world.set_data(mana(), 8);
    hooks::save_level(&world);
    hooks::save_level(&world);
    std::fs::write(&path, b"broken").unwrap();
    world.attachments.level.replace(None);
    hooks::load_level(&world);
    assert_eq!(world.get_existing_data(mana()), Some(8));
    world.attachments.level.replace(None);
}

fn neoforge_client() -> NegotiatedState {
    let id = Identifier::parse_static(SYNC_ATTACHMENTS_CHANNEL);
    let channel = NetworkChannel {
        id: id.clone(),
        chosen_version: "1".to_owned(),
    };
    NegotiatedState {
        connection_type: ConnectionType::NeoForge,
        payload_setup: NetworkPayloadSetup {
            channels: BTreeMap::from([(ConnectionProtocol::Play, BTreeMap::from([(id, channel)]))]),
        },
        ..NegotiatedState::default()
    }
}

/// The sync payloads that reach the client before the `minecraft:brand` marker that this sends.
fn sync_payloads(player: &Player, peer: tokio::net::TcpStream) -> Vec<Vec<u8>> {
    send_to_player(player, "minecraft:brand", b"marker").unwrap();
    support::RUNTIME.block_on(async {
        let mut decoder = TCPNetworkDecoder::new(tokio::io::BufReader::new(peer));
        let mut found = Vec::new();
        loop {
            let packet = tokio::time::timeout(Duration::from_secs(10), decoder.get_raw_packet())
                .await
                .unwrap()
                .unwrap();
            if packet.id != CCustomPayload::to_id(CURRENT_MC_VERSION) {
                continue;
            }
            let mut body = &packet.payload[..];
            let channel = body.get_str().unwrap();
            if &*channel == "minecraft:brand" {
                return found;
            }
            if &*channel == SYNC_ATTACHMENTS_CHANNEL {
                found.push(body.to_vec());
            }
        }
    })
}

#[test]
fn raw_entries_never_reach_the_sync() {
    let world = started();
    let _serial = support::serial();
    let chunk_pos = Vector2::new(14, 14);
    let pos = BlockPos(Vector3::new(225, 70, 225));
    sleeping_sign(&world, pos, unusable());
    world
        .level
        .read_chunk_sync(&chunk_pos, |chunk| {
            chunk.attachments.replace(None);
        })
        .unwrap();
    let (player, peer) = support::player_with_peer("FailsafeSync", neoforge_client());
    let entity = player.get_entity();
    entity.read_nbt_non_mut(&holder_nbt(unusable()));
    hooks::sync_player(&player);
    hooks::sync_chunks(&world, &player, &[chunk_pos]);
    assert_eq!(sync_payloads(&player, peer), Vec::<Vec<u8>>::new());
    support::RUNTIME.block_on(world.remove_player(&player, false));
}

/// The update tag of a type whose tag is its saved data carries the attachments that read, and
/// no raw entry: from the saved data of a sleeping block entity and from a live one.
#[test]
fn raw_entries_never_reach_an_update_tag() {
    let world = started();
    let pos = BlockPos(Vector3::new(260, 70, 260));
    let mut saved = unusable();
    saved.put_compound("failsafetest:mana", compound("mana", NbtTag::Int(7)));
    sleeping_sign(&world, pos, saved);
    let readable = compound(
        "failsafetest:mana",
        NbtTag::Compound(compound("mana", NbtTag::Int(7))),
    );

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
    let pending = sent(CChunkData::new(&world, &chunk, &[], true));
    assert_eq!(pending.get_compound(ATTACHMENTS_NBT_KEY), Some(&readable));
    // A campfire's update tag is not its saved data: it carries no attachment.
    let fire = BlockPos(Vector3::new(262, 70, 260));
    world.set_block_state(&fire, Block::CAMPFIRE.default_state.id, BlockFlags::empty());
    let campfire = world.get_block_entity(&fire).unwrap();
    attachments::block_entity(&world, &campfire).set_data(mana(), 7);
    let fire_state = world.get_block_state_id(&fire);
    let fire_tag = world
        .block_entity_update_tag(&campfire, fire_state)
        .unwrap();
    assert!(!fire_tag.has(ATTACHMENTS_NBT_KEY));

    let sign = world.get_block_entity(&pos).unwrap();
    let state = world.get_block_state_id(&pos);
    let live = world.block_entity_update_tag(&sign, state).unwrap();
    assert_eq!(live.get_compound(ATTACHMENTS_NBT_KEY), Some(&readable));
}
