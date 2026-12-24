//! The encoded registry sync payloads decode to the snapshots of the frozen content tables. The
//! content registry is process-wide and freezes once, so each case is a child process that reruns
//! this test binary with `SYNC_CASE` set.
#![expect(
    clippy::unwrap_used,
    clippy::panic,
    reason = "a test fails on the first missing value"
)]

use std::path::Path;
use std::process::Command;

use pumpkin_core::content;
use pumpkin_core::net::java::configuration_tasks::RegistrySyncPayloads;
use pumpkin_data::dynamic::{self, BlockDefinition, ContentIds};
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_data::tag::{RegistryKey, get_latest_map};
use pumpkin_data::{Block, BlockId, BlockStateId};
use pumpkin_protocol::EncodingKey;
use pumpkin_protocol::codec::item_stack_seralizer::ItemStackSerializer;
use pumpkin_protocol::java::neoforge::{
    FrozenRegistryPayload, FrozenRegistrySyncStartPayload, decode_exact,
};
use pumpkin_world::chunk::palette::{BlockPalette, NetworkPalette};

const CASE: &str = "SYNC_CASE";
const TEST_NAME: &str = "registry_sync_payloads_decode_to_the_frozen_snapshots";

/// Decodes the payloads and checks the parts that every case shares: the start payload lists the
/// registries of the snapshot payloads, every name is namespaced and no snapshot has aliases.
fn decode(payloads: &RegistrySyncPayloads) -> Vec<FrozenRegistryPayload> {
    let start = decode_exact(&payloads.start, FrozenRegistrySyncStartPayload::read).unwrap();
    let registries: Vec<FrozenRegistryPayload> = payloads
        .registries
        .iter()
        .map(|data| decode_exact(data, FrozenRegistryPayload::read).unwrap())
        .collect();
    let names: Vec<String> = registries
        .iter()
        .map(|registry| registry.registry_name.to_string())
        .collect();
    assert_eq!(
        names,
        [
            "minecraft:block",
            "minecraft:item",
            "minecraft:entity_type",
            "minecraft:mob_effect",
            "minecraft:attribute",
            "minecraft:data_component_type",
            "neoforge:synced_attachment_types",
        ]
    );
    let listed: Vec<String> = start.to_access.iter().map(ToString::to_string).collect();
    assert_eq!(listed, names);
    for registry in &registries {
        assert!(registry.snapshot.aliases.is_empty());
        assert!(
            registry
                .snapshot
                .ids
                .values()
                .all(|name| name.to_string().contains(':'))
        );
    }
    registries
}

/// The id count, the first and the last entry of a snapshot.
fn shape(registry: &FrozenRegistryPayload) -> (usize, (i32, String), (i32, String)) {
    let ids = &registry.snapshot.ids;
    let entry = |(id, name): (&i32, &pumpkin_util::identifier::Identifier)| (*id, name.to_string());
    (
        ids.len(),
        entry(ids.first_key_value().unwrap()),
        entry(ids.last_key_value().unwrap()),
    )
}

fn entry(id: u16, name: &str) -> (i32, String) {
    (i32::from(id), name.to_owned())
}

/// No mod registers content: the snapshots hold the vanilla 26.4 registries in protocol id order
/// (`--reports` `registries.json` of the 26.4 server jar) and the three attributes of
/// `NeoForgeMod`, as a `NeoForge` server without mods lists them (run (b) of
/// `tools/pumpkin-neoforge-client/captures/neoforge-26.4.1.5-beta/`).
fn without_content() {
    assert!(RegistrySyncPayloads::get().is_none(), "before the freeze");
    dynamic::freeze().unwrap();
    let payloads = RegistrySyncPayloads::get().unwrap();
    // Encoded once: every call returns the same payloads.
    assert!(std::ptr::eq(payloads, RegistrySyncPayloads::get().unwrap()));
    let registries = decode(payloads);
    assert_eq!(
        shape(&registries[0]),
        (
            1311,
            entry(0, "minecraft:air"),
            entry(BlockId::COUNT - 1, "minecraft:firefly_bush")
        )
    );
    assert_eq!(
        shape(&registries[1]),
        (
            1686,
            entry(0, "minecraft:air"),
            entry(Item::COUNT - 1, "minecraft:ominous_bottle")
        )
    );
    assert_eq!(
        shape(&registries[2]),
        (
            163,
            entry(0, "minecraft:acacia_boat"),
            entry(EntityType::COUNT - 1, "minecraft:fishing_bobber")
        )
    );
    assert_eq!(
        shape(&registries[3]),
        (
            41,
            entry(0, "minecraft:speed"),
            entry(40, "minecraft:freezing")
        )
    );
    // The attributes of `NeoForgeMod` follow the vanilla ones, as on the `NeoForge` server.
    assert_eq!(
        shape(&registries[4]),
        (
            43,
            entry(0, "minecraft:air_drag_modifier"),
            entry(42, "neoforge:gliding_flight")
        )
    );
    assert_eq!(
        shape(&registries[5]),
        (
            123,
            entry(0, "minecraft:custom_data"),
            entry(122, "minecraft:cushion/color")
        )
    );
    // `NeoForge` registers no attachment type of its own.
    assert!(registries[6].snapshot.ids.is_empty());
    for registry in &registries {
        assert_ids_without_a_gap(registry);
    }
}

/// The manifest names a block whose mod is missing. Its name sorts between two registered blocks.
fn with_placeholder(world: &Path) {
    for name in ["alpha:block", "zeta:block"] {
        dynamic::register_block(BlockDefinition {
            name: name.to_owned(),
            display: Block::STONE.default_state.id,
            properties: Vec::new(),
            tags: Vec::new(),
        })
        .unwrap();
    }
    let manifest = content::manifest_path(world);
    std::fs::create_dir_all(manifest.parent().unwrap()).unwrap();
    std::fs::write(
        &manifest,
        r#"{"format":1,"blocks":{"gone:block":{"display":"minecraft:stone"}}}"#,
    )
    .unwrap();
    let placeholders = content::run(world).unwrap();
    assert_eq!(placeholders.len(), 1, "{placeholders:?}");

    let registries = decode(RegistrySyncPayloads::get().unwrap());
    let blocks = &registries[0].snapshot.ids;
    let count = i32::from(BlockId::COUNT);
    assert_eq!(blocks.len(), usize::from(BlockId::COUNT) + 2);
    assert_eq!(
        blocks.get(&(count - 1)).map(ToString::to_string).as_deref(),
        Some("minecraft:firefly_bush")
    );
    assert_eq!(
        blocks.get(&count).map(ToString::to_string).as_deref(),
        Some("alpha:block")
    );
    assert_eq!(
        blocks.get(&(count + 1)).map(ToString::to_string).as_deref(),
        Some("zeta:block")
    );
    for registry in &registries {
        assert_ids_without_a_gap(registry);
    }
    assert_eq!(registries[1].snapshot.ids.len(), usize::from(Item::COUNT));
    assert_eq!(
        registries[2].snapshot.ids.len(),
        usize::from(EntityType::COUNT)
    );
}

/// A `NeoForge` client fills a gap in the ids with null and then fails when it iterates the
/// registry (`MappedRegistry.registerIdMapping`, `NeoForgeRegistryCallbacks.BlockCallbacks.onBake`).
fn assert_ids_without_a_gap(registry: &FrozenRegistryPayload) {
    let ids: Vec<i32> = registry.snapshot.ids.keys().copied().collect();
    let dense: Vec<i32> = (0..i32::try_from(ids.len()).unwrap()).collect();
    assert_eq!(ids, dense, "{}", registry.registry_name);
}

/// The reserved placeholders exist after every freeze. No client gets them by name or by id: a
/// vanilla client and a `NeoForge` client both get the vanilla display entry.
fn reserved_placeholders() {
    assert!(dynamic::unknown_block().is_none(), "before the freeze");
    dynamic::register_block(BlockDefinition {
        name: "zeta:block".to_owned(),
        display: Block::STONE.default_state.id,
        properties: Vec::new(),
        tags: Vec::new(),
    })
    .unwrap();
    assert_eq!(content::run(&std::env::current_dir().unwrap()).unwrap(), []);
    let block = dynamic::unknown_block().unwrap();
    let item = dynamic::unknown_item().unwrap();
    assert!(block.default_state.is_full_cube());
    assert_eq!(ItemStack::new(1, item).get_max_stack_size(), 1);

    for registry in decode(RegistrySyncPayloads::get().unwrap()) {
        assert_ids_without_a_gap(&registry);
        assert!(
            registry
                .snapshot
                .ids
                .values()
                .all(|name| !name.to_string().starts_with("ironpumpkin:")),
            "{}",
            registry.registry_name
        );
    }
    let manifest =
        std::fs::read_to_string(content::manifest_path(&std::env::current_dir().unwrap())).unwrap();
    assert!(manifest.contains("zeta:block") && !manifest.contains("ironpumpkin:"));

    let slot = |item, ids| {
        let mut bytes = Vec::new();
        ItemStackSerializer::from(ItemStack::new(1, item))
            .write_with_version(&mut bytes, &EncodingKey::new(CURRENT_MC_VERSION, ids))
            .unwrap();
        bytes
    };
    let bedrock = Block::BEDROCK.default_state.id.as_u16();
    for ids in [ContentIds::Display, ContentIds::Real] {
        assert_eq!(block.default_state.id.to_java_network_id(ids), bedrock);
        assert_eq!(block.to_java_network_id(ids), Block::BEDROCK.id.as_u16());
        let mut section = BlockPalette::default();
        section.set(1, 2, 3, block.default_state.id);
        let NetworkPalette::Indirect(values) = section.convert_network(ids).palette else {
            panic!("a section with two states uses an indirect palette");
        };
        assert_eq!(values.len(), 2);
        assert!(values.contains(&bedrock));
        assert_eq!(slot(item, ids), slot(&Item::DEBUG_STICK, ids));
    }
    for (key, id) in [
        (RegistryKey::Block, block.id.as_u16()),
        (RegistryKey::Item, item.id),
    ] {
        for (tag, members) in get_latest_map(key).entries() {
            let sent = dynamic::network_tag_ids(key, tag, members.1, ContentIds::Real);
            assert!(!sent.contains(&id), "{tag}");
        }
    }
    // The client numbers the states of the mod block without a gap for the reserved block.
    let zeta = Block::from_name("zeta:block").unwrap().default_state.id;
    assert_eq!(
        zeta.to_java_network_id(ContentIds::Real),
        BlockStateId::COUNT
    );
}

fn run_case(case: &str) {
    let world = tempfile::tempdir().unwrap();
    let output = Command::new(std::env::current_exe().unwrap())
        .args([TEST_NAME, "--exact", "--nocapture", "--test-threads=1"])
        .env(CASE, case)
        .current_dir(world.path())
        .output()
        .unwrap();
    let log = String::from_utf8_lossy(&output.stderr).into_owned()
        + &String::from_utf8_lossy(&output.stdout);
    assert!(output.status.success(), "case {case} failed:\n{log}");
}

#[test]
fn registry_sync_payloads_decode_to_the_frozen_snapshots() {
    if let Ok(case) = std::env::var(CASE) {
        match case.as_str() {
            "without_content" => without_content(),
            "with_placeholder" => with_placeholder(&std::env::current_dir().unwrap()),
            "reserved_placeholders" => reserved_placeholders(),
            _ => panic!("unknown case {case}"),
        }
        return;
    }
    run_case("without_content");
    run_case("with_placeholder");
}

#[test]
fn reserved_placeholders_are_not_synced() {
    run_case("reserved_placeholders");
}
