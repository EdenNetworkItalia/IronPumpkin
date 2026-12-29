//! Data pack tags, merged and resolved the way vanilla's `TagLoader` does, with the `remove` list
//! of `NeoForge` and the entries and tags of mods.

use std::collections::{BTreeMap, HashMap, HashSet};
use std::ffi::OsStr;
use std::fmt;
use std::fs;
use std::path::Path;

use pumpkin_data::Block;
use pumpkin_data::attributes::Attributes;
use pumpkin_data::block_properties::BLOCK_ENTITY_TYPES;
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::dynamic::{self, namespaced_name};
use pumpkin_data::dynamic_registries;
use pumpkin_data::effect::StatusEffect;
use pumpkin_data::entity::EntityType;
use pumpkin_data::fluid::Fluid;
use pumpkin_data::game_event::GameEvent;
use pumpkin_data::item::Item;
use pumpkin_data::loaded_tags::ResolvedTag;
use pumpkin_data::map_decoration::MapDecorationType;
use pumpkin_data::particle::Particle;
use pumpkin_data::poi_type::PoiType;
use pumpkin_data::potion::Potion;
use pumpkin_data::sound::Sound;
use pumpkin_data::statistic::CustomStatistic;
use pumpkin_data::tag::{RegistryKey, built_in_elements, get_latest_map};
use pumpkin_data::villager::{VillagerProfession, VillagerType};
use pumpkin_util::identifier::{Identifier, IdentifierError};
use serde::Deserialize;
use tracing::error;

use super::dynamic_registry_manager::DynamicRegistryManager;

/// One entry of a tag file (vanilla `TagEntry`).
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(try_from = "TagFileEntry")]
struct TagEntry {
    /// The full id.
    id: String,
    tag: bool,
    required: bool,
}

impl TagEntry {
    /// From vanilla's `TagEntry.toString` form, as the built-in tags keep their entries.
    fn from_built_in(text: &str) -> Self {
        let (id, required) = text
            .strip_suffix('?')
            .map_or((text, true), |id| (id, false));
        let (id, tag) = split_tag(id);
        Self {
            id: id.to_owned(),
            tag,
            required,
        }
    }
}

/// `id` without `#`, and whether it had one.
fn split_tag(id: &str) -> (&str, bool) {
    id.strip_prefix('#').map_or((id, false), |id| (id, true))
}

impl fmt::Display for TagEntry {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        if self.tag {
            f.write_str("#")?;
        }
        f.write_str(&self.id)?;
        if !self.required {
            f.write_str("?")?;
        }
        Ok(())
    }
}

#[derive(Deserialize)]
struct TagFile {
    values: Vec<TagEntry>,
    #[serde(default)]
    replace: bool,
    /// `NeoForge`: the entries that the file takes out of the tag.
    #[serde(default)]
    remove: Vec<TagEntry>,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum TagFileEntry {
    Id(String),
    Full {
        id: String,
        #[serde(default = "required_by_default")]
        required: bool,
    },
}

const fn required_by_default() -> bool {
    true
}

impl TryFrom<TagFileEntry> for TagEntry {
    type Error = IdentifierError;

    fn try_from(entry: TagFileEntry) -> Result<Self, IdentifierError> {
        let (id, required) = match entry {
            TagFileEntry::Id(id) => (id, true),
            TagFileEntry::Full { id, required } => (id, required),
        };
        let (id, tag) = split_tag(&id);
        Ok(Self {
            id: Identifier::parse(id)?.to_string(),
            tag,
            required,
        })
    }
}

struct EntryWithSource {
    entry: TagEntry,
    source: String,
    remove: bool,
}

impl EntryWithSource {
    fn new(entry: TagEntry, source: &str) -> Self {
        Self {
            entry,
            source: source.to_owned(),
            remove: false,
        }
    }
}

impl fmt::Display for EntryWithSource {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{} (from {})", self.entry, self.source)
    }
}

/// A tag file of a pack.
#[derive(Default)]
struct PackTagFile {
    tag: String,
    replace: bool,
    entries: Vec<EntryWithSource>,
}

/// The tag files of the loaded packs, per registry, in load order.
#[derive(Default)]
pub struct PackTags {
    files: HashMap<RegistryKey, Vec<PackTagFile>>,
    /// Function tags (vanilla `ServerFunctionLibrary`); `functions` is the pre-1.21 directory.
    functions: Vec<PackTagFile>,
    /// The files of registries without built-in tags, by directory.
    others: HashMap<String, Vec<PackTagFile>>,
}

/// Tags whose entries are known by name only: by registry directory, then by tag, as full ids.
pub type NamedTags = HashMap<String, BTreeMap<String, Vec<String>>>;

impl PackTags {
    /// Reads the tag files under a pack namespace's `tags` directory. Returns how many it read.
    pub fn load_dir(&mut self, namespace: &str, tags_dir: &Path, source: &str) -> usize {
        let mut loaded = 0;
        for registry in RegistryKey::ALL {
            let dir = tags_dir.join(tag_dir(*registry));
            if dir.is_dir() {
                let files = self.files.entry(*registry).or_default();
                loaded += read_tag_dir(files, namespace, &dir, &dir, source);
            }
        }
        for sub in ["function", "functions"] {
            let dir = tags_dir.join(sub);
            if dir.is_dir() {
                loaded += read_tag_dir(&mut self.functions, namespace, &dir, &dir, source);
            }
        }
        for name in other_registry_dirs(tags_dir) {
            let dir = tags_dir.join(&name);
            let files = self.others.entry(name).or_default();
            loaded += read_tag_dir(files, namespace, &dir, &dir, source);
        }
        loaded
    }

    /// Resolves the tags of the registries without a [`RegistryKey`], to entry names. The
    /// entries are not checked against the registry.
    #[must_use]
    pub fn resolve_by_name(&mut self) -> NamedTags {
        let entry_names = |builders: &HashMap<String, Vec<EntryWithSource>>| {
            build(builders, |_| Some(()))
                .into_iter()
                .map(|(tag, members)| (tag, members.into_iter().map(|(id, ())| id).collect()))
                .collect()
        };
        let mut tags = NamedTags::new();
        for (registry, files) in std::mem::take(&mut self.others) {
            tags.insert(registry, entry_names(&merge(HashMap::new(), files)));
        }
        tags
    }

    /// Resolves the function tags against the functions that `exists`, to full function ids.
    #[must_use]
    pub fn resolve_functions(
        &mut self,
        exists: impl Fn(&str) -> bool,
    ) -> HashMap<String, Vec<String>> {
        let builders = merge(HashMap::new(), std::mem::take(&mut self.functions));
        build(&builders, |id| exists(id).then_some(()))
            .into_iter()
            .map(|(tag, members)| (tag, members.into_iter().map(|(id, ())| id).collect()))
            .collect()
    }

    /// Resolves the tags of every registry some pack has tag files for, starting from the
    /// built-in ones. Registries that are left out keep their built-in tags.
    #[must_use]
    pub fn resolve(
        self,
        registries: &DynamicRegistryManager,
    ) -> HashMap<RegistryKey, BTreeMap<String, ResolvedTag>> {
        let mut resolved = HashMap::new();
        for (registry, files) in self.files {
            let builders = merge(built_in_builders(registry), files);
            let tags = build(&builders, |id| element_id(registry, id, registries))
                .into_iter()
                .map(|(tag, members)| (tag, resolved_tag(members)))
                .collect();
            resolved.insert(registry, tags);
        }
        resolved
    }
}

/// The folder of the tags of `registry` under `tags` (vanilla `Registries.tagsDirPath`).
const fn tag_dir(registry: RegistryKey) -> &'static str {
    match registry {
        RegistryKey::WorldgenConfiguredFeature => "worldgen/feature",
        _ => registry.identifier_string(),
    }
}

/// The data pack registries of vanilla without a [`RegistryKey`] and outside `worldgen`. Their
/// ids can hold a `/`, so a folder under one of them is a part of a tag name.
const VANILLA_NAME_ONLY: [&str; 11] = [
    "advancement",
    "context_float_provider",
    "context_int_provider",
    "enchantment_provider",
    "item_modifier",
    "loot_table",
    "predicate",
    "recipe",
    "slot_source",
    "trade_set",
    "trial_spawner",
];

/// The folders under `tags_dir` of the registries without a [`RegistryKey`]: `<path>` and
/// `worldgen/<path>` of vanilla, and `<namespace>/<path>` of a mod, as the `NeoForge` patch of
/// `Registries.tagsDirPath` places it. A first folder with tag files of its own is a registry.
fn other_registry_dirs(tags_dir: &Path) -> Vec<String> {
    let entries = |dir: &Path| {
        fs::read_dir(dir)
            .into_iter()
            .flatten()
            .flatten()
            .filter_map(|entry| Some((entry.file_name().into_string().ok()?, entry.path())))
    };
    let dirs = |dir: &Path| {
        entries(dir)
            .filter(|(_, path)| path.is_dir())
            .map(|(name, _)| name)
            .collect::<Vec<_>>()
    };
    let has_files = |dir: &Path| entries(dir).any(|(_, path)| !path.is_dir());
    let mut registries: Vec<String> = dirs(&tags_dir.join("worldgen"))
        .into_iter()
        .map(|name| format!("worldgen/{name}"))
        .collect();
    for name in dirs(tags_dir) {
        // The folders under a `RegistryKey` folder are parts of its tag names.
        if matches!(name.as_str(), "worldgen" | "function" | "functions")
            || RegistryKey::from_string(&name).is_some()
        {
            continue;
        }
        let dir = tags_dir.join(&name);
        if VANILLA_NAME_ONLY.contains(&name.as_str()) || has_files(&dir) {
            registries.push(name);
        } else {
            registries.extend(dirs(&dir).into_iter().map(|sub| format!("{name}/{sub}")));
        }
    }
    registries.retain(|name| RegistryKey::from_string(name).is_none());
    registries
}

/// Reads the tag files under `dir`, in path order. Returns how many it read.
fn read_tag_dir(
    files: &mut Vec<PackTagFile>,
    namespace: &str,
    base_dir: &Path,
    dir: &Path,
    source: &str,
) -> usize {
    let Ok(entries) = fs::read_dir(dir) else {
        return 0;
    };
    let mut paths: Vec<_> = entries.flatten().map(|entry| entry.path()).collect();
    paths.sort();
    let mut loaded = 0;
    for path in paths {
        if path.is_dir() {
            loaded += read_tag_dir(files, namespace, base_dir, &path, source);
            continue;
        }
        if path.extension().is_none_or(|ext| ext != "json") {
            continue;
        }
        // Joined by component: a `\` in a Unix file name is no separator.
        let Some(name) = path.strip_prefix(base_dir).ok().and_then(|rel| {
            let rel = rel.with_extension("");
            let parts: Option<Vec<&str>> = rel.iter().map(OsStr::to_str).collect();
            parts.map(|parts| parts.join("/"))
        }) else {
            continue;
        };
        let tag = match Identifier::new(namespace.to_owned(), name) {
            Ok(tag) => tag.to_string(),
            Err(e) => {
                error!("Ignoring {} in data pack {source}: {e}", path.display());
                continue;
            }
        };
        let json = super::read_json_file(&path)
            .map_err(|e| e.to_string())
            .and_then(|content| {
                serde_json::from_str::<serde_json::Value>(&content).map_err(|e| e.to_string())
            });
        let file = json.and_then(|json| {
            TagFile::deserialize(json).map_err(|e| {
                // Vanilla has the tag by now, only without this file's entries.
                files.push(PackTagFile {
                    tag: tag.clone(),
                    ..PackTagFile::default()
                });
                e.to_string()
            })
        });
        match file {
            Ok(file) => {
                // NeoForge makes every removal optional (`TagLoader.load`).
                let removals = file.remove.into_iter().map(|entry| EntryWithSource {
                    remove: true,
                    ..EntryWithSource::new(
                        TagEntry {
                            required: false,
                            ..entry
                        },
                        source,
                    )
                });
                let entries = file
                    .values
                    .into_iter()
                    .map(|entry| EntryWithSource::new(entry, source))
                    .chain(removals)
                    .collect();
                files.push(PackTagFile {
                    tag,
                    replace: file.replace,
                    entries,
                });
                loaded += 1;
            }
            Err(e) => error!(
                "Couldn't read tag list {tag} from {} in data pack {source}: {e}",
                path.display()
            ),
        }
    }
    loaded
}

/// The built-in tags of `registry`, as builders with their file's entries, then what mods add.
fn built_in_builders(registry: RegistryKey) -> HashMap<String, Vec<EntryWithSource>> {
    let mut builders: HashMap<String, Vec<EntryWithSource>> = get_latest_map(registry)
        .values()
        .map(|tag| {
            let entries = tag
                .built_in_entries()
                .iter()
                .map(|entry| EntryWithSource::new(TagEntry::from_built_in(entry), "vanilla"))
                .collect();
            (tag.name().to_owned(), entries)
        })
        .collect();
    for (tag, members) in dynamic::mod_tag_members(registry) {
        let entries = builders.entry(tag.to_owned()).or_default();
        entries.extend(
            members
                .into_iter()
                .filter_map(|id| dynamic::entry_name(registry, id))
                .map(|name| {
                    EntryWithSource::new(TagEntry::from_built_in(&namespaced_name(name)), "mods")
                }),
        );
    }
    builders
}

/// Adds the pack files to `builders` in load order; `replace` drops what came before.
fn merge(
    mut builders: HashMap<String, Vec<EntryWithSource>>,
    files: Vec<PackTagFile>,
) -> HashMap<String, Vec<EntryWithSource>> {
    for file in files {
        let entries = builders.entry(file.tag).or_default();
        if file.replace {
            entries.clear();
        }
        entries.extend(file.entries);
    }
    builders
}

/// A tag's members as the client and gameplay read them: vanilla names without `minecraft:`.
fn resolved_tag(members: Vec<(String, u16)>) -> ResolvedTag {
    let mut tag = ResolvedTag::default();
    for (id, element) in members {
        tag.values.push(
            id.strip_prefix("minecraft:")
                .map_or_else(|| id.clone(), str::to_owned),
        );
        tag.ids.push(element);
    }
    tag
}

/// Builds every tag after the tags it names (vanilla `TagLoader.build` with
/// `DependencySorter`). A tag missing a required entry is logged and left out, and so is every
/// tag that requires it.
/// Members are full ids with what `element` found for them, in entry order.
fn build<T: Copy>(
    builders: &HashMap<String, Vec<EntryWithSource>>,
    element: impl Fn(&str) -> Option<T>,
) -> BTreeMap<String, Vec<(String, T)>> {
    let mut names: Vec<&str> = builders.keys().map(String::as_str).collect();
    names.sort_unstable();
    let dependencies = acyclic_dependencies(&names, builders);
    let mut built = BTreeMap::new();
    for name in build_order(&names, &dependencies) {
        if let Some(entries) = builders.get(name) {
            build_tag(name, entries, &element, &mut built);
        }
    }
    built
}

/// Every tag after its `dependencies`. Not recursive, so no nesting overflows the stack.
fn build_order<'a>(
    names: &[&'a str],
    dependencies: &HashMap<&'a str, Vec<&'a str>>,
) -> Vec<&'a str> {
    let mut order = Vec::with_capacity(names.len());
    let mut visited = HashSet::new();
    let mut open = Vec::new();
    for &name in names {
        open.push((name, false));
        while let Some((name, dependencies_done)) = open.pop() {
            if dependencies_done {
                order.push(name);
            } else if visited.insert(name) {
                open.push((name, true));
                open.extend(
                    dependencies
                        .get(name)
                        .into_iter()
                        .flatten()
                        .map(|&dependency| (dependency, false)),
                );
            }
        }
    }
    order
}

/// The tags each tag is built after. A reference that closes a cycle is left out; required ones
/// go first, so an optional one never displaces them (vanilla
/// `DependencySorter.orderByDependencies`).
fn acyclic_dependencies<'a>(
    names: &[&'a str],
    builders: &'a HashMap<String, Vec<EntryWithSource>>,
) -> HashMap<&'a str, Vec<&'a str>> {
    let references = references(names, builders);
    if is_acyclic(names, &references) {
        return references;
    }
    let mut dependencies: HashMap<&str, Vec<&str>> = HashMap::new();
    for required in [true, false] {
        for &name in names {
            for e in &builders[name] {
                if e.entry.tag
                    && e.entry.required == required
                    && let Some((dependency, _)) = builders.get_key_value(&e.entry.id)
                    && !depends_on(&dependencies, dependency, name)
                {
                    dependencies.entry(name).or_default().push(dependency);
                }
            }
        }
    }
    dependencies
}

/// Every tag the entries of each tag name.
fn references<'a>(
    names: &[&'a str],
    builders: &'a HashMap<String, Vec<EntryWithSource>>,
) -> HashMap<&'a str, Vec<&'a str>> {
    let mut references: HashMap<&str, Vec<&str>> = HashMap::new();
    for &name in names {
        for e in &builders[name] {
            if e.entry.tag
                && let Some((reference, _)) = builders.get_key_value(&e.entry.id)
            {
                references.entry(name).or_default().push(reference);
            }
        }
    }
    references
}

/// Whether no reference closes a cycle, found in one pass instead of one walk per reference.
fn is_acyclic(names: &[&str], references: &HashMap<&str, Vec<&str>>) -> bool {
    let order = build_order(names, references);
    let positions: HashMap<&str, usize> = order.iter().zip(0..).map(|(&n, i)| (n, i)).collect();
    references.iter().all(|(name, references)| {
        references
            .iter()
            .all(|reference| positions[reference] < positions[name])
    })
}

/// Whether `from` is `on`, or is built after it through any number of tags.
fn depends_on(dependencies: &HashMap<&str, Vec<&str>>, from: &str, on: &str) -> bool {
    let mut seen = HashSet::new();
    let mut open = vec![from];
    while let Some(name) = open.pop() {
        if name == on {
            return true;
        }
        if seen.insert(name) {
            open.extend(dependencies.get(name).into_iter().flatten());
        }
    }
    false
}

fn build_tag<T: Copy>(
    name: &str,
    entries: &[EntryWithSource],
    element: &impl Fn(&str) -> Option<T>,
    built: &mut BTreeMap<String, Vec<(String, T)>>,
) {
    let mut tag: Vec<(String, T)> = Vec::new();
    let mut added = HashSet::new();
    let mut missing = Vec::new();
    for e in entries {
        let mut add = |id: &str, element: T| {
            if e.remove {
                if added.remove(id) {
                    tag.retain(|(member, _)| member != id);
                }
            } else if added.insert(id.to_owned()) {
                tag.push((id.to_owned(), element));
            }
        };
        let found = if e.entry.tag {
            built.get(&e.entry.id).map(|dependency| {
                for (id, element) in dependency {
                    add(id, *element);
                }
            })
        } else {
            element(&e.entry.id).map(|element| add(&e.entry.id, element))
        };
        if found.is_none() && e.entry.required {
            missing.push(e.to_string());
        }
    }
    if missing.is_empty() {
        built.insert(name.to_owned(), tag);
    } else {
        error!(
            "Couldn't load tag {name} as it is missing following references: {}",
            missing.join(", ")
        );
    }
}

/// The id of the element `id` (full) of `registry`: the one that the registry sync and the
/// packets use.
fn element_id(registry: RegistryKey, id: &str, registries: &DynamicRegistryManager) -> Option<u16> {
    let vanilla = || id.strip_prefix("minecraft:");
    match registry {
        // These hold the entries of mods too.
        RegistryKey::Block => Block::from_name(id).map(|block| block.id.as_u16()),
        RegistryKey::Item => Item::from_registry_key(id).map(|item| item.id),
        RegistryKey::EntityType => EntityType::from_name(id).map(|entity| entity.id),
        RegistryKey::Attribute => Attributes::from_name(id).map(|attribute| attribute.id.into()),
        RegistryKey::DataComponentType => DataComponent::try_from_name(id)
            .map(|component| component.to_id().into())
            .or_else(|| dynamic_registries::data_component_type_by_name(id).map(|entry| entry.id)),
        RegistryKey::MobEffect => {
            StatusEffect::from_minecraft_name(id).map(|effect| effect.id.into())
        }
        RegistryKey::SoundEvent => vanilla()
            .and_then(Sound::from_name)
            .map(|sound| sound as u16)
            .or_else(|| dynamic_registries::sound_event_by_name(id).map(|entry| entry.id)),
        RegistryKey::BlockEntityType => {
            let name = vanilla()?;
            let index = BLOCK_ENTITY_TYPES.iter().position(|&entry| entry == name)?;
            u16::try_from(index).ok()
        }
        RegistryKey::CustomStat => CustomStatistic::from_registry_key(vanilla()?)
            .and_then(|stat| u16::try_from(stat as i32).ok()),
        RegistryKey::Fluid => Fluid::from_registry_key(vanilla()?).map(|fluid| fluid.id),
        RegistryKey::GameEvent => GameEvent::from_name(vanilla()?).map(|event| event as u16),
        RegistryKey::MapDecorationType => MapDecorationType::from_name(vanilla()?)
            .and_then(|decoration| u16::try_from(decoration.id).ok()),
        RegistryKey::ParticleType => Particle::from_name(vanilla()?).map(|p| p.to_id()),
        RegistryKey::Potion => Potion::from_name(vanilla()?).map(|potion| u16::from(potion.id)),
        RegistryKey::PointOfInterestType => {
            PoiType::from_name(vanilla()?).map(|poi| u16::from(poi.id()))
        }
        RegistryKey::VillagerProfession => VillagerProfession::from_name(vanilla()?)
            .and_then(|profession| u16::try_from(profession as i32).ok()),
        RegistryKey::VillagerType => {
            VillagerType::from_name(vanilla()?).and_then(|kind| u16::try_from(kind as i32).ok())
        }
        _ => data_pack_element_id(registry, id, registries),
    }
}

/// The id of an element of a data pack registry. The generated entries of a registry that no
/// client gets come first, then those of the packs.
fn data_pack_element_id(
    registry: RegistryKey,
    id: &str,
    registries: &DynamicRegistryManager,
) -> Option<u16> {
    let built_in = built_in_elements(registry);
    if let Some(name) = id.strip_prefix("minecraft:")
        && let Ok(index) = built_in.binary_search(&name)
    {
        return u16::try_from(index).ok();
    }
    let pack = |registry_id: &str| registries.get_raw_id(registry_id, id);
    let raw = pack(&format!("minecraft:{}", registry.identifier_string())).or_else(|| {
        // The packs can name the folder of configured features in both ways.
        (registry == RegistryKey::WorldgenConfiguredFeature)
            .then(|| pack("minecraft:worldgen/feature"))
            .flatten()
    })?;
    u16::try_from(built_in.len() + usize::try_from(raw).ok()?).ok()
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::BlockId;
    use pumpkin_data::tag::{self, Taggable};

    fn entries(source: &str, entries: &[&str]) -> Vec<EntryWithSource> {
        entries
            .iter()
            .map(|e| EntryWithSource::new(TagEntry::from_built_in(e), source))
            .collect()
    }

    fn pack_file(dir: &Path, registry: &str, tag: &str, json: &str) {
        let path = dir.join(registry).join(format!("{tag}.json"));
        fs::create_dir_all(path.parent().expect("tag file has a parent")).expect("create dir");
        fs::write(path, json).expect("write tag file");
    }

    #[test]
    fn resolving_the_built_in_tags_gives_the_generated_members() {
        let registries = DynamicRegistryManager::default();
        for &registry in RegistryKey::ALL {
            let builders: HashMap<String, Vec<EntryWithSource>> = get_latest_map(registry)
                .values()
                .map(|tag| {
                    let texts = tag.built_in_entries();
                    let texts: Vec<&str> = texts.iter().map(AsRef::as_ref).collect();
                    (tag.name().to_owned(), entries("vanilla", &texts))
                })
                .collect();
            let built = build(&builders, |id| element_id(registry, id, &registries));
            for tag in get_latest_map(registry).values() {
                let resolved: Option<Vec<u16>> = built
                    .get(tag.name())
                    .map(|members| members.iter().map(|&(_, id)| id).collect());
                assert_eq!(
                    resolved.as_deref(),
                    Some(tag.built_in_ids()),
                    "{} of {registry:?}",
                    tag.name()
                );
            }
        }
    }

    #[test]
    fn a_pack_extends_the_tags_that_include_the_tag_it_changes() {
        let dir = tempfile::tempdir().expect("tempdir");
        // `minecraft:undead` includes `#minecraft:skeletons`.
        pack_file(
            dir.path(),
            "entity_type",
            "skeletons",
            r#"{"values": ["minecraft:zombie"]}"#,
        );
        pack_file(
            dir.path(),
            "entity_type",
            "custom",
            r##"{"values": ["#minecraft:skeletons", {"id": "minecraft:pig", "required": false}, {"id": "other:missing", "required": false}]}"##,
        );
        let mut packs = PackTags::default();
        assert_eq!(packs.load_dir("minecraft", dir.path(), "test"), 2);
        let tags = packs.resolve(&DynamicRegistryManager::default());
        let entity_tags = &tags[&RegistryKey::EntityType];
        let zombie = EntityType::ZOMBIE.id;
        assert!(entity_tags["minecraft:skeletons"].ids.contains(&zombie));
        assert!(entity_tags["minecraft:undead"].ids.contains(&zombie));
        let custom = &entity_tags["minecraft:custom"];
        assert!(custom.ids.contains(&zombie) && custom.ids.contains(&EntityType::PIG.id));
        assert!(custom.values.contains(&"pig".to_owned()));
        assert!(!tags.contains_key(&RegistryKey::Block));
    }

    #[test]
    fn a_replaced_tag_keeps_only_the_packs_entries() {
        let dir = tempfile::tempdir().expect("tempdir");
        pack_file(
            dir.path(),
            "block",
            "logs_that_burn",
            r#"{"replace": true, "values": ["minecraft:stone"]}"#,
        );
        let mut packs = PackTags::default();
        packs.load_dir("minecraft", dir.path(), "test");
        let tags = packs.resolve(&DynamicRegistryManager::default());
        let block_tags = &tags[&RegistryKey::Block];
        let stone = BlockId::STONE.as_u16();
        assert_eq!(block_tags["minecraft:logs_that_burn"].ids, [stone]);
        let logs = &block_tags["minecraft:logs"].ids;
        assert!(logs.contains(&stone));
        assert!(!logs.contains(&BlockId::OAK_LOG.as_u16()));
    }

    /// The tags of `registry` with one pack that has the files `(tag, json)`.
    fn resolve_pack(
        registry: RegistryKey,
        files: &[(&str, &str)],
    ) -> BTreeMap<String, ResolvedTag> {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut packs = PackTags::default();
        for (tag, json) in files {
            let (namespace, path) = tag.split_once(':').expect("a full tag id");
            let tags_dir = dir.path().join(namespace);
            pack_file(&tags_dir, registry.identifier_string(), path, json);
        }
        for namespace in ["minecraft", "test"] {
            packs.load_dir(namespace, &dir.path().join(namespace), "test");
        }
        packs
            .resolve(&DynamicRegistryManager::default())
            .remove(&registry)
            .expect("the pack has tags of the registry")
    }

    /// `logs_that_burn` lists `#minecraft:oak_logs`, so a change to `oak_logs` reaches it.
    #[test]
    fn a_tag_that_a_pack_extends_reaches_the_tags_that_reference_it() {
        let json = r#"{"values": ["minecraft:dirt"]}"#;
        let tags = resolve_pack(RegistryKey::Item, &[("minecraft:oak_logs", json)]);
        for name in ["minecraft:oak_logs", "minecraft:logs_that_burn"] {
            assert!(tags[name].ids.contains(&Item::DIRT.id), "{name}");
            assert!(tags[name].ids.contains(&Item::OAK_LOG.id), "{name}");
        }
        let burning = &tags["minecraft:logs_that_burn"].ids;
        assert!(burning.contains(&Item::BIRCH_LOG.id));
    }

    #[test]
    fn a_tag_that_a_pack_replaces_reaches_the_tags_that_reference_it() {
        let json = r#"{"replace": true, "values": ["minecraft:dirt"]}"#;
        let tags = resolve_pack(RegistryKey::Item, &[("minecraft:oak_logs", json)]);
        let burning = &tags["minecraft:logs_that_burn"].ids;
        assert!(burning.contains(&Item::DIRT.id));
        assert!(!burning.contains(&Item::OAK_LOG.id));
        assert!(burning.contains(&Item::BIRCH_LOG.id));
    }

    #[test]
    fn a_pack_defines_and_extends_block_tags() {
        let breakable = r##"{"values": ["minecraft:stone", "#minecraft:oak_logs"]}"##;
        let oak_logs = r#"{"values": ["minecraft:dirt"]}"#;
        let tags = resolve_pack(
            RegistryKey::Block,
            &[
                ("test:breakable", breakable),
                ("minecraft:oak_logs", oak_logs),
            ],
        );
        for block in [BlockId::STONE, BlockId::OAK_LOG, BlockId::DIRT] {
            assert!(tags["test:breakable"].ids.contains(&block.as_u16()));
        }
        // `logs` reaches `oak_logs` through its references.
        let logs = &tags["minecraft:logs"].ids;
        assert!(logs.contains(&BlockId::DIRT.as_u16()));
    }

    /// Vanilla `TagLoader.tryBuildTag` fails a tag with a missing required entry, and a tag that
    /// requires a failed tag. An optional entry may be missing.
    #[test]
    fn a_tag_with_a_missing_required_entry_fails() {
        let optional = |id: &str| {
            format!(r#"{{"values": ["minecraft:stone", {{"id": "{id}", "required": false}}]}}"#)
        };
        let tags = resolve_pack(
            RegistryKey::Item,
            &[
                (
                    "test:required",
                    r#"{"values": ["minecraft:stone", "test:missing"]}"#,
                ),
                ("test:optional", &optional("test:missing")),
                ("test:user", r##"{"values": ["#test:required"]}"##),
                ("test:reference", r##"{"values": ["#test:nothing"]}"##),
                ("test:optional_reference", &optional("#test:nothing")),
            ],
        );
        for name in ["test:required", "test:user", "test:reference"] {
            assert!(!tags.contains_key(name), "{name}");
        }
        for name in ["test:optional", "test:optional_reference"] {
            assert_eq!(tags[name].ids, [Item::STONE.id], "{name}");
        }
    }

    #[test]
    fn a_tag_in_a_reference_cycle_fails() {
        let tags = resolve_pack(
            RegistryKey::Item,
            &[
                ("test:a", r##"{"values": ["minecraft:stone", "#test:b"]}"##),
                ("test:b", r##"{"values": ["minecraft:dirt", "#test:a"]}"##),
                ("test:c", r##"{"values": ["#test:a"]}"##),
                ("test:fine", r#"{"values": ["minecraft:stone"]}"#),
            ],
        );
        for name in ["test:a", "test:b", "test:c"] {
            assert!(!tags.contains_key(name), "{name}");
        }
        assert_eq!(tags["test:fine"].ids, [Item::STONE.id]);
    }

    #[test]
    fn parse_and_load_tags() {
        let dir = tempfile::tempdir().expect("tempdir");
        pack_file(
            dir.path(),
            "block",
            "custom_tag",
            r#"{"replace": false, "values": ["minecraft:stone", {"id": "minecraft:dirt"}]}"#,
        );
        let mut packs = PackTags::default();
        assert_eq!(packs.load_dir("custom", dir.path(), "test"), 1);
        let tags = packs.resolve(&DynamicRegistryManager::default());
        let tag = &tags[&RegistryKey::Block]["custom:custom_tag"];
        assert_eq!(tag.values, ["stone", "dirt"]);
        assert_eq!(tag.ids, [BlockId::STONE.as_u16(), BlockId::DIRT.as_u16()]);
    }

    #[test]
    fn a_replacing_pack_marks_the_tag_and_later_packs_append() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut packs = PackTags::default();
        for (pack, json) in [
            ("low", r#"{"values": ["minecraft:oak_planks"]}"#),
            (
                "mid",
                r#"{"replace": true, "values": ["minecraft:birch_planks"]}"#,
            ),
            ("high", r#"{"values": ["minecraft:spruce_planks"]}"#),
        ] {
            let tags_dir = dir.path().join(pack);
            pack_file(&tags_dir, "item", "planks", json);
            packs.load_dir("minecraft", &tags_dir, pack);
        }
        let tags = packs.resolve(&DynamicRegistryManager::default());
        assert_eq!(
            tags[&RegistryKey::Item]["minecraft:planks"].ids,
            [Item::BIRCH_PLANKS.id, Item::SPRUCE_PLANKS.id]
        );
    }

    /// `NeoForge` `TagFile.remove`: a file takes entries and references of the packs below it out.
    #[test]
    fn a_pack_removes_entries_and_references() {
        let dir = tempfile::tempdir().expect("tempdir");
        let mut packs = PackTags::default();
        for (pack, json) in [
            (
                "low",
                r##"{"values": ["minecraft:stone", "minecraft:dirt", "#minecraft:oak_logs"]}"##,
            ),
            (
                "high",
                r##"{"values": ["minecraft:sand"], "remove": ["minecraft:dirt", "#minecraft:oak_logs", "test:missing"]}"##,
            ),
        ] {
            let tags_dir = dir.path().join(pack);
            pack_file(&tags_dir, "item", "mixed", json);
            packs.load_dir("test", &tags_dir, pack);
        }
        let tags = packs.resolve(&DynamicRegistryManager::default());
        assert_eq!(
            tags[&RegistryKey::Item]["test:mixed"].ids,
            [Item::STONE.id, Item::SAND.id]
        );

        let json = r#"{"values": [], "remove": ["minecraft:oak_log"]}"#;
        let tags = resolve_pack(RegistryKey::Item, &[("minecraft:oak_logs", json)]);
        assert!(!tags["minecraft:oak_logs"].ids.contains(&Item::OAK_LOG.id));
        assert!(!tags["minecraft:logs"].ids.contains(&Item::OAK_LOG.id));
    }

    #[test]
    fn an_invalid_id_leaves_out_the_whole_file() {
        let dir = tempfile::tempdir().expect("tempdir");
        for (tag, invalid) in [
            ("logs_that_burn", r#""minecraft:InvalidBlock""#),
            ("custom", r##"{"id": "#Test:logs", "required": false}"##),
        ] {
            let json = format!(r#"{{"replace": true, "values": ["stone", {invalid}]}}"#);
            pack_file(dir.path(), "block", tag, &json);
        }
        pack_file(dir.path(), "block", "no_json", "{");
        pack_file(dir.path(), "block", "Invalid", r#"{"values": ["stone"]}"#);
        #[cfg(unix)]
        pack_file(
            dir.path(),
            "block",
            r"mineable\axe",
            r#"{"replace": true, "values": []}"#,
        );
        let mut packs = PackTags::default();
        assert_eq!(packs.load_dir("minecraft", dir.path(), "test"), 0);
        let tags = packs.resolve(&DynamicRegistryManager::default());
        let block_tags = &tags[&RegistryKey::Block];
        let logs = get_latest_map(RegistryKey::Block)
            .values()
            .find(|tag| tag.name() == "minecraft:logs_that_burn")
            .expect("built-in tag");
        assert_eq!(
            block_tags["minecraft:logs_that_burn"].ids,
            logs.built_in_ids()
        );
        // Vanilla has the tag before it reads the entries.
        assert!(block_tags["minecraft:custom"].ids.is_empty());
        assert!(!block_tags.contains_key("minecraft:no_json"));
        assert!(!block_tags.contains_key("minecraft:Invalid"));
        assert!(!block_tags["minecraft:mineable/axe"].ids.is_empty());
    }

    #[test]
    fn an_empty_namespace_is_minecraft() {
        let dir = tempfile::tempdir().expect("tempdir");
        pack_file(
            dir.path(),
            "block",
            "custom",
            r##"{"values": [":stone", {"id": "#:logs"}]}"##,
        );
        let mut packs = PackTags::default();
        packs.load_dir("test", dir.path(), "test");
        let tags = packs.resolve(&DynamicRegistryManager::default());
        let custom = &tags[&RegistryKey::Block]["test:custom"].ids;
        assert!(custom.contains(&BlockId::STONE.as_u16()));
        assert!(custom.contains(&BlockId::OAK_LOG.as_u16()));
    }

    #[test]
    fn a_missing_required_entry_drops_the_tag_and_the_tags_requiring_it() {
        let dir = tempfile::tempdir().expect("tempdir");
        pack_file(
            dir.path(),
            "block",
            "logs_that_burn",
            r#"{"values": ["minecraft:no_such_block"]}"#,
        );
        pack_file(
            dir.path(),
            "block",
            "optional_user",
            r##"{"values": [{"id": "#minecraft:logs_that_burn", "required": false}, "minecraft:stone"]}"##,
        );
        let mut packs = PackTags::default();
        packs.load_dir("minecraft", dir.path(), "test");
        let tags = packs.resolve(&DynamicRegistryManager::default());
        let block_tags = &tags[&RegistryKey::Block];
        assert!(!block_tags.contains_key("minecraft:logs_that_burn"));
        assert!(!block_tags.contains_key("minecraft:logs"));
        assert_eq!(
            block_tags["minecraft:optional_user"].ids,
            [BlockId::STONE.as_u16()]
        );
    }

    #[test]
    fn an_optional_reference_closing_a_cycle_drops_no_tag() {
        // Both name orders, so the result does not depend on which tag comes first.
        for (optional, middle, required) in [
            ("test:a", "test:b", "test:c"),
            ("test:c", "test:b", "test:a"),
        ] {
            let builders = HashMap::from([
                (
                    optional.to_owned(),
                    entries("test", &[&format!("#{required}?"), "test:one"]),
                ),
                (
                    middle.to_owned(),
                    entries("test", &[&format!("#{optional}"), "test:two"]),
                ),
                (
                    required.to_owned(),
                    entries("test", &[&format!("#{middle}"), "test:three"]),
                ),
                // Closes no cycle, so it still comes after the tag it names.
                (
                    "test:user".to_owned(),
                    entries("test", &[&format!("#{required}?")]),
                ),
            ]);
            let built = build(&builders, |_| Some(()));
            let members = |tag: &str| -> Vec<&str> {
                built[tag].iter().map(|(id, ())| id.as_str()).collect()
            };
            assert_eq!(members(optional), ["test:one"]);
            assert_eq!(members(middle), ["test:one", "test:two"]);
            assert_eq!(members(required), ["test:one", "test:two", "test:three"]);
            assert_eq!(members("test:user"), members(required));
        }
    }

    #[test]
    fn deeply_nested_tags_are_built() {
        let depth = 50_000;
        // Each tag names the next one, then the one before.
        for reversed in [false, true] {
            let name = |i: usize| format!("test:{:05}", if reversed { depth - i } else { i });
            let mut builders: HashMap<_, _> = (0..depth)
                .map(|i| (name(i), entries("test", &[&format!("#{}", name(i + 1))])))
                .collect();
            builders.insert(name(depth), entries("test", &["test:one"]));
            let built = build(&builders, |_| Some(()));
            assert_eq!(built.len(), depth + 1);
            assert_eq!(built[&name(0)], [("test:one".to_owned(), ())]);
        }
    }

    #[test]
    fn tags_naming_each_other_are_not_built() {
        let builders = HashMap::from([
            ("test:a".to_owned(), entries("test", &["#test:b"])),
            (
                "test:b".to_owned(),
                entries("test", &["#test:a", "minecraft:stone"]),
            ),
            (
                "test:c".to_owned(),
                entries("test", &["#test:a?", "minecraft:stone"]),
            ),
        ]);
        let built = build(&builders, |id| (id == "minecraft:stone").then_some(1));
        assert!(!built.contains_key("test:a") && !built.contains_key("test:b"));
        assert_eq!(built["test:c"], [("minecraft:stone".to_owned(), 1)]);
    }

    #[test]
    fn function_tags_resolve_nested_tags_and_drop_missing_functions() {
        let dir = tempfile::tempdir().expect("tempdir");
        pack_file(
            dir.path(),
            "function",
            "load",
            r##"{"values": ["test:a", "#test:inner", {"id": "test:gone", "required": false}]}"##,
        );
        pack_file(
            dir.path(),
            "function",
            "inner",
            r#"{"values": ["test:b", "test:a"]}"#,
        );
        pack_file(
            dir.path(),
            "function",
            "broken",
            r#"{"values": ["test:gone"]}"#,
        );
        let mut packs = PackTags::default();
        packs.load_dir("minecraft", dir.path(), "first");
        packs.load_dir("test", dir.path(), "first");
        // A later pack replaces `test:inner`.
        let later = tempfile::tempdir().expect("tempdir");
        pack_file(
            later.path(),
            "function",
            "inner",
            r#"{"replace": true, "values": ["test:c"]}"#,
        );
        packs.load_dir("test", later.path(), "second");
        let tags = packs.resolve_functions(|id| ["test:a", "test:b", "test:c"].contains(&id));
        assert_eq!(tags["minecraft:load"], ["test:a", "test:c"]);
        assert_eq!(tags["test:inner"], ["test:c"]);
        assert!(!tags.contains_key("test:broken"));
    }

    /// Loads a world whose only data pack has the tag files `(path under data, json)`.
    fn load_world(world: &Path, files: &[(&str, &str)]) {
        let pack = world.join("datapacks/tags");
        fs::create_dir_all(&pack).expect("create dir");
        fs::write(pack.join("pack.mcmeta"), r#"{"pack":{"description":""}}"#)
            .expect("write pack.mcmeta");
        for (path, json) in files {
            let path = pack.join("data").join(path);
            fs::create_dir_all(path.parent().expect("tag file has a parent")).expect("create dir");
            fs::write(path, json).expect("write tag file");
        }
        crate::data::datapack::DatapackManager::new().load_all(
            world,
            &["vanilla".to_owned(), "file/tags".to_owned()],
            &crate::server::recipe::RecipeManager::default(),
        );
    }

    #[test]
    fn a_tag_check_follows_the_packs_of_each_load() {
        let tag = &tag::Block::MINECRAFT_MINEABLE_PICKAXE;
        let world = tempfile::tempdir().expect("tempdir");
        load_world(
            world.path(),
            &[(
                "minecraft/tags/block/mineable/pickaxe.json",
                r#"{"values": ["minecraft:dirt"]}"#,
            )],
        );
        assert!(Block::DIRT.has_tag(tag));
        assert!(Block::STONE.has_tag(tag));

        let without_the_pack = tempfile::tempdir().expect("tempdir");
        load_world(without_the_pack.path(), &[]);
        assert!(!Block::DIRT.has_tag(tag));
        assert!(Block::STONE.has_tag(tag));
    }

    /// Structures and configured features are checked by the names of their tags. The folder of
    /// the configured features is `worldgen/feature` (vanilla `Registries.FEATURE`).
    #[test]
    fn a_pack_changes_the_tags_of_the_registries_without_a_client_id() {
        let world = tempfile::tempdir().expect("tempdir");
        load_world(
            world.path(),
            &[
                (
                    "minecraft/tags/worldgen/structure/dolphin_located.json",
                    r#"{"values": ["minecraft:igloo"]}"#,
                ),
                (
                    "minecraft/tags/worldgen/feature/can_spawn_from_bone_meal.json",
                    r#"{"values": ["minecraft:oak"]}"#,
                ),
            ],
        );
        for (registry, name, member) in [
            (
                RegistryKey::WorldgenStructure,
                "minecraft:dolphin_located",
                "igloo",
            ),
            (
                RegistryKey::WorldgenConfiguredFeature,
                "minecraft:can_spawn_from_bone_meal",
                "oak",
            ),
        ] {
            let values = tag::get_tag_values(registry, name).expect("a built-in tag");
            assert!(values.contains(member), "{name}: {member}");
        }
    }

    #[test]
    fn every_registry_with_a_tag_key_gives_its_elements_their_ids() {
        let registries = DynamicRegistryManager::default();
        for (registry, element, id) in [
            (
                RegistryKey::MobEffect,
                "speed",
                u16::from(StatusEffect::SPEED.id),
            ),
            (
                RegistryKey::SoundEvent,
                "ambient.cave",
                Sound::AmbientCave as u16,
            ),
            (
                RegistryKey::Attribute,
                "max_health",
                u16::from(Attributes::MAX_HEALTH.id),
            ),
            (
                RegistryKey::ParticleType,
                "bubble",
                Particle::Bubble.to_id(),
            ),
            (
                RegistryKey::DataComponentType,
                "damage",
                u16::from(DataComponent::Damage.to_id()),
            ),
            (RegistryKey::BlockEntityType, "chest", 1),
            (
                RegistryKey::CustomStat,
                "jump",
                CustomStatistic::Jump as u16,
            ),
            (
                RegistryKey::MapDecorationType,
                "frame",
                MapDecorationType::FRAME.id as u16,
            ),
            (RegistryKey::VillagerProfession, "armorer", 1),
            (RegistryKey::VillagerType, "jungle", 1),
            (RegistryKey::WolfVariant, "pale", 3),
            (
                RegistryKey::WorldgenStructure,
                "abandoned_camp_bamboo_jungle",
                0,
            ),
            (RegistryKey::WorldgenWorldPreset, "amplified", 0),
        ] {
            let id_of = element_id(registry, &format!("minecraft:{element}"), &registries);
            assert_eq!(id_of, Some(id), "{registry:?} {element}");
            assert_eq!(
                element_id(registry, "test:missing", &registries),
                None,
                "{registry:?}"
            );
        }
        for &registry in RegistryKey::ALL {
            let built_in = built_in_elements(registry);
            assert!(built_in.is_sorted(), "{registry:?}");
        }
    }

    #[test]
    fn a_missing_element_fails_a_tag_of_a_registry_without_built_in_tags() {
        let tags = resolve_pack(
            RegistryKey::MobEffect,
            &[
                ("test:good", r#"{"values": ["minecraft:speed"]}"#),
                (
                    "test:bad",
                    r#"{"values": ["minecraft:speed", "test:missing"]}"#,
                ),
            ],
        );
        assert_eq!(tags["test:good"].ids, [u16::from(StatusEffect::SPEED.id)]);
        assert!(!tags.contains_key("test:bad"));
    }

    /// The `NeoForge` patch of `Registries.tagsDirPath` puts the tags of the registry
    /// `examplemod:widgets` under `tags/examplemod/widgets/`.
    #[test]
    fn the_tags_of_a_mod_registry_are_read_from_its_namespace_folder() {
        let dir = tempfile::tempdir().expect("tempdir");
        let json = r#"{"values": ["test:cog"]}"#;
        pack_file(dir.path(), "examplemod/widgets", "round", json);
        pack_file(dir.path(), "examplemod/widgets", "metal/iron", json);
        pack_file(
            dir.path(),
            "examplemod/widgets",
            "all",
            r##"{"values": ["#test:round", "#test:metal/iron"]}"##,
        );
        pack_file(dir.path(), "recipe_type", "cooking", json);
        pack_file(dir.path(), "trade_set", "farmer/level_1", json);
        pack_file(dir.path(), "block/mineable", "axe", r#"{"values": []}"#);
        let mut packs = PackTags::default();
        assert_eq!(packs.load_dir("test", dir.path(), "test"), 6);
        let tags = packs.resolve_by_name();
        let widgets = &tags["examplemod/widgets"];
        for tag in ["test:round", "test:metal/iron", "test:all"] {
            assert_eq!(widgets[tag], ["test:cog"], "{tag}");
        }
        assert!(tags["recipe_type"].contains_key("test:cooking"));
        assert!(tags["trade_set"].contains_key("test:farmer/level_1"));
        assert_eq!(tags.len(), 3, "{:?}", tags.keys());
    }
}
