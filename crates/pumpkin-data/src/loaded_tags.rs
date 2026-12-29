//! The tags in use: the built-in ones, or what the last data pack load resolved them to.
//!
//! The server resolves tags the way vanilla's `TagLoader` does and hands them over with
//! [`load`]. Mod entries and mod tags join at the freeze of the content registry and stay in
//! every registry that no data pack touches. A lookup of a tag that neither changes reads the
//! generated table and costs one atomic load more.

use std::borrow::Cow;
use std::collections::{BTreeMap, HashMap};
use std::ops::Deref;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, PoisonError};

use arc_swap::ArcSwapOption;

use pumpkin_util::version::JavaMinecraftVersion;

use crate::dynamic::{self, ContentIds};
use crate::tag::{BUILT_IN_TAG_COUNT, RegistryKey, get_latest_map};

/// A built-in tag. Its members are read as loaded.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Tag {
    name: &'static str,
    values: &'static [&'static str],
    ids: &'static [u16],
    entries: Option<&'static [&'static str]>,
    index: u16,
}

impl Tag {
    /// `entries` are the tag file's entries when they differ from `values`, in vanilla's
    /// `TagEntry.toString` form (`#` for a tag, `?` after an optional entry).
    #[must_use]
    pub const fn new(
        name: &'static str,
        values: &'static [&'static str],
        ids: &'static [u16],
        entries: Option<&'static [&'static str]>,
        index: u16,
    ) -> Self {
        Self {
            name,
            values,
            ids,
            entries,
            index,
        }
    }

    #[must_use]
    pub const fn name(&self) -> &'static str {
        self.name
    }

    /// The entries of its built-in tag file, with full ids.
    #[must_use]
    pub fn built_in_entries(&self) -> Vec<Cow<'static, str>> {
        match self.entries {
            Some(entries) => entries.iter().map(|&e| Cow::Borrowed(e)).collect(),
            None => self.values.iter().map(|&v| full_id(v)).collect(),
        }
    }

    /// Its built-in members, for what vanilla decides by class rather than by this tag.
    #[must_use]
    pub const fn built_in_ids(&self) -> &'static [u16] {
        self.ids
    }

    /// The names of its built-in members.
    #[must_use]
    pub const fn built_in_values(&self) -> &'static [&'static str] {
        self.values
    }

    /// Its members' names as loaded.
    #[must_use]
    pub fn values(&self) -> Names {
        self.read(|members| members.names()).unwrap_or_default()
    }

    /// Its members as loaded.
    #[must_use]
    pub fn ids(&self) -> Ids {
        self.read(|members| members.ids()).unwrap_or_default()
    }

    #[must_use]
    pub fn contains(&self, id: u16) -> bool {
        self.read(|members| members.id_slice().contains(&id))
            .unwrap_or(false)
    }

    /// Runs `read` on its members as loaded; none when the load dropped it.
    fn read<R>(&self, read: impl FnOnce(Members<'_>) -> R) -> Option<R> {
        if !is_slot_changed(self.index) {
            return Some(read(Members::BuiltIn(self.values, self.ids)));
        }
        self.members(LOADED.load().as_deref()).map(read)
    }

    /// Its members in `loaded`; none when the load dropped it.
    fn members<'a>(&self, loaded: Option<&'a Loaded>) -> Option<Members<'a>> {
        match loaded.and_then(|loaded| loaded.slots.get(usize::from(self.index))) {
            None | Some(Slot::BuiltIn) => Some(Members::BuiltIn(self.values, self.ids)),
            Some(Slot::Loaded(tag)) => Some(Members::Loaded(tag)),
            Some(Slot::Missing) => None,
        }
    }
}

/// A tag's member ids, kept past a reload while held.
#[derive(Clone, Debug)]
pub enum Ids {
    BuiltIn(&'static [u16]),
    Loaded(Arc<[u16]>),
}

impl Default for Ids {
    fn default() -> Self {
        Self::BuiltIn(&[])
    }
}

impl Deref for Ids {
    type Target = [u16];

    fn deref(&self) -> &[u16] {
        match self {
            Self::BuiltIn(ids) => ids,
            Self::Loaded(ids) => ids,
        }
    }
}

/// A tag's member names, kept past a reload while held.
#[derive(Clone, Debug)]
pub enum Names {
    BuiltIn(&'static [&'static str]),
    Loaded(Arc<[Box<str>]>),
}

impl Default for Names {
    fn default() -> Self {
        Self::BuiltIn(&[])
    }
}

impl Names {
    pub fn iter(&self) -> impl Iterator<Item = &str> {
        let (built_in, loaded): (&[&str], &[Box<str>]) = match self {
            Self::BuiltIn(names) => (names, &[]),
            Self::Loaded(names) => (&[], names),
        };
        built_in
            .iter()
            .copied()
            .chain(loaded.iter().map(AsRef::as_ref))
    }

    #[must_use]
    pub fn len(&self) -> usize {
        match self {
            Self::BuiltIn(names) => names.len(),
            Self::Loaded(names) => names.len(),
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    #[must_use]
    pub fn get(&self, index: usize) -> Option<&str> {
        match self {
            Self::BuiltIn(names) => names.get(index).copied(),
            Self::Loaded(names) => names.get(index).map(AsRef::as_ref),
        }
    }

    #[must_use]
    pub fn contains(&self, name: &str) -> bool {
        self.iter().any(|member| member == name)
    }
}

/// Vanilla's `HolderSet` in data: a tag, read as loaded on each test, or a fixed list of ids.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum HolderSet {
    Tag(&'static Tag),
    Direct(&'static [u16]),
}

impl HolderSet {
    /// Its members, in order.
    #[must_use]
    pub fn ids(&self) -> Ids {
        match self {
            Self::Tag(tag) => tag.ids(),
            Self::Direct(ids) => Ids::BuiltIn(ids),
        }
    }

    #[must_use]
    pub fn contains(&self, id: u16) -> bool {
        match self {
            Self::Tag(tag) => tag.contains(id),
            Self::Direct(ids) => ids.contains(&id),
        }
    }
}

/// A tag as a load resolved it.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct ResolvedTag {
    pub values: Vec<String>,
    pub ids: Vec<u16>,
}

/// A loaded tag, its lists shared with whoever still reads them.
struct LoadedTag {
    names: Arc<[Box<str>]>,
    ids: Arc<[u16]>,
}

impl From<ResolvedTag> for LoadedTag {
    fn from(tag: ResolvedTag) -> Self {
        Self {
            names: tag.values.into_iter().map(Into::into).collect(),
            ids: tag.ids.into(),
        }
    }
}

/// A tag's members, where a lookup found them.
enum Members<'a> {
    BuiltIn(&'static [&'static str], &'static [u16]),
    Loaded(&'a LoadedTag),
}

impl<'a> Members<'a> {
    fn names(&self) -> Names {
        match self {
            Self::BuiltIn(names, _) => Names::BuiltIn(names),
            Self::Loaded(tag) => Names::Loaded(Arc::clone(&tag.names)),
        }
    }

    fn ids(&self) -> Ids {
        match self {
            Self::BuiltIn(_, ids) => Ids::BuiltIn(ids),
            Self::Loaded(tag) => Ids::Loaded(Arc::clone(&tag.ids)),
        }
    }

    fn id_slice(&self) -> &'a [u16] {
        match self {
            Self::BuiltIn(_, ids) => ids,
            Self::Loaded(tag) => &tag.ids,
        }
    }
}

enum Slot {
    BuiltIn,
    Loaded(LoadedTag),
    /// The load dropped it: it is missing a required entry.
    Missing,
}

struct Loaded {
    /// By built-in tag index.
    slots: Box<[Slot]>,
    /// Tags that are not built in, by registry and full name.
    added: HashMap<RegistryKey, BTreeMap<String, LoadedTag>>,
}

/// One bit per built-in tag, set when its members can differ from the generated ones: a lookup
/// stops here while it is unset.
static CHANGED: [AtomicU64; BUILT_IN_TAG_COUNT.div_ceil(64)] =
    [const { AtomicU64::new(0) }; BUILT_IN_TAG_COUNT.div_ceil(64)];
static LOADED: ArcSwapOption<Loaded> = ArcSwapOption::const_empty();
static LOADS: AtomicU64 = AtomicU64::new(0);
/// Held by a load, so that `CHANGED` and `LOADED` come from the same one.
static LOADING: Mutex<()> = Mutex::new(());

fn is_slot_changed(index: u16) -> bool {
    CHANGED
        .get(usize::from(index / 64))
        .is_some_and(|word| word.load(Ordering::Acquire) >> (index % 64) & 1 == 1)
}

/// How many loads there were. Read it before the tags to know later whether they still apply.
#[must_use]
pub fn load_count() -> u64 {
    LOADS.load(Ordering::Acquire)
}

/// Puts the tags of a load in use. Each registry in `tags` gets exactly the tags given; a
/// built-in tag that is not among them is dropped. Registries not in `tags` keep their
/// built-in tags, with the entries and the tags of the mods.
pub fn load(tags: HashMap<RegistryKey, BTreeMap<String, ResolvedTag>>) {
    replace(tags);
    // Counted last: whoever reads the new count also reads the new tags.
    LOADS.fetch_add(1, Ordering::Release);
}

fn replace(tags: HashMap<RegistryKey, BTreeMap<String, ResolvedTag>>) {
    let _loading = LOADING.lock().unwrap_or_else(PoisonError::into_inner);
    let mut slots: Box<[Slot]> = std::iter::repeat_with(|| Slot::BuiltIn)
        .take(BUILT_IN_TAG_COUNT)
        .collect();
    let mut added: HashMap<RegistryKey, BTreeMap<String, LoadedTag>> = HashMap::new();
    for registry in dynamic::TAG_REGISTRIES {
        if !tags.contains_key(&registry) {
            add_mod_tags(registry, &mut slots, added.entry(registry).or_default());
        }
    }
    for (registry, mut resolved) in tags {
        for built_in in get_latest_map(registry).values() {
            let Some(slot) = slots.get_mut(usize::from(built_in.index)) else {
                continue;
            };
            *slot = match resolved.remove(built_in.name) {
                None => Slot::Missing,
                Some(tag) if tag.ids == built_in.ids && tag.values == built_in.values => {
                    Slot::BuiltIn
                }
                Some(tag) => Slot::Loaded(tag.into()),
            };
        }
        let registry_added = resolved
            .into_iter()
            .map(|(name, tag)| (name, tag.into()))
            .collect();
        added.insert(registry, registry_added);
    }

    let mut changed = [0u64; BUILT_IN_TAG_COUNT.div_ceil(64)];
    for (index, slot) in slots.iter().enumerate() {
        if !matches!(slot, Slot::BuiltIn) {
            changed[index / 64] |= 1 << (index % 64);
        }
    }
    // A set bit is always safe, so the store of `LOADED` switches every tag at once.
    for (word, bits) in CHANGED.iter().zip(changed) {
        word.fetch_or(bits, Ordering::Release);
    }
    LOADED.store(Some(Arc::new(Loaded { slots, added })));
    for (word, bits) in CHANGED.iter().zip(changed) {
        word.store(bits, Ordering::Release);
    }
}

/// Puts the members that mods add to the tags of `registry` after the built-in ones.
fn add_mod_tags(
    registry: RegistryKey,
    slots: &mut [Slot],
    added: &mut BTreeMap<String, LoadedTag>,
) {
    for (name, members) in dynamic::mod_tag_members(registry) {
        let built_in = get_latest_map(registry).get(name);
        let mut tag = built_in.map_or_else(ResolvedTag::default, |tag| ResolvedTag {
            values: tag.values.iter().map(ToString::to_string).collect(),
            ids: tag.ids.to_vec(),
        });
        for id in members {
            if let Some(value) = dynamic::entry_name(registry, id) {
                tag.values.push(value.to_owned());
                tag.ids.push(id);
            }
        }
        match built_in.and_then(|tag| slots.get_mut(usize::from(tag.index))) {
            Some(slot) => *slot = Slot::Loaded(tag.into()),
            None => {
                added.insert(name.to_owned(), tag.into());
            }
        }
    }
}

/// `tag` without `#`, with `minecraft:` when it names no namespace.
fn full_id(tag: &str) -> Cow<'_, str> {
    let tag = tag.strip_prefix('#').unwrap_or(tag);
    match tag.split_once(':') {
        Some(("", path)) => Cow::Owned(format!("minecraft:{path}")),
        Some(_) => Cow::Borrowed(tag),
        None => Cow::Owned(format!("minecraft:{tag}")),
    }
}

/// Runs `read` on the members of the tag `tag` names, with or without `#` or `minecraft:`.
fn find<R>(registry: RegistryKey, tag: &str, read: impl FnOnce(Members<'_>) -> R) -> Option<R> {
    let name = full_id(tag);
    if let Some(built_in) = get_latest_map(registry).get(&*name) {
        return built_in.read(read);
    }
    let loaded = LOADED.load();
    let tag = loaded.as_deref()?.added.get(&registry)?.get(&*name)?;
    Some(read(Members::Loaded(tag)))
}

/// Whether `registry` has `tag` as loaded.
#[must_use]
pub fn exists(registry: RegistryKey, tag: &str) -> bool {
    find(registry, tag, |_| ()).is_some()
}

/// The members' names of `tag` as loaded; none when there is no such tag.
#[must_use]
pub fn values(registry: RegistryKey, tag: &str) -> Option<Names> {
    find(registry, tag, |members| members.names())
}

/// The members of `tag` as loaded; none when there is no such tag.
#[must_use]
pub fn ids(registry: RegistryKey, tag: &str) -> Option<Ids> {
    find(registry, tag, |members| members.ids())
}

/// Whether `id` is in `tag` as loaded; none when there is no such tag.
#[must_use]
pub fn contains(registry: RegistryKey, tag: &str, id: u16) -> Option<bool> {
    find(registry, tag, |members| members.id_slice().contains(&id))
}

/// Whether `tag` (its full name) is not as generated: data packs or mods added, edited or
/// dropped it.
#[must_use]
pub fn is_changed(registry: RegistryKey, tag: &str) -> bool {
    get_latest_map(registry).get(tag).map_or_else(
        || exists(registry, tag),
        |built_in| is_slot_changed(built_in.index),
    )
}

/// The tags of one load: a reload does not change them.
pub struct Snapshot(Option<Arc<Loaded>>);

/// The tags as loaded now.
#[must_use]
pub fn snapshot() -> Snapshot {
    Snapshot(LOADED.load_full())
}

impl Snapshot {
    /// Every tag of `registry`, by full name.
    #[must_use]
    pub fn all(&self, registry: RegistryKey) -> Vec<(&str, &[u16])> {
        let loaded = self.0.as_deref();
        let mut tags: Vec<(&str, &[u16])> = get_latest_map(registry)
            .values()
            .filter_map(|tag| Some((tag.name, tag.members(loaded)?.id_slice())))
            .collect();
        if let Some(added) = loaded.and_then(|loaded| loaded.added.get(&registry)) {
            tags.extend(added.iter().map(|(name, tag)| (name.as_str(), &*tag.ids)));
        }
        tags
    }

    /// The tags of `registry` as a client in this mode gets them. A `Display` client knows no
    /// mod entry and gets no mod tag. A `Real` client gets no placeholder.
    #[must_use]
    pub fn network(&self, registry: RegistryKey, ids: ContentIds) -> Vec<(&str, Cow<'_, [u16]>)> {
        self.all(registry)
            .into_iter()
            .filter(|(name, _)| ids == ContentIds::Real || !dynamic::is_mod_tag(registry, name))
            .map(|(name, members)| (name, dynamic::network_ids(registry, members, ids)))
            .collect()
    }

    /// The tags that go to a `version` client: vanilla leaves out registries without tags
    /// (`TagNetworkSerialization.serializeTagsToNetwork`).
    #[must_use]
    #[expect(clippy::type_complexity, reason = "the packet as nested lists")]
    pub fn network_tags(
        &self,
        version: JavaMinecraftVersion,
        ids: ContentIds,
    ) -> Vec<(RegistryKey, Vec<(&str, Cow<'_, [u16]>)>)> {
        RegistryKey::NETWORK_KEYS
            .iter()
            .filter(|key| key.is_valid_for_version(version))
            .map(|&key| (key, self.network(key, ids)))
            .filter(|(_, tags)| !tags.is_empty())
            .collect()
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::tag::Instrument;

    #[test]
    fn a_load_changes_drops_and_adds_tags_until_the_next() {
        let regular = &Instrument::MINECRAFT_REGULAR_GOAT_HORNS;
        let screaming = &Instrument::MINECRAFT_SCREAMING_GOAT_HORNS;
        let built_in = regular.built_in_ids();
        let (first, rest) = built_in.split_first().expect("goat horns are built in");
        let changed = ResolvedTag {
            values: vec!["changed".to_owned()],
            ids: vec![*first],
        };
        let added = ResolvedTag {
            values: rest.iter().map(|_| "added".to_owned()).collect(),
            ids: rest.to_vec(),
        };
        load(HashMap::from([(
            RegistryKey::Instrument,
            BTreeMap::from([
                (regular.name().to_owned(), changed),
                ("test:added".to_owned(), added),
            ]),
        )]));

        let held = regular.ids();
        assert_eq!(*held, [*first]);
        assert!(!regular.contains(rest[0]));
        let set = HolderSet::Tag(regular);
        assert!(set.contains(*first) && !set.contains(rest[0]));
        assert!(screaming.ids().is_empty());
        assert!(ids(RegistryKey::Instrument, "#minecraft:screaming_goat_horns").is_none());
        assert_eq!(
            ids(RegistryKey::Instrument, "test:added").as_deref(),
            Some(rest)
        );
        for tag in ["regular_goat_horns", "#:regular_goat_horns"] {
            assert!(
                values(RegistryKey::Instrument, tag)
                    .is_some_and(|names| names.iter().eq(["changed"]))
            );
        }
        for (registry, tag, changed) in [
            (RegistryKey::Instrument, regular.name(), true),
            (RegistryKey::Instrument, screaming.name(), true),
            (RegistryKey::Instrument, "test:added", true),
            (RegistryKey::Instrument, "test:missing", false),
            (RegistryKey::Item, "minecraft:planks", false),
        ] {
            assert_eq!(is_changed(registry, tag), changed, "{tag}");
        }
        let before_reload = snapshot();
        let names: Vec<&str> = before_reload
            .all(RegistryKey::Instrument)
            .iter()
            .map(|(n, _)| *n)
            .collect();
        assert!(names.contains(&"test:added") && !names.contains(&screaming.name()));

        load(HashMap::new());
        assert_eq!(*regular.ids(), *built_in);
        assert!(ids(RegistryKey::Instrument, "test:added").is_none());
        // What was read before the reload stays as it was.
        assert_eq!(*held, [*first]);
        assert!(
            before_reload
                .all(RegistryKey::Instrument)
                .contains(&("test:added", rest))
        );
    }
}
