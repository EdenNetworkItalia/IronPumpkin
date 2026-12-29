//! The startup content phase.
//!
//! Native mods register their blocks, items, entity types and tags before the first world loads.
//! [`run`] then reads the world's content manifest, registers a placeholder for each listed name
//! that no mod registered, freezes the registry and writes the manifest back. The manifest holds
//! names only: ids are allocated again at every start. A second server in the same process finds
//! the registry frozen: it reuses the frozen tables and fails on a manifest entry they lack.
//!
//! The manifest also keeps the explicit tags of each entry and the mod tags with their declared
//! values, so a placeholder keeps its tags when the mod that defined them is missing.
//!
//! The reserved placeholders [`dynamic::unknown_block`] and [`dynamic::unknown_item`] stand in for
//! saved content that the manifest does not list either. They are the same in every world, so the
//! manifest does not hold them.

pub mod attributes;
pub mod behaviour;
pub mod poi;
pub mod spawn_placements;

use std::collections::{BTreeMap, BTreeSet};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::{Mutex, PoisonError};

use pumpkin_data::dynamic::{
    self, BlockDefinition, BlockPropertyDefinition, ContentKind, ContentTables,
    EntityTypeDefinition, ItemDefinition, RegistryError, TagDefinition,
};
use pumpkin_data::entity::EntityType;
use pumpkin_data::item::Item;
use pumpkin_data::{Block, BlockId, BlockStateId, dynamic_types};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_world::block::state_nbt::unregistered_block_name;
use serde::{Deserialize, Serialize};
use tracing::warn;

use crate::entity::{decoration::display, falling, unread::warn_kept};

/// The manifest format this build reads and writes.
const FORMAT: u32 = 1;

/// The path of the content manifest of the world in `world_path`.
#[must_use]
pub fn manifest_path(world_path: &Path) -> PathBuf {
    world_path.join("ironpumpkin").join("content_registry.json")
}

#[derive(Debug, thiserror::Error)]
pub enum ContentError {
    #[error("cannot read {}: {source}", path.display())]
    Read { path: PathBuf, source: io::Error },
    #[error(
        "cannot parse {}: {message}. Stop the server, then fix the file or restore it from a backup. Without it the server does not know the content of absent mods, and all of it loads as unknown content",
        path.display()
    )]
    Parse { path: PathBuf, message: String },
    #[error(
        "cannot restore the {kind} \"{name}\" from {}: {source}. Fix the entry while the server is stopped. Without the entry, the {kind} loads as unknown content in the whole world",
        path.display()
    )]
    Entry {
        path: PathBuf,
        kind: ContentKind,
        name: String,
        source: RegistryError,
    },
    #[error(
        "cannot start this world: {} lists the {kind} \"{name}\", which the content registry of this process lacks. An earlier server in this process froze the registry, so it cannot add a placeholder. Start the world in a process that registers the content, or fix the entry while the server is stopped",
        path.display()
    )]
    Missing {
        path: PathBuf,
        kind: ContentKind,
        name: String,
    },
    #[error("cannot freeze the content registry: {0}")]
    Freeze(RegistryError),
    #[error("cannot write {}: {source}", path.display())]
    Write { path: PathBuf, source: io::Error },
}

#[derive(Debug, Default, Serialize, Deserialize)]
struct Manifest {
    format: u32,
    #[serde(default)]
    blocks: BTreeMap<String, BlockEntry>,
    #[serde(default)]
    items: BTreeMap<String, DisplayEntry>,
    #[serde(default)]
    entity_types: BTreeMap<String, DisplayEntry>,
    /// The mod tags of each registry with their declared values, generated entries with their
    /// namespace. Members that join through an entry's `tags` are not repeated here.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    block_tags: BTreeMap<String, BTreeSet<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    item_tags: BTreeMap<String, BTreeSet<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    entity_type_tags: BTreeMap<String, BTreeSet<String>>,
}

impl Manifest {
    fn is_empty(&self) -> bool {
        self.blocks.is_empty()
            && self.items.is_empty()
            && self.entity_types.is_empty()
            && self.block_tags.is_empty()
            && self.item_tags.is_empty()
            && self.entity_type_tags.is_empty()
    }
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct BlockEntry {
    /// Property names in name order, values in state layout order.
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    properties: BTreeMap<String, Vec<String>>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    default: BTreeMap<String, String>,
    /// A vanilla block state, for example `minecraft:redstone_lamp[lit=false]`.
    display: String,
    /// The explicit tags of the entry, without the tags of its display entry.
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    tags: BTreeSet<String>,
}

#[derive(Debug, PartialEq, Eq, Serialize, Deserialize)]
struct DisplayEntry {
    display: String,
    #[serde(default, skip_serializing_if = "BTreeSet::is_empty")]
    tags: BTreeSet<String>,
}

/// Runs the content phase for the world in `world_path` and returns the names that got a
/// placeholder.
///
/// The first call in a process registers the placeholders and freezes the registry. A later call,
/// for a second server in the same process, reuses the frozen tables and registers nothing.
///
/// With no custom content and no mod tag it writes nothing, so a vanilla server leaves the world
/// unchanged. An entry that cannot be restored stops the run before the freeze and leaves the
/// manifest as it is, because rewriting it would lose that content. The same holds for an entry
/// that a frozen registry lacks ([`ContentError::Missing`]).
///
/// An absent manifest gives a warning when the world has region files and a sign of mods.
pub fn run(world_path: &Path) -> Result<Vec<(ContentKind, String)>, ContentError> {
    let path = manifest_path(world_path);
    let saved = read_manifest(&path)?;
    let is_absent = saved.is_none();
    let manifest = saved.unwrap_or_default();
    let (tables, placeholders) = if let Some(tables) = dynamic::tables() {
        check_frozen_covers(&path, &manifest, tables)?;
        (tables, Vec::new())
    } else {
        let placeholders = register_placeholders(&path, &manifest)?;
        let tables = dynamic::freeze().map_err(ContentError::Freeze)?;
        warn_block_types_without_block_entity(tables);
        (tables, placeholders)
    };
    let current = manifest_of(tables);
    if is_absent {
        warn_lost_manifest(world_path, &path, &current);
    }
    if !current.is_empty() {
        warn_changed(ContentKind::Block, &manifest.blocks, &current.blocks);
        warn_changed(ContentKind::Item, &manifest.items, &current.items);
        warn_changed(
            ContentKind::EntityType,
            &manifest.entity_types,
            &current.entity_types,
        );
        write_manifest(&path, &current)?;
    }
    Ok(placeholders)
}

/// Warns that the world has chunks but no manifest.
///
/// A world that never had mods has no manifest either, and this phase writes none for it. So the
/// warning needs a sign of mods: registered content, or the folder that only the manifest uses.
fn warn_lost_manifest(world_path: &Path, path: &Path, current: &Manifest) {
    let had_mods = !current.is_empty() || path.parent().is_some_and(Path::exists);
    if had_mods && has_region_files(world_path) {
        warn!(
            "[ironpumpkin] {} is absent, but the world has region files. Content of a mod that is absent now loads as unknown content. If the file existed before, stop the server and restore it from a backup",
            path.display()
        );
    }
}

/// Whether a dimension of the world, in the current or the pre-26.1 layout, has a region file.
fn has_region_files(world_path: &Path) -> bool {
    let children = |folder: PathBuf| {
        std::fs::read_dir(folder)
            .into_iter()
            .flatten()
            .flatten()
            .map(|entry| entry.path())
    };
    std::iter::once(world_path.to_path_buf())
        .chain(children(world_path.join("dimensions")).flat_map(children))
        .any(|dimension| children(dimension.join("region")).next().is_some())
}

fn warn_block_types_without_block_entity(tables: &'static ContentTables) {
    for block in tables.blocks() {
        if let Some(block_type) = dynamic_types::block_type_without_block_entity(block) {
            warn!(
                "[ironpumpkin] the block \"{}\" has the block type \"minecraft:{}\" but not its block entity, so the behaviour of the type finds none: add the block with BlockEntityTypeAddBlocksEvent",
                block.name, block_type.name
            );
        }
    }
}

/// Checks that the frozen tables hold every entry and mod tag of the manifest. The registry takes
/// no placeholder after the freeze, so an entry it lacks stops the run.
fn check_frozen_covers(
    path: &Path,
    manifest: &Manifest,
    tables: &'static ContentTables,
) -> Result<(), ContentError> {
    let missing = |kind: ContentKind, name: String| ContentError::Missing {
        path: path.to_path_buf(),
        kind,
        name,
    };
    if let Some(name) = manifest
        .blocks
        .keys()
        .find(|name| Block::from_name(name).is_none_or(|block| block.id.as_u16() < BlockId::COUNT))
    {
        return Err(missing(ContentKind::Block, name.clone()));
    }
    if let Some(name) = manifest
        .items
        .keys()
        .find(|name| Item::from_registry_key(name).is_none_or(|item| item.id < Item::COUNT))
    {
        return Err(missing(ContentKind::Item, name.clone()));
    }
    if let Some(name) = manifest.entity_types.keys().find(|name| {
        EntityType::from_name(name).is_none_or(|entity_type| entity_type.id < EntityType::COUNT)
    }) {
        return Err(missing(ContentKind::EntityType, name.clone()));
    }
    let tags = [
        (ContentKind::Block, &manifest.block_tags),
        (ContentKind::Item, &manifest.item_tags),
        (ContentKind::EntityType, &manifest.entity_type_tags),
    ];
    for (kind, saved) in tags {
        let registered = tables.mod_tags(kind);
        if let Some(name) = saved.keys().find(|name| !registered.contains_key(*name)) {
            return Err(missing(kind, format!("#{name}")));
        }
    }
    Ok(())
}

/// Warns once per name that a mod registers differently from the manifest.
fn warn_changed<T: PartialEq>(
    kind: ContentKind,
    saved: &BTreeMap<String, T>,
    current: &BTreeMap<String, T>,
) {
    for (name, entry) in saved {
        if current.get(name).is_some_and(|current| current != entry)
            && !dynamic::is_placeholder(kind, name)
        {
            warn!(
                "[ironpumpkin] the {kind} \"{name}\" in the content manifest differs from what its mod registers: the mod's version wins and the manifest entry is rewritten"
            );
        }
    }
}

/// `None` when the file does not exist.
fn read_manifest(path: &Path) -> Result<Option<Manifest>, ContentError> {
    let text = match std::fs::read_to_string(path) {
        Ok(text) => text,
        Err(err) if err.kind() == io::ErrorKind::NotFound => return Ok(None),
        Err(source) => {
            return Err(ContentError::Read {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    let parse = |message: String| ContentError::Parse {
        path: path.to_path_buf(),
        message,
    };
    let manifest: Manifest = serde_json::from_str(&text).map_err(|err| parse(err.to_string()))?;
    if manifest.format != FORMAT {
        return Err(parse(format!(
            "unknown format {}, this server reads format {FORMAT}",
            manifest.format
        )));
    }
    Ok(Some(manifest))
}

/// Registers a placeholder for each manifest entry that no mod registered.
fn register_placeholders(
    path: &Path,
    manifest: &Manifest,
) -> Result<Vec<(ContentKind, String)>, ContentError> {
    let tags = [
        (ContentKind::Block, &manifest.block_tags),
        (ContentKind::Item, &manifest.item_tags),
        (ContentKind::EntityType, &manifest.entity_type_tags),
    ];
    for (kind, tags) in tags {
        for (name, values) in tags {
            if dynamic::is_tag_registered(kind, name) {
                continue;
            }
            dynamic::register_tag(TagDefinition {
                kind,
                name: name.clone(),
                values: values.iter().cloned().collect(),
            })
            .map_err(|source| ContentError::Entry {
                path: path.to_path_buf(),
                kind,
                name: format!("#{name}"),
                source,
            })?;
            warn!(
                "[ironpumpkin] {kind} tag \"{name}\" is in the content manifest but no mod registers it: it keeps its saved members"
            );
        }
    }

    let mut placeholders = Vec::new();
    let mut restore = |kind: ContentKind,
                       name: &String,
                       register: &dyn Fn() -> Result<(), RegistryError>|
     -> Result<(), ContentError> {
        if dynamic::is_registered(kind, name) {
            return Ok(());
        }
        register().map_err(|source| ContentError::Entry {
            path: path.to_path_buf(),
            kind,
            name: name.clone(),
            source,
        })?;
        warn!(
            "[ironpumpkin] {kind} \"{name}\" is in the content manifest but no mod registers it: it loads as a placeholder"
        );
        placeholders.push((kind, name.clone()));
        Ok(())
    };
    for (name, entry) in &manifest.blocks {
        restore(ContentKind::Block, name, &|| {
            dynamic::register_placeholder_block(block_definition(name, entry)?)
        })?;
    }
    for (name, entry) in &manifest.items {
        restore(ContentKind::Item, name, &|| {
            let display =
                item_display(&entry.display).ok_or_else(|| not_vanilla(ContentKind::Item, name))?;
            dynamic::register_placeholder_item(ItemDefinition {
                name: name.clone(),
                display,
                block: None,
                tags: entry.tags.iter().cloned().collect(),
            })
        })?;
    }
    for (name, entry) in &manifest.entity_types {
        restore(ContentKind::EntityType, name, &|| {
            let display = entity_type_display(&entry.display)
                .ok_or_else(|| not_vanilla(ContentKind::EntityType, name))?;
            dynamic::register_placeholder_entity_type(EntityTypeDefinition {
                name: name.clone(),
                display,
                dimensions: None,
                eye_height: None,
                tags: entry.tags.iter().cloned().collect(),
            })
        })?;
    }
    Ok(placeholders)
}

fn not_vanilla(kind: ContentKind, name: &str) -> RegistryError {
    RegistryError::DisplayNotVanilla {
        kind,
        name: name.to_string(),
    }
}

fn block_definition(name: &str, entry: &BlockEntry) -> Result<BlockDefinition, RegistryError> {
    let display =
        block_display(&entry.display).ok_or_else(|| not_vanilla(ContentKind::Block, name))?;
    let properties = entry
        .properties
        .iter()
        .map(|(property, values)| BlockPropertyDefinition {
            name: property.clone(),
            values: values.clone(),
            // A missing default fails the registry's check, like any value not in `values`.
            default: entry.default.get(property).cloned().unwrap_or_default(),
        })
        .collect();
    Ok(BlockDefinition {
        name: name.to_string(),
        display,
        properties,
        tags: entry.tags.iter().cloned().collect(),
    })
}

/// Parses `minecraft:name[key=value,...]` into a vanilla block state.
fn block_display(display: &str) -> Option<BlockStateId> {
    let (name, properties) = match display.split_once('[') {
        Some((name, rest)) => (name, rest.strip_suffix(']')?),
        None => (display, ""),
    };
    let block = Block::from_name(name).filter(|block| block.id.as_u16() < BlockId::COUNT)?;
    let props: Vec<(&str, &str)> = properties
        .split(',')
        .filter(|pair| !pair.is_empty())
        .map(|pair| pair.split_once('='))
        .collect::<Option<_>>()?;
    if props.is_empty() {
        return Some(block.default_state.id);
    }
    // `Block::from_properties` keeps the default for a value the block does not have, and the file
    // is edited by hand: search the states, so a display that names no state is rejected.
    block.states.iter().map(|state| state.id).find(|&id| {
        block.string_properties(id).is_some_and(|values| {
            props
                .iter()
                .all(|pair| values.iter().any(|value| value == pair))
        })
    })
}

fn item_display(display: &str) -> Option<&'static Item> {
    Item::from_registry_key(display).filter(|item| item.id < Item::COUNT)
}

fn entity_type_display(display: &str) -> Option<&'static EntityType> {
    EntityType::from_name(display.strip_prefix("minecraft:").unwrap_or(display))
        .filter(|entity_type| entity_type.id < EntityType::COUNT)
}

fn state_string(id: BlockStateId) -> String {
    let block = id.to_block();
    let mut text = dynamic::namespaced_name(block.name).into_owned();
    if let Some(properties) = block.string_properties(id) {
        let pairs: Vec<String> = properties
            .into_iter()
            .map(|(key, value)| format!("{key}={value}"))
            .collect();
        text.push('[');
        text.push_str(&pairs.join(","));
        text.push(']');
    }
    text
}

fn manifest_of(tables: &'static ContentTables) -> Manifest {
    let blocks = tables
        .blocks()
        .iter()
        .zip(tables.block_properties())
        .filter(|(block, _)| block.name != dynamic::UNKNOWN_BLOCK)
        .map(|(block, properties)| {
            let default = block
                .string_properties(block.default_state.id)
                .map(|props| {
                    props
                        .into_iter()
                        .map(|(key, value)| (key.to_string(), value.to_string()))
                        .collect()
                })
                .unwrap_or_default();
            let entry = BlockEntry {
                properties: properties
                    .iter()
                    .map(|property| {
                        let values = property.values.iter().map(|v| (*v).to_string()).collect();
                        (property.name.to_string(), values)
                    })
                    .collect(),
                default,
                display: state_string(block.default_state.id.display_state()),
                tags: tables.explicit_tags(ContentKind::Block, block.name).clone(),
            };
            (block.name.to_string(), entry)
        })
        .collect();
    let items = tables
        .items()
        .iter()
        .filter(|item| item.registry_key != dynamic::UNKNOWN_ITEM)
        .map(|item| {
            let display = Item::from_id(item.to_java_network_id(dynamic::ContentIds::Display))
                .unwrap_or(&Item::AIR);
            let display = dynamic::namespaced_name(display.registry_key).into_owned();
            let tags = tables
                .explicit_tags(ContentKind::Item, item.registry_key)
                .clone();
            (
                item.registry_key.to_string(),
                DisplayEntry { display, tags },
            )
        })
        .collect();
    let entity_types = tables
        .entity_types()
        .iter()
        .map(|entity_type| {
            let display = dynamic::namespaced_name(entity_type.display_type().resource_name);
            let display = display.into_owned();
            let tags = tables
                .explicit_tags(ContentKind::EntityType, entity_type.resource_name)
                .clone();
            (
                entity_type.resource_name.to_string(),
                DisplayEntry { display, tags },
            )
        })
        .collect();
    Manifest {
        format: FORMAT,
        blocks,
        items,
        entity_types,
        block_tags: tables.mod_tags(ContentKind::Block).clone(),
        item_tags: tables.mod_tags(ContentKind::Item).clone(),
        entity_type_tags: tables.mod_tags(ContentKind::EntityType).clone(),
    }
}

/// Writes a temporary file and renames it, so a crash never leaves a truncated manifest.
fn write_manifest(path: &Path, manifest: &Manifest) -> Result<(), ContentError> {
    let error = |source| ContentError::Write {
        path: path.to_path_buf(),
        source,
    };
    let text = serde_json::to_string_pretty(manifest)
        .map_err(io::Error::other)
        .map_err(error)?
        + "\n";
    if let Some(dir) = path.parent() {
        std::fs::create_dir_all(dir).map_err(error)?;
    }
    let temporary = path.with_extension("json.tmp");
    match std::fs::remove_file(&temporary) {
        Err(err) if err.kind() != io::ErrorKind::NotFound => return Err(error(err)),
        _ => {}
    }
    let mut file = std::fs::File::create(&temporary).map_err(error)?;
    file.write_all(text.as_bytes()).map_err(error)?;
    // The rename must not land before the data, or a crash leaves an empty manifest.
    file.sync_all().map_err(error)?;
    drop(file);
    std::fs::rename(&temporary, path).map_err(error)
}

/// Whether this server cannot spawn a saved entity record.
///
/// Its type is a placeholder, is not registered, or is absent, or it is nothing but a block whose
/// mod is absent. Such a record stays in its chunk's saved data and is written back unchanged, so
/// the entity works again when its mod returns.
#[must_use]
pub fn is_inactive_record(record: &NbtCompound) -> bool {
    record
        .get_string("id")
        .and_then(EntityType::from_name)
        .is_none_or(|entity_type| {
            entity_type.is_placeholder() || absent_block(entity_type, record).is_some()
        })
}

/// The block of a falling block or a block display, when that block is not registered. Without its
/// state such an entity is another one: sand, or air.
fn absent_block<'a>(entity_type: &EntityType, record: &'a NbtCompound) -> Option<&'a str> {
    let key = if entity_type.id == EntityType::FALLING_BLOCK.id {
        falling::BLOCK_STATE
    } else if entity_type.id == EntityType::BLOCK_DISPLAY.id {
        display::BLOCK_STATE
    } else {
        return None;
    };
    unregistered_block_name(record.get(key)?)
}

/// The unregistered entity types that [`warn_unregistered_type`] has reported.
static REPORTED_TYPES: Mutex<BTreeSet<String>> = Mutex::new(BTreeSet::new());

/// Warns once per entity type, or once per absent block of a known type. The start reports the
/// placeholder types.
pub(crate) fn warn_unregistered_type(record: &NbtCompound) {
    let id = record.get_string("id").unwrap_or_default();
    let position = || -> Vec<f64> {
        record
            .get_list("Pos")
            .unwrap_or_default()
            .iter()
            .filter_map(NbtTag::as_numeric_double)
            .collect()
    };
    if let Some(entity_type) = EntityType::from_name(id) {
        if let Some(block) = absent_block(entity_type, record) {
            warn_kept("block", block, format!("the {id} at {:?}", position()));
        }
        return;
    }
    if !REPORTED_TYPES
        .lock()
        .unwrap_or_else(PoisonError::into_inner)
        .insert(id.to_owned())
    {
        return;
    }
    let position = position();
    warn!(
        "[ironpumpkin] entity type \"{id}\" is not registered: the entity at {position:?} stays in the save, inactive. Other entities of this type are not logged"
    );
}

/// Takes the records to spawn out of an entity chunk's saved data when the chunk goes live. The
/// inactive records stay: see [`is_inactive_record`].
pub fn take_spawnable_records(data: &mut Vec<NbtCompound>) -> Vec<NbtCompound> {
    let (inactive, spawnable) = std::mem::take(data)
        .into_iter()
        .partition(is_inactive_record);
    *data = inactive;
    for record in data.iter() {
        warn_unregistered_type(record);
    }
    spawnable
}

/// Rebuilds the saved data of a live entity chunk from the records of its live entities. The
/// inactive records stay.
pub fn rebuild_live_records(data: &mut Vec<NbtCompound>, fresh: Vec<NbtCompound>) {
    data.retain(is_inactive_record);
    data.extend(fresh);
}
