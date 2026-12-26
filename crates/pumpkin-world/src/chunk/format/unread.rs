//! Reads the lists of a saved chunk, and keeps the entries that this server cannot use.

use std::borrow::Borrow;
use std::collections::BTreeSet;
use std::hash::Hash;
use std::sync::{Mutex, PoisonError};

use pumpkin_data::{Block, BlockId, BlockStateId};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;
use pumpkin_util::resource_location::FromResourceLocation;
use rustc_hash::{FxHashMap, FxHashSet};
use tracing::warn;

use super::{DEFAULT_BIOME, palette_biome_id, parse_scheduled_tick};
use crate::block::state_nbt::{palette_entry_name, read_palette_entry, state_compound_parts};
use crate::chunk::palette::{BiomePalette, BlockPalette, PalettedContainer, SectionBiomePalette};
use crate::chunk::unread::{PaletteLayer, StoredUnread, UnreadPalettes, UnreadSection};
use crate::chunk::{ChunkData, ChunkParsingError};
use crate::tick::ScheduledTick;

/// The root tag of a pump chunk that holds the raw entries of its palettes.
pub(super) const PUMP_UNREAD_PALETTES_TAG: &str = "IronPumpkinUnreadPalettes";

/// The palette of a saved section.
#[derive(Debug)]
pub(super) struct SavedPalette<V> {
    pub values: Box<[V]>,
    /// The entries that `values` does not hold in full, with their palette indexes.
    pub unread: Vec<(usize, NbtTag)>,
}

impl<V> SavedPalette<V> {
    fn read<E>(
        entries: impl Iterator<Item: Borrow<NbtTag>>,
        read: impl Fn(&NbtTag) -> Result<(V, bool), E>,
    ) -> Result<Self, E> {
        let mut values = Vec::with_capacity(entries.size_hint().0);
        let mut unread = Vec::new();
        for entry in entries {
            let entry = entry.borrow();
            let (value, complete) = read(entry)?;
            if !complete {
                unread.push((values.len(), entry.clone()));
            }
            values.push(value);
        }
        Ok(Self {
            values: values.into_boxed_slice(),
            unread,
        })
    }

    pub(super) fn single(value: V) -> Self {
        Self {
            values: Box::new([value]),
            unread: Vec::new(),
        }
    }

    /// Keeps the unread entries at the positions that `data` gives them.
    pub(super) fn keep_unread<const DIM: usize>(
        &self,
        palettes: &UnreadPalettes,
        layer: PaletteLayer,
        section: usize,
        data: Option<&[i64]>,
        min_bits: u8,
    ) {
        if self.unread.is_empty() {
            return;
        }
        let indexes: Vec<u16> = (0..=u16::MAX).take(self.values.len()).collect();
        let indexes = PalettedContainer::<u16, DIM>::from_palette_and_packed_data(
            &indexes,
            data.unwrap_or_default(),
            min_bits,
        );
        palettes.keep_section(layer, section, &self.unread, indexes.iter());
    }
}

/// A palette is a list of names and compounds, or of the ids that Pumpkin wrote before.
pub(super) fn extract_u16_array(
    tag: &NbtTag,
    data_version: i32,
) -> Option<SavedPalette<BlockStateId>> {
    let read = |tag: &NbtTag| Ok::<_, std::convert::Infallible>(read_palette_entry(tag));
    let palette = match tag {
        NbtTag::IntArray(ids) => SavedPalette::read(ids.iter().map(|&id| NbtTag::Int(id)), read),
        NbtTag::ByteArray(ids) => SavedPalette::read(ids.iter().map(|&id| NbtTag::Byte(id)), read),
        NbtTag::LongArray(ids) => SavedPalette::read(ids.iter().map(|&id| NbtTag::Long(id)), read),
        NbtTag::List(entries) => SavedPalette::read(entries.iter(), read),
        _ => return None,
    };
    let Ok(mut palette) = palette;
    // The number of an unknown id can be another block in a later version.
    for (_, entry) in &mut palette.unread {
        let id = match entry {
            NbtTag::Byte(id) => i64::from(*id),
            NbtTag::Short(id) => i64::from(*id),
            NbtTag::Int(id) => i64::from(*id),
            NbtTag::Long(id) => *id,
            _ => continue,
        };
        *entry = numeric_state_tag(id, data_version);
    }
    Some(palette)
}

pub(super) fn extract_u8_array(
    tag: &NbtTag,
) -> Result<Option<SavedPalette<u8>>, ChunkParsingError> {
    let read = |tag: &NbtTag| match tag {
        NbtTag::Byte(id) => Ok((*id as u8, true)),
        NbtTag::Int(id) => Ok((*id as u8, true)),
        NbtTag::Short(id) => Ok((*id as u8, true)),
        NbtTag::String(name) => palette_biome_id(name),
        _ => Ok((DEFAULT_BIOME, false)),
    };
    match tag {
        NbtTag::ByteArray(ids) => {
            SavedPalette::read(ids.iter().map(|&id| NbtTag::Byte(id)), read).map(Some)
        }
        NbtTag::IntArray(ids) => {
            SavedPalette::read(ids.iter().map(|&id| NbtTag::Int(id)), read).map(Some)
        }
        NbtTag::List(entries) => SavedPalette::read(entries.iter(), read).map(Some),
        _ => Ok(None),
    }
}

/// The palette and the data of a section for an Anvil save. `unread` has the raw entries of the
/// section, and `tag` gives the entry of each other value.
pub(super) fn save_palette<V: Copy + Default + Eq + Hash, const DIM: usize>(
    values: &PalettedContainer<V, DIM>,
    unread: Option<UnreadSection>,
    min_bits: u8,
    tag: impl Fn(V) -> NbtTag,
) -> NbtCompound {
    let (palette, data) = unread.map_or_else(
        || {
            let bits = values.bits_per_entry().max(min_bits);
            let (palette, data) = values.to_palette_and_packed_data(bits);
            (palette.iter().map(|&value| tag(value)).collect(), data)
        },
        |unread| unread.write(values, min_bits, &tag),
    );
    let mut saved = NbtCompound::new();
    if !data.is_empty() {
        saved.put("data", NbtTag::LongArray(data.into_vec()));
    }
    saved.put_list("palette", palette);
    saved
}

/// Takes the root list `name` out of `root`.
pub(super) fn take_list(root: &mut NbtCompound, name: &str) -> Vec<NbtTag> {
    match root.child_tags.remove(name) {
        Some(NbtTag::List(list)) => list,
        _ => Vec::new(),
    }
}

/// Puts the entries of the list `name` that this server cannot use in the preserved root tags. A
/// save adds the typed entries to them.
pub(super) fn keep_list(preserved: &mut NbtCompound, name: &str, unread: Vec<NbtTag>) {
    if !unread.is_empty() {
        preserved.put_list(name, unread);
    }
}

/// The scheduled ticks of `list`. `unread` gets the others: a tick of an absent mod stays in the
/// save and never runs.
pub(super) fn read_ticks<T: FromResourceLocation>(
    list: &[NbtTag],
    unread: &mut Vec<NbtTag>,
) -> Vec<ScheduledTick<T>> {
    let mut ticks = Vec::with_capacity(list.len());
    for tag in list {
        match tag.extract_compound().and_then(parse_scheduled_tick) {
            Some(tick) => ticks.push(tick),
            None => unread.push(tag.clone()),
        }
    }
    ticks
}

/// A scheduled tick as the Anvil format stores it.
pub(super) fn tick_tag(pos: BlockPos, delay: i32, priority: i32, target: String) -> NbtTag {
    let mut tick = NbtCompound::new();
    tick.put_int("x", pos.0.x);
    tick.put_int("y", pos.0.y);
    tick.put_int("z", pos.0.z);
    tick.put_int("t", delay);
    tick.put_int("p", priority);
    tick.put_string("i", target);
    NbtTag::Compound(tick)
}

fn block_entity_position(nbt: &NbtCompound) -> Option<BlockPos> {
    Some(BlockPos::new(
        nbt.get_int("x")?,
        nbt.get_int("y")?,
        nbt.get_int("z")?,
    ))
}

/// The block entities of `list` by position. `unread` gets a record without a position, and each
/// record whose position a later one has.
pub(super) fn read_block_entities(
    list: impl IntoIterator<Item = NbtTag>,
    unread: &mut Vec<NbtTag>,
) -> FxHashMap<BlockPos, NbtCompound> {
    let mut block_entities = FxHashMap::default();
    for tag in list {
        let position = tag.extract_compound().and_then(block_entity_position);
        match (position, tag) {
            (Some(position), NbtTag::Compound(nbt)) => {
                let earlier = block_entities.insert(position, nbt);
                unread.extend(earlier.map(NbtTag::Compound));
            }
            (_, tag) => unread.push(tag),
        }
    }
    block_entities
}

/// Drops the unread records whose position has no block entity any more: they go with the block.
pub(super) fn retain_unread_block_entities(
    unread: &mut Vec<NbtTag>,
    block_entities: &[NbtCompound],
) {
    if unread.is_empty() {
        return;
    }
    let positions: FxHashSet<BlockPos> = block_entities
        .iter()
        .filter_map(block_entity_position)
        .collect();
    unread.retain(|tag| {
        tag.extract_compound()
            .and_then(block_entity_position)
            .is_none_or(|position| positions.contains(&position))
    });
}

/// Keeps the unread names of a table of a pump file at the positions of `section` that use them.
/// `read` reads the section with a table that gives each index itself.
pub(super) fn keep_unread_pump_palette<const DIM: usize>(
    palettes: &UnreadPalettes,
    layer: PaletteLayer,
    section: usize,
    table: &SavedPalette<impl Copy>,
    read: impl FnOnce(&[u16]) -> Result<PalettedContainer<u16, DIM>, ChunkParsingError>,
) -> Result<(), ChunkParsingError> {
    let indexes: Vec<u16> = (0..=u16::MAX).take(table.values.len()).collect();
    palettes.keep_section(layer, section, &table.unread, read(&indexes)?.iter());
    Ok(())
}

/// The raw entry of a numeric state id that means nothing in this server. The id is only valid
/// with its data version and the mods of that time, so it never reads as a block again.
pub(super) fn numeric_state_tag(id: i64, data_version: i32) -> NbtTag {
    let mut tag = NbtCompound::new();
    match i32::try_from(id) {
        Ok(id) => tag.put_int("PumpkinStateId", id),
        Err(_) => tag.put_long("PumpkinStateId", id),
    }
    tag.put_int("DataVersion", data_version);
    NbtTag::Compound(tag)
}

/// Whether `state` can stand for the raw `entry` in a pump file. Air stands for a block that is not
/// a vanilla one: a save before the content registry freezes and a build without the placeholder
/// write it.
fn is_block_stand_in(state: BlockStateId, entry: &NbtTag) -> bool {
    let block = Block::from_state_id(state);
    match palette_entry_name(entry).and_then(Block::from_name) {
        Some(saved) if saved.id == block.id => true,
        Some(saved) if saved.id.as_u16() < BlockId::COUNT => false,
        _ => block.is_placeholder() || state == BlockStateId::AIR,
    }
}

/// Reads the raw entries of a pump chunk again and puts the results in its palettes. Returns the
/// tags that have no place in this chunk: they stay in the file.
pub(super) fn restore_pump_palettes(
    tags: Vec<NbtTag>,
    unread: &UnreadPalettes,
    blocks: &mut [BlockPalette],
    noise_biomes: &mut [BiomePalette],
    mut block_biomes: Option<&mut [SectionBiomePalette]>,
) -> Vec<NbtTag> {
    // A mod biome never gets here: its chunk waits for the mod.
    let biome = |tag: &NbtTag| match tag {
        NbtTag::String(name) => palette_biome_id(name).unwrap_or((DEFAULT_BIOME, false)),
        _ => (DEFAULT_BIOME, false),
    };
    let is_biome_stand_in = |value, _: &NbtTag| value == DEFAULT_BIOME;

    let mut waiting = Vec::new();
    let mut found: Vec<StoredUnread> = Vec::new();
    for tag in tags {
        let sections = |layer| match layer {
            PaletteLayer::Blocks => blocks.len(),
            PaletteLayer::NoiseBiomes => noise_biomes.len(),
            PaletteLayer::BlockBiomes => block_biomes.as_ref().map_or(0, |sections| sections.len()),
        };
        let stored =
            StoredUnread::read(&tag).filter(|stored| stored.section < sections(stored.layer));
        let has_place = stored.is_some_and(|stored| {
            let palette = (stored.layer, stored.section);
            let earlier = found
                .iter_mut()
                .find(|earlier| (earlier.layer, earlier.section) == palette);
            // The later tag is the newer one.
            if let Some(earlier) = earlier {
                return earlier.merge(&stored);
            }
            found.push(stored);
            true
        });
        if !has_place {
            waiting.push(tag);
        }
    }
    for stored in found {
        let section = stored.section;
        match stored.layer {
            PaletteLayer::Blocks => {
                let palette = &mut blocks[section];
                stored.restore(palette, unread, read_palette_entry, is_block_stand_in);
            }
            PaletteLayer::NoiseBiomes => {
                let palette = &mut noise_biomes[section];
                stored.restore(palette, unread, biome, is_biome_stand_in);
            }
            PaletteLayer::BlockBiomes => {
                if let Some(sections) = &mut block_biomes {
                    let palette = &mut sections[section];
                    stored.restore(palette, unread, biome, is_biome_stand_in);
                }
            }
        }
    }
    waiting
}

impl ChunkData {
    /// The raw entries of the palettes in the form of [`PUMP_UNREAD_PALETTES_TAG`].
    pub(super) fn pump_unread_palettes(
        &self,
        blocks: &[BlockPalette],
        noise_biomes: &[BiomePalette],
        block_biomes: Option<&[SectionBiomePalette]>,
    ) -> Vec<NbtTag> {
        let unread = &self.section.unread;
        if unread.is_empty() {
            return Vec::new();
        }
        let plains = |_: &NbtTag| DEFAULT_BIOME;
        let blocks = blocks.iter().enumerate().filter_map(|(i, palette)| {
            let layer = PaletteLayer::Blocks;
            let kept = unread.section(layer, i, palette, |tag| read_palette_entry(tag).0)?;
            Some(kept.to_nbt(layer, i))
        });
        let noise_biomes = noise_biomes.iter().enumerate().filter_map(|(i, palette)| {
            let layer = PaletteLayer::NoiseBiomes;
            Some(unread.section(layer, i, palette, plains)?.to_nbt(layer, i))
        });
        let block_biomes = block_biomes.into_iter().flatten().enumerate();
        let block_biomes = block_biomes.filter_map(|(i, palette)| {
            let layer = PaletteLayer::BlockBiomes;
            Some(unread.section(layer, i, palette, plains)?.to_nbt(layer, i))
        });
        blocks.chain(noise_biomes).chain(block_biomes).collect()
    }
}

/// What the reports named so far.
static REPORTED: Mutex<BTreeSet<(&'static str, String)>> = Mutex::new(BTreeSet::new());

/// Warns once per name for the whole process about saved content that this server cannot use. A
/// world without one of its mods has the same name in thousands of chunks.
pub(super) fn report_unread_once((x, z): (i32, i32), kind: &'static str, name: &str, more: &str) {
    let mut reported = REPORTED.lock().unwrap_or_else(PoisonError::into_inner);
    if reported.insert((kind, name.to_string())) {
        warn!(
            "Chunk [{x}, {z}] has the {kind} {name}{more}, which this server cannot use: it stays in the save and works again when its mod or data pack returns. Other chunks with it are not logged"
        );
    }
}

/// Reports the part of a saved chunk below its dimension, whose blocks are at `heights`.
pub(in crate::chunk) fn report_sections_below(
    chunk: Vector2<i32>,
    dimension: &str,
    heights: std::ops::Range<i32>,
) {
    let heights = format!(" (y {} to {})", heights.start, heights.end - 1);
    report_unread_once((chunk.x, chunk.y), "part below", dimension, &heights);
}

/// Moves the palettes of [`PUMP_UNREAD_PALETTES_TAG`] that wait for a section up by `sections`: they
/// count from the lowest section of the chunk.
pub(in crate::chunk) fn move_waiting_palettes(preserved: &mut NbtCompound, sections: usize) {
    if sections == 0 {
        return;
    }
    let mut waiting = take_list(preserved, PUMP_UNREAD_PALETTES_TAG);
    for tag in &mut waiting {
        if let NbtTag::Compound(tag) = tag
            && let Some(section) = tag.get_int("Section")
        {
            tag.put_int("Section", section.saturating_add(sections as i32));
        }
    }
    keep_list(preserved, PUMP_UNREAD_PALETTES_TAG, waiting);
}

/// Reports the raw parts of a chunk that was read.
pub(super) fn report_unread(
    chunk: Vector2<i32>,
    palettes: &UnreadPalettes,
    preserved: &NbtCompound,
) {
    let chunk = (chunk.x, chunk.y);
    for (layer, entry) in palettes.entries() {
        let (name, properties) = match &entry {
            NbtTag::String(name) => (Some(&**name), None),
            NbtTag::Compound(entry) => state_compound_parts(entry),
            _ => (None, None),
        };
        let name = name.unwrap_or("without a name");
        let kind = match layer {
            PaletteLayer::Blocks if Block::from_name(name).is_some() => "block properties of",
            PaletteLayer::Blocks => "block",
            PaletteLayer::NoiseBiomes | PaletteLayer::BlockBiomes => "biome",
        };
        let properties: Vec<String> = properties
            .into_iter()
            .flat_map(|tag| &tag.child_tags)
            .map(|(key, value)| format!(" {key}={}", value.extract_string().unwrap_or("?")))
            .collect();
        report_unread_once(chunk, kind, name, &properties.concat());
    }
    for (list, kind, name) in [
        ("block_ticks", "block tick", "i"),
        ("fluid_ticks", "fluid tick", "i"),
        ("block_entities", "block entity record", "id"),
    ] {
        for entry in preserved.get_list(list).unwrap_or_default() {
            let named = entry
                .extract_compound()
                .and_then(|tag| tag.get_string(name));
            report_unread_once(chunk, kind, named.unwrap_or("without a name"), "");
        }
    }
}
