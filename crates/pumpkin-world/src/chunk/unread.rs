//! The saved palette entries of a chunk that this server cannot read, for example because their mod
//! is absent. They stay at their positions, and the next save writes them back unchanged.

use std::hash::Hash;
use std::sync::{Mutex, MutexGuard, OnceLock, PoisonError};

use pumpkin_data::dynamic::UNKNOWN_BLOCK;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use rustc_hash::FxHashMap;

use super::{ChunkSections, palette::PalettedContainer};
use crate::block::state_nbt::{palette_entry_name, read_palette_entry};

/// The palettes of a section.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum PaletteLayer {
    Blocks,
    /// One biome per 4x4x4 cell.
    NoiseBiomes,
    BlockBiomes,
}

impl PaletteLayer {
    const ALL: [Self; 3] = [Self::Blocks, Self::NoiseBiomes, Self::BlockBiomes];

    const fn name(self) -> &'static str {
        match self {
            Self::Blocks => "block_states",
            Self::NoiseBiomes => "noise_biomes",
            Self::BlockBiomes => "biomes",
        }
    }

    /// The edge length of the cube.
    const fn size(self) -> usize {
        match self {
            Self::NoiseBiomes => 4,
            Self::Blocks | Self::BlockBiomes => 16,
        }
    }

    const fn volume(self) -> usize {
        self.size().pow(3)
    }

    /// The index of a position, relative to the section, in the order of the palettes.
    #[must_use]
    pub const fn index(self, x: usize, y: usize, z: usize) -> usize {
        (y * self.size() + z) * self.size() + x
    }
}

/// The raw entries of one palette, by position.
#[derive(Clone)]
pub(crate) struct UnreadSection {
    entries: Vec<NbtTag>,
    /// The number of the entry of each position, from 1. 0 is a position without a raw entry.
    at: Box<[u16]>,
    /// The number of positions with a raw entry.
    count: usize,
}

impl UnreadSection {
    fn new(layer: PaletteLayer) -> Self {
        Self {
            entries: Vec::new(),
            at: vec![0; layer.volume()].into(),
            count: 0,
        }
    }

    pub(crate) fn get(&self, index: usize) -> Option<&NbtTag> {
        let number = usize::from(*self.at.get(index)?);
        self.entries.get(number.checked_sub(1)?)
    }

    fn put(&mut self, index: usize, tag: NbtTag) {
        if self.entries.len() > self.at.len() {
            self.drop_unused_entries();
        }
        let known = self.entries.iter().position(|entry| *entry == tag);
        let entry = known.unwrap_or_else(|| {
            self.entries.push(tag);
            self.entries.len() - 1
        });
        self.count += usize::from(self.at[index] == 0);
        self.at[index] = entry as u16 + 1;
    }

    /// Drops the entries whose last position is gone.
    fn drop_unused_entries(&mut self) {
        let mut numbers = vec![0u16; self.entries.len() + 1];
        let mut used = Vec::new();
        for number in self.at.iter_mut().filter(|number| **number != 0) {
            let new = &mut numbers[usize::from(*number)];
            if *new == 0 {
                used.push(self.entries[usize::from(*number) - 1].clone());
                *new = used.len() as u16;
            }
            *number = *new;
        }
        self.entries = used;
    }

    /// The palette and the packed data of the section: the raw entries at their positions, and the
    /// entry that `tag` gives for each other value of `values`.
    pub(crate) fn write<V: Copy + Default + Eq + Hash, const DIM: usize>(
        &self,
        values: &PalettedContainer<V, DIM>,
        min_bits: u8,
        tag: impl Fn(V) -> NbtTag,
    ) -> (Vec<NbtTag>, Box<[i64]>) {
        let merged = PalettedContainer::<(V, u16), DIM>::from_fn(|x, y, z| {
            match self.at[(y * DIM + z) * DIM + x] {
                0 => (values.get(x, y, z), 0),
                number => (V::default(), number),
            }
        });
        let bits = merged.bits_per_entry().max(min_bits);
        let (palette, data) = merged.to_palette_and_packed_data(bits);
        let palette = palette
            .iter()
            .map(|&(value, number)| match usize::from(number) {
                0 => tag(value),
                number => self.entries[number - 1].clone(),
            })
            .collect();
        (palette, data)
    }

    /// The form of the pump format, whose own palettes hold names only. [`StoredUnread::read`]
    /// reads it.
    pub(crate) fn to_nbt(&self, layer: PaletteLayer, section: usize) -> NbtTag {
        let mut unread = self.clone();
        unread.drop_unused_entries();
        let mut tag = NbtCompound::new();
        tag.put_string("Layer", layer.name().to_string());
        tag.put_int("Section", section as i32);
        tag.put_list("Entries", unread.entries);
        let at = unread.at.iter().map(|&number| i32::from(number)).collect();
        tag.put("At", NbtTag::IntArray(at));
        NbtTag::Compound(tag)
    }
}

type Sections = FxHashMap<(PaletteLayer, usize), UnreadSection>;

/// The raw palette entries of a chunk. A chunk that reads in full has none and allocates nothing.
///
/// The typed palettes hold a stand-in at these positions: `pumpkin_data::dynamic::unknown_block`,
/// or the known part of the entry. Whoever changes the value of a position calls
/// [`Self::forget`], or the next save brings the old entry back. The lock is a leaf: take it after
/// the locks of the palettes.
#[derive(Default)]
pub struct UnreadPalettes(OnceLock<Box<Mutex<Sections>>>);

const _: () = assert!(size_of::<UnreadPalettes>() <= 16);

impl Clone for UnreadPalettes {
    fn clone(&self) -> Self {
        let sections = self.lock().map(|sections| sections.clone());
        sections
            .filter(|sections| !sections.is_empty())
            .map_or_else(Self::default, Self::from)
    }
}

impl From<Sections> for UnreadPalettes {
    fn from(sections: Sections) -> Self {
        Self(OnceLock::from(Box::new(Mutex::new(sections))))
    }
}

impl UnreadPalettes {
    fn lock(&self) -> Option<MutexGuard<'_, Sections>> {
        let sections = self.0.get()?;
        Some(sections.lock().unwrap_or_else(PoisonError::into_inner))
    }

    fn lock_or_init(&self) -> MutexGuard<'_, Sections> {
        self.0
            .get_or_init(Box::default)
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
    }

    /// A copy for a chunk whose lowest section is `sections` below the lowest one of this chunk.
    pub(crate) fn moved(&self, sections: i32) -> Self {
        let Some(kept) = self.lock().filter(|kept| !kept.is_empty()) else {
            return Self::default();
        };
        let moved = kept.iter().filter_map(|(&(layer, section), unread)| {
            let section = usize::try_from(section as i32 + sections).ok()?;
            Some(((layer, section), unread.clone()))
        });
        Self::from(moved.collect::<Sections>())
    }

    /// A copy with the entries of the lowest `sections` sections only.
    pub(super) fn lowest(&self, sections: usize) -> Self {
        let Some(kept) = self.lock() else {
            return Self::default();
        };
        let lowest = kept.iter().filter(|((_, section), _)| *section < sections);
        let lowest: Sections = lowest.map(|(key, unread)| (*key, unread.clone())).collect();
        if lowest.is_empty() {
            return Self::default();
        }
        Self::from(lowest)
    }

    /// Adds the entries of `other`, whose sections have none here.
    pub(super) fn extend(&self, other: Self) {
        if let Some(other) = other.0.into_inner() {
            let other = other.into_inner().unwrap_or_else(PoisonError::into_inner);
            self.lock_or_init().extend(other);
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.lock().is_none_or(|sections| sections.is_empty())
    }

    /// The raw entry of a position. `index` is from [`PaletteLayer::index`].
    #[must_use]
    pub fn get(&self, layer: PaletteLayer, section: usize, index: usize) -> Option<NbtTag> {
        self.lock()?.get(&(layer, section))?.get(index).cloned()
    }

    /// Keeps `tag` as the raw entry of a position.
    pub(crate) fn put(&self, layer: PaletteLayer, section: usize, index: usize, tag: NbtTag) {
        self.lock_or_init()
            .entry((layer, section))
            .or_insert_with(|| UnreadSection::new(layer))
            .put(index, tag);
    }

    /// Drops the raw entry of a position whose value changed. Returns whether there was one.
    #[inline]
    pub(crate) fn forget(&self, layer: PaletteLayer, section: usize, index: usize) -> bool {
        self.0.get().is_some() && self.forget_entry(layer, section, index)
    }

    #[cold]
    fn forget_entry(&self, layer: PaletteLayer, section: usize, index: usize) -> bool {
        let Some(mut sections) = self.lock() else {
            return false;
        };
        let Some(unread) = sections.get_mut(&(layer, section)) else {
            return false;
        };
        if std::mem::take(&mut unread.at[index]) == 0 {
            return false;
        }
        unread.count -= 1;
        if unread.count == 0 {
            sections.remove(&(layer, section));
        }
        true
    }

    /// Keeps the `unread` entries of a saved palette, given with their palette indexes, at the
    /// positions that use them. `indexes` is the palette index of each position. The raw entries of
    /// the other positions stay.
    pub(crate) fn keep_section(
        &self,
        layer: PaletteLayer,
        section: usize,
        unread: &[(usize, NbtTag)],
        indexes: impl Iterator<Item = u16>,
    ) {
        let last = unread.iter().map(|(index, _)| *index).max().unwrap_or(0);
        let mut entries = vec![None; last + 1];
        for (index, tag) in unread {
            entries[*index] = Some(tag);
        }
        let mut used = (0..layer.volume())
            .zip(indexes.map(usize::from))
            .filter_map(|(position, index)| Some((position, index, (*entries.get(index)?)?)))
            .peekable();
        if used.peek().is_none() {
            return;
        }
        let mut sections = self.lock_or_init();
        let kept = sections
            .entry((layer, section))
            .or_insert_with(|| UnreadSection::new(layer));
        if kept.entries.len() > kept.at.len() {
            kept.drop_unused_entries();
        }
        // The number of each palette index that a position uses, so that a palette with more
        // entries than a number can name has a place here.
        let mut numbers = vec![0u16; last + 1];
        for (position, index, tag) in used {
            if numbers[index] == 0 {
                kept.entries.push(tag.clone());
                numbers[index] = kept.entries.len() as u16;
            }
            kept.count += usize::from(kept.at[position] == 0);
            kept.at[position] = numbers[index];
        }
    }

    /// The raw entries of one palette for a save. `stand_in` gives the value that this server reads
    /// from an entry: a position that holds another value has changed, and its entry stays out.
    pub(crate) fn section<V: Copy + Default + Eq + Hash, const DIM: usize>(
        &self,
        layer: PaletteLayer,
        section: usize,
        values: &PalettedContainer<V, DIM>,
        stand_in: impl Fn(&NbtTag) -> V,
    ) -> Option<UnreadSection> {
        let mut unread = self.lock()?.get(&(layer, section))?.clone();
        let stand_ins: Vec<V> = unread.entries.iter().map(stand_in).collect();
        for (number, value) in unread.at.iter_mut().zip(values.iter()) {
            if *number != 0 && stand_ins[usize::from(*number) - 1] != value {
                *number = 0;
                unread.count -= 1;
            }
        }
        (unread.count > 0).then_some(unread)
    }

    /// The raw entries of all palettes.
    pub(crate) fn entries(&self) -> Vec<(PaletteLayer, NbtTag)> {
        let Some(sections) = self.lock() else {
            return Vec::new();
        };
        let entries = sections.iter().flat_map(|((layer, _), unread)| {
            unread.entries.iter().map(|entry| (*layer, entry.clone()))
        });
        entries.collect()
    }

    /// Whether a section has a raw noise biome.
    pub(crate) fn has_noise_biome(&self, section: usize) -> bool {
        self.lock()
            .is_some_and(|sections| sections.contains_key(&(PaletteLayer::NoiseBiomes, section)))
    }

    /// Whether a palette of `layer` has a raw entry.
    pub(crate) fn has_layer(&self, layer: PaletteLayer) -> bool {
        self.lock()
            .is_some_and(|sections| sections.keys().any(|(kept, _)| *kept == layer))
    }
}

/// The raw entries of one palette, as [`UnreadSection::to_nbt`] stores them.
pub(crate) struct StoredUnread {
    pub layer: PaletteLayer,
    pub section: usize,
    pub entries: Vec<NbtTag>,
    /// The number of the entry of each position, from 1. 0 is a position without an entry.
    pub at: Box<[u16]>,
}

impl StoredUnread {
    /// `None` for a tag of another shape.
    pub(crate) fn read(tag: &NbtTag) -> Option<Self> {
        let tag = tag.extract_compound()?;
        let name = tag.get_string("Layer")?;
        let layer = PaletteLayer::ALL
            .into_iter()
            .find(|layer| layer.name() == name)?;
        let entries = tag.get_list("Entries")?.to_vec();
        let at = tag.get_int_array("At")?;
        let fits = |number: &i32| usize::try_from(*number).is_ok_and(|n| n <= entries.len());
        // A position has one entry, so more entries than numbers come from a broken file only.
        if at.len() != layer.volume()
            || !at.iter().all(fits)
            || entries.len() >= usize::from(u16::MAX)
        {
            return None;
        }
        Some(Self {
            layer,
            section: usize::try_from(tag.get_int("Section")?).ok()?,
            at: at.iter().map(|&number| number as u16).collect(),
            entries,
        })
    }

    /// Puts the entries of `later`, which has the same palette, over these. Returns `false`, and
    /// changes nothing, if there are too many.
    pub(crate) fn merge(&mut self, later: &Self) -> bool {
        let first = self.entries.len();
        if first + later.entries.len() >= usize::from(u16::MAX) {
            return false;
        }
        for (at, &number) in self.at.iter_mut().zip(&later.at) {
            if number != 0 {
                *at = first as u16 + number;
            }
        }
        self.entries.extend_from_slice(&later.entries);
        true
    }

    /// Puts the value that this server reads from each entry in `values`, and keeps the entries
    /// that it does not read in full. An entry works again when its mod is back.
    ///
    /// A build that does not know these entries can have changed the chunk after them, and the
    /// later edit wins. So an entry returns only where the file still holds its stand-in:
    /// `is_stand_in` says so for the value of the position. `palettes` has the names in the file
    /// that this server does not know. There the name must be that of the entry or of the
    /// placeholder.
    pub(crate) fn restore<V: Copy + Default + Eq + Hash, const DIM: usize>(
        &self,
        values: &mut PalettedContainer<V, DIM>,
        palettes: &UnreadPalettes,
        read: impl Fn(&NbtTag) -> (V, bool),
        is_stand_in: impl Fn(V, &NbtTag) -> bool,
    ) {
        let named = palettes.lock();
        let named = named.and_then(|named| named.get(&(self.layer, self.section)).cloned());
        let mut checked = FxHashMap::default();
        let mut at = self.at.clone();
        for (index, (number, value)) in at.iter_mut().zip(values.iter()).enumerate() {
            let Some(entry) = usize::from(*number).checked_sub(1) else {
                continue;
            };
            let entry = &self.entries[entry];
            let named = named.as_ref().and_then(|named| named.get(index));
            let returns = named.map_or_else(
                || {
                    let checked = checked.entry((*number, value));
                    *checked.or_insert_with(|| is_stand_in(value, entry))
                },
                |named| {
                    let name = palette_entry_name(named);
                    name == Some(UNKNOWN_BLOCK) || name == palette_entry_name(entry)
                },
            );
            if !returns {
                *number = 0;
            }
        }

        let entries: Vec<(V, bool)> = self.entries.iter().map(read).collect();
        let restored =
            PalettedContainer::from_fn(|x, y, z| match usize::from(at[(y * DIM + z) * DIM + x]) {
                0 => values.get(x, y, z),
                number => entries[number - 1].0,
            });
        *values = restored;
        for (index, &number) in at.iter().enumerate() {
            if number != 0 && entries[usize::from(number) - 1].1 {
                palettes.forget(self.layer, self.section, index);
            }
        }
        let unread: Vec<_> = self
            .entries
            .iter()
            .zip(&entries)
            .enumerate()
            .filter(|(_, (_, (_, complete)))| !complete)
            .map(|(index, (tag, _))| (index, tag.clone()))
            .collect();
        // A position without an entry has the index `u16::MAX`, which no entry has.
        let indexes = at.iter().map(|&number| number.wrapping_sub(1));
        palettes.keep_section(self.layer, self.section, &unread, indexes);
    }
}

impl ChunkSections {
    /// The saved palette entry of a block that this server cannot read in full. `y` is absolute.
    #[must_use]
    pub fn unread_block(&self, relative_x: usize, y: i32, relative_z: usize) -> Option<NbtTag> {
        let relative_y = usize::try_from(y - self.min_y).ok()?;
        let index = PaletteLayer::Blocks.index(relative_x, relative_y % 16, relative_z);
        self.unread
            .get(PaletteLayer::Blocks, relative_y / 16, index)
    }

    /// Keeps `entry` as the saved form of a block. Returns `false`, and changes nothing, if the
    /// block does not have the state that this server reads from `entry`.
    pub fn put_unread_block(
        &self,
        relative_x: usize,
        y: i32,
        relative_z: usize,
        entry: NbtTag,
    ) -> bool {
        let (state, complete) = read_palette_entry(&entry);
        let Ok(relative_y) = usize::try_from(y - self.min_y) else {
            return false;
        };
        let (section, relative_y) = (relative_y / 16, relative_y % 16);
        // A block changes under the write lock, with its `forget`.
        let sections = self
            .block_sections
            .read()
            .unwrap_or_else(PoisonError::into_inner);
        let current = sections
            .get(section)
            .map(|blocks| blocks.get(relative_x, relative_y, relative_z));
        if complete || current != Some(state) {
            return false;
        }
        let index = PaletteLayer::Blocks.index(relative_x, relative_y, relative_z);
        self.unread.put(PaletteLayer::Blocks, section, index, entry);
        true
    }
}

#[cfg(test)]
mod tests {
    use super::{PaletteLayer, StoredUnread, UnreadPalettes};
    use crate::chunk::palette::BiomePalette;
    use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};

    fn entry(name: &str) -> NbtTag {
        NbtTag::String(name.into())
    }

    #[test]
    fn a_position_forgets_its_entry_once() {
        let unread = UnreadPalettes::default();
        assert!(!unread.forget(PaletteLayer::Blocks, 0, 5));
        unread.put(PaletteLayer::Blocks, 0, 5, entry("gone:a"));
        unread.put(PaletteLayer::Blocks, 0, 6, entry("gone:a"));
        unread.put(PaletteLayer::NoiseBiomes, 0, 5, entry("gone:b"));

        assert!(unread.forget(PaletteLayer::Blocks, 0, 5));
        assert!(!unread.forget(PaletteLayer::Blocks, 0, 5));
        assert_eq!(unread.get(PaletteLayer::Blocks, 0, 5), None);
        assert_eq!(
            unread.get(PaletteLayer::Blocks, 0, 6),
            Some(entry("gone:a"))
        );
        assert!(unread.forget(PaletteLayer::Blocks, 0, 6));
        assert!(!unread.has_layer(PaletteLayer::Blocks));
        assert!(unread.forget(PaletteLayer::NoiseBiomes, 0, 5));
        assert!(unread.is_empty());
    }

    /// A broken file can claim more entries than a number can name.
    #[test]
    fn too_many_entries_do_not_wrap() {
        let unread = UnreadPalettes::default();
        let entries: Vec<_> = (0..70_000).map(|i| (i, NbtTag::Int(i as i32))).collect();
        let layer = PaletteLayer::NoiseBiomes;
        unread.keep_section(layer, 0, &entries, [0, u16::MAX].into_iter());
        assert_eq!(unread.get(layer, 0, 0), Some(NbtTag::Int(0)));
        let last = i32::from(u16::MAX);
        assert_eq!(unread.get(layer, 0, 1), Some(NbtTag::Int(last)));

        let mut tag = NbtCompound::new();
        tag.put_string("Layer", "noise_biomes".to_string());
        tag.put_int("Section", 0);
        tag.put_list("Entries", vec![NbtTag::Int(0); 70_000]);
        tag.put("At", NbtTag::IntArray(vec![70_000; 64]));
        assert!(StoredUnread::read(&NbtTag::Compound(tag)).is_none());
    }

    /// The second guard: a write that misses [`UnreadPalettes::forget`] does not lose its value.
    #[test]
    fn a_position_with_another_value_has_no_entry_in_a_save() {
        let unread = UnreadPalettes::default();
        unread.put(PaletteLayer::NoiseBiomes, 0, 0, entry("gone:a"));
        unread.put(PaletteLayer::NoiseBiomes, 0, 1, entry("gone:a"));
        let mut biomes = BiomePalette::Homogeneous(4);
        biomes.set(1, 0, 0, 5);
        let section = unread.section(PaletteLayer::NoiseBiomes, 0, &biomes, |_| 4);
        let section = section.unwrap();
        assert_eq!(section.get(0), Some(&entry("gone:a")));
        assert_eq!(section.get(1), None);
        assert!(
            unread
                .section(PaletteLayer::NoiseBiomes, 0, &biomes, |_| 6)
                .is_none()
        );
    }

    /// The numbers of a section are `u16`, and an entry can move to a position again and again.
    #[test]
    fn removed_entries_do_not_fill_the_section() {
        let unread = UnreadPalettes::default();
        unread.put(PaletteLayer::NoiseBiomes, 1, 0, entry("gone:first"));
        for i in 0..200_000 {
            unread.put(PaletteLayer::NoiseBiomes, 1, 1, NbtTag::Int(i));
        }
        assert_eq!(
            unread.get(PaletteLayer::NoiseBiomes, 1, 0),
            Some(entry("gone:first"))
        );
        assert_eq!(
            unread.get(PaletteLayer::NoiseBiomes, 1, 1),
            Some(NbtTag::Int(199_999))
        );
        let section = unread
            .section(
                PaletteLayer::NoiseBiomes,
                1,
                &BiomePalette::default(),
                |_| 0,
            )
            .unwrap();
        let stored = section.to_nbt(PaletteLayer::NoiseBiomes, 1);
        let stored = StoredUnread::read(&stored).unwrap();
        assert_eq!(stored.entries, [entry("gone:first"), NbtTag::Int(199_999)]);
    }
}
