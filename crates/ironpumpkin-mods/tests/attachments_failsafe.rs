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
    borrow::Cow,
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
    pumpkin_data::{
        Block,
        data_component_impl::{
            BeesImpl, BlockEntityDataImpl, BucketEntityDataImpl, ContainerImpl, DataComponentImpl,
            EntityDataImpl,
        },
        dynamic::ContentIds,
        entity::EntityType,
        item::Item,
        item_stack::ItemStack,
        packet::CURRENT_MC_VERSION,
    },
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
    EncodingKey,
    codec::item_stack_seralizer::ItemStackSerializer,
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

const REPLACED: &str = "ironpumpkin:replaced_attachments";

/// The entries of [`unusable`] that a registered type does not read.
fn broken() -> NbtCompound {
    let mut broken = compound(
        "failsafetest:name",
        NbtTag::Compound(compound("nick", NbtTag::String("Bob".into()))),
    );
    broken.put_int("failsafetest:mana", 12);
    broken
}

/// A replaced entry that would read: it must never be read back.
fn replaced_mana() -> NbtCompound {
    compound(
        "failsafetest:mana",
        NbtTag::Compound(compound("mana", NbtTag::Int(3))),
    )
}

fn replaced_of(entity: &Entity) -> Option<NbtTag> {
    let mut nbt = NbtCompound::new();
    entity.write_nbt(&mut nbt);
    nbt.get(REPLACED).cloned()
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
fn a_new_value_and_a_removal_move_the_raw_entry_aside() {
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
    assert_eq!(replaced_of(&entity), Some(NbtTag::Compound(broken())));

    // A removal does not bring the old entry back.
    entity.remove_data(mana());
    entity.remove_data(name());
    assert_eq!(saved_compound(&entity), absent());
    assert_eq!(replaced_of(&entity), Some(NbtTag::Compound(broken())));

    // A removal of an entry that did not read, with no value in memory.
    let other = pig(&world);
    other.read_nbt_non_mut(&holder_nbt(unusable()));
    assert_eq!(other.remove_data(mana()), None);
    assert_eq!(other.remove_data(name()), None);
    assert_eq!(saved_compound(&other), absent());
    assert_eq!(replaced_of(&other), Some(NbtTag::Compound(broken())));
}

/// A replaced entry is saved and loaded as it is, keeps the first value of its name, and no
/// type reads it.
#[test]
fn a_replaced_entry_is_kept_and_never_read() {
    let world = started();
    let mut nbt = holder_nbt(unusable());
    nbt.put_compound(REPLACED, replaced_mana());
    let entity = pig(&world);
    entity.read_nbt_non_mut(&nbt);
    assert!(!entity.has_data(mana()));
    assert_eq!(
        replaced_of(&entity),
        Some(NbtTag::Compound(replaced_mana()))
    );

    // The first mana stays, the name joins it.
    entity.set_data(mana(), 1);
    entity.set_data(name(), "new".to_owned());
    let mut expected = replaced_mana();
    expected.put_compound(
        "failsafetest:name",
        compound("nick", NbtTag::String("Bob".into())),
    );
    assert_eq!(replaced_of(&entity), Some(NbtTag::Compound(expected)));
}

/// A death without copy on death drops the unread entry of a known type, and keeps what was
/// replaced, as an End exit and a conversion do.
#[test]
fn replaced_entries_survive_a_clone_and_a_conversion() {
    let world = started();
    let _serial = support::serial();
    let player = support::player_with_writer("FailsafeReplaced");
    let entity = player.get_entity();
    entity.read_nbt_non_mut(&holder_nbt(unusable()));
    entity.set_data(name(), "replaces".to_owned());
    let replaced = compound(
        "failsafetest:name",
        NbtTag::Compound(compound("nick", NbtTag::String("Bob".into()))),
    );
    for end_exit in [true, false] {
        support::RUNTIME.block_on(world.respawn_player(&player, end_exit));
        assert_eq!(
            replaced_of(entity),
            Some(NbtTag::Compound(replaced.clone())),
            "end exit {end_exit}"
        );
    }
    support::RUNTIME.block_on(world.remove_player(&player, false));

    let zombie = from_type(
        &EntityType::ZOMBIE,
        Vector3::new(0.5, 80.0, 0.5),
        &world,
        uuid::Uuid::new_v4(),
    );
    zombie
        .get_entity()
        .read_nbt_non_mut(&holder_nbt(unusable()));
    zombie.get_entity().set_data(name(), "replaces".to_owned());
    let drowned = convert_to(
        zombie.get_mob().unwrap(),
        &EntityType::DROWNED,
        ConversionParams::single(true, true),
        |_| {},
    )
    .unwrap();
    assert_eq!(
        replaced_of(drowned.get_entity()),
        Some(NbtTag::Compound(replaced))
    );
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

/// The constructing value exists before the load and stays, as on `NeoForge`. The saved entry
/// that does not read moves aside and is not overwritten.
#[test]
fn a_value_of_the_constructing_event_moves_the_broken_entry_aside() {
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
    assert_eq!(
        saved_compound(&entity),
        compound(
            "failsafetest:name",
            NbtTag::Compound(compound("name", NbtTag::String("constructed".into())))
        )
    );
    assert_eq!(replaced_of(&entity), Some(NbtTag::Compound(broken)));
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
    support::RUNTIME
        .block_on(async {
            let storage = &server.player_data_storage;
            storage.handle_player_leave(server, &player).await
        })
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

/// A sign at `pos` that sleeps in the chunk data with `attachments` in its saved NBT, and with
/// a replaced entry.
fn sleeping_sign(world: &Arc<World>, pos: BlockPos, attachments: NbtCompound) {
    load(world, pos.chunk_position());
    world.set_block_state(&pos, Block::OAK_SIGN.default_state.id, BlockFlags::empty());
    let mut nbt = pending_block_entity(world, pos);
    nbt.put_compound(ATTACHMENTS_NBT_KEY, attachments);
    nbt.put_compound(REPLACED, replaced_mana());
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
    let saved = saved_block_entity(&world, pos);
    assert_eq!(saved.get_compound(ATTACHMENTS_NBT_KEY), Some(&unusable()));
    assert_eq!(saved.get_compound(REPLACED), Some(&replaced_mana()));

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
    root.put_compound(REPLACED, replaced_mana());
    let bytes = Nbt::new(String::new(), root).try_write().unwrap();

    let loaded = ChunkData::internal_from_bytes(&bytes, pos).unwrap();
    assert!(!loaded.attachments.has_attachments());
    let saved = nbt_root(&loaded.internal_to_bytes().unwrap());
    assert_eq!(saved.get_compound(ATTACHMENTS_NBT_KEY), Some(&unusable()));
    assert_eq!(saved.get_compound(REPLACED), Some(&replaced_mana()));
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
    let mut file = compound("data", NbtTag::Compound(unusable()));
    file.put_compound(REPLACED, replaced_mana());
    file.put_int("DataVersion", 5141);
    std::fs::write(&path, write_gzip_compound_tag_to_bytes(file).unwrap()).unwrap();

    world.attachments.level.replace(None);
    hooks::load_level(&world);
    assert!(!world.has_attachments());
    hooks::save_level(&world).unwrap()().unwrap();
    let root = read_gzip_compound_tag(std::fs::File::open(&path).unwrap()).unwrap();
    assert_eq!(root.get_compound("data"), Some(&unusable()));
    assert_eq!(root.get_compound(REPLACED), Some(&replaced_mana()));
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
    hooks::save_level(&world).unwrap()().unwrap();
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
        hooks::save_level(&world).unwrap()().unwrap();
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
    hooks::save_level(&world).unwrap()().unwrap();
    hooks::save_level(&world).unwrap()().unwrap();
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
    assert!(!pending.has(REPLACED));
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
    assert!(!live.has(REPLACED));
}

/// A hive item in a shulker box: saved holder data travels inside item components, two levels
/// deep. A client gets the values of the registered types only. A creative client that sends the
/// stack back to its slot keeps the whole server stack.
#[test]
fn kept_entries_in_an_item_never_reach_a_client() {
    let _world = started();
    let mana_entry = compound("mana", NbtTag::Int(7));
    let mut entries = compound("failsafetest:mana", NbtTag::Compound(mana_entry));
    entries.put_compound("gonemod:thing", compound("secret", NbtTag::Int(1)));
    let mut bee = compound("id", NbtTag::String("minecraft:bee".into()));
    bee.put_compound(ATTACHMENTS_NBT_KEY, entries);
    bee.put_compound(REPLACED, replaced_mana());

    let mut hive = ItemStack::new(1, &Item::BEEHIVE);
    hive.set_data_component(BeesImpl {
        bees: vec![BeesImpl::bee_occupant(bee.clone(), 0)],
    });
    let mut egg = ItemStack::new(1, &Item::BEE_SPAWN_EGG);
    egg.set_data_component(EntityDataImpl {
        entity_type: Some(&EntityType::BEE),
        nbt: Some(bee.clone()),
    });
    let mut bucket = ItemStack::new(1, &Item::COD_BUCKET);
    bucket.set_data_component(BucketEntityDataImpl {
        nbt: Some(bee.clone()),
    });
    let mut chest = ItemStack::new(1, &Item::CHEST);
    chest.set_data_component(BlockEntityDataImpl {
        nbt: {
            let mut data = compound("id", NbtTag::String("minecraft:chest".into()));
            data.put_compound(ATTACHMENTS_NBT_KEY, compound("gonemod:x", NbtTag::Int(2)));
            data
        },
    });
    let mut shulker = ItemStack::new(1, &Item::SHULKER_BOX);
    shulker.set_data_component(ContainerImpl {
        items: vec![(0, hive), (1, egg), (2, bucket), (3, chest)],
    });

    for ids in [ContentIds::Real, ContentIds::Display] {
        let mut bytes = Vec::new();
        ItemStackSerializer(Cow::Borrowed(&shulker))
            .write_length_prefixed_with_version(
                &mut bytes,
                &EncodingKey::new(CURRENT_MC_VERSION, ids),
            )
            .unwrap();
        let has = |text: &str| bytes.windows(text.len()).any(|w| w == text.as_bytes());
        assert!(has("failsafetest:mana"), "the typed value goes out");
        assert!(!has("gonemod"), "{ids:?}");
        assert!(!has(REPLACED), "{ids:?}");

        let shown = ItemStackSerializer::read_length_prefixed_optional(&mut &*bytes)
            .unwrap()
            .to_stack();
        assert!(!shown.are_items_and_components_equal(&shulker));
        // A client that hashes what it got agrees with the server, so no click resends the slot.
        let hash = |stack: &ItemStack| {
            stack
                .get_data_component::<ContainerImpl>()
                .unwrap()
                .get_hash()
        };
        assert_eq!(hash(&shown), hash(&shulker.client_form()), "{ids:?}");
        let restored = ItemStackSerializer::restore_from_client(&shulker, &shown, ids).unwrap();
        assert!(restored.are_items_and_components_equal(&shulker));
    }
}
