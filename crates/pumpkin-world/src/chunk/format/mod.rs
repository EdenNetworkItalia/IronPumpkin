use std::{
    cell::{Cell, RefCell},
    collections::BTreeSet,
    hash::Hash,
    path::PathBuf,
    str::FromStr,
    sync::{
        RwLock,
        atomic::{AtomicBool, AtomicU64, Ordering},
    },
};

use bytes::{Buf, BufMut, Bytes};
use pumpkin_data::{
    Block, BlockId, BlockStateId, biome::Biome, chunk::ChunkStatus, fluid::Fluid,
    structures::StructureKeys,
};
use pumpkin_nbt::{compound::NbtCompound, unread::Unread};
use pumpkin_util::resource_location::{FromResourceLocation, ResourceLocation, ToResourceLocation};
use rustc_hash::FxHashMap;
use tracing::warn;

use crate::{
    block::BlockStateCodec,
    block::state_nbt::{
        is_unregistered_mod_block, palette_entry, palette_entry_name, palette_state,
        read_palette_entry, unknown_block_state,
    },
    chunk::{
        ChunkEntityData, ChunkReadingError, ChunkSerializingError,
        format::anvil::{SingleChunkDataSerializer, WORLD_DATA_VERSION},
        io::{Dirtiable, converter::ChunkConversionError, file_manager::PathFromLevelFolder},
        post_processing::{POST_PROCESSING_TAG, PostProcessing},
    },
    generation::{
        section_coords,
        structure::start::{StructureStart, unpack_chunk_pos},
    },
    level::LevelFolder,
    tick::{ScheduledTick, TickPriority, scheduler::ChunkTickScheduler},
    world_info::is_readable_data_version,
};
use pumpkin_util::math::position::BlockPos;
use pumpkin_util::math::vector2::Vector2;

use super::{
    ChunkData, ChunkHeightmaps, ChunkLight, ChunkParsingError, ChunkSections,
    palette::{
        BIOME_DISK_MIN_BITS, BLOCK_DISK_MIN_BITS, BiomePalette, BlockPalette, PalettedContainer,
        SectionBiomePalette,
    },
    unread::{PaletteLayer, UnreadPalettes},
};
pub mod anvil;
pub mod linear;
pub mod pump;
mod pump_ids;
mod zstd;

const PUMP_CHUNK_VERSION_NAMED_BIOMES: u8 = 3;
const BIOME_ID_COUNT: usize = u8::MAX as usize + 1;
pub(super) type PumpBiomeIds = [u8; BIOME_ID_COUNT];

fn read_pump_biome_names(
    buf: &mut &[u8],
    mut ids: PumpBiomeIds,
    mut resolve: impl FnMut(u8, &str) -> Option<u8>,
) -> Result<PumpBiomeIds, ChunkParsingError> {
    let invalid =
        || ChunkParsingError::ErrorDeserializingChunk("Invalid Pump biome name table".into());
    let count = usize::from(buf.try_get_u16().map_err(|_| invalid())?);
    if count == 0 || count > BIOME_ID_COUNT {
        return Err(invalid());
    }

    let mut seen = [false; BIOME_ID_COUNT];
    for _ in 0..count {
        let id = usize::from(buf.try_get_u8().map_err(|_| invalid())?);
        let len = usize::from(buf.try_get_u16().map_err(|_| invalid())?);
        if len == 0 || buf.remaining() < len || std::mem::replace(&mut seen[id], true) {
            return Err(invalid());
        }
        let name = std::str::from_utf8(&buf[..len]).map_err(|_| invalid())?;
        buf.advance(len);
        ids[id] = resolve(id as u8, name)
            .ok_or_else(|| ChunkParsingError::MissingCustomBiome(name.into()))?;
    }
    Ok(ids)
}

/// Root tags `internal_from_bytes` consumes or `internal_to_bytes` regenerates.
/// Everything else a chunk carries is data this server does not model, and it
/// rides through a load/save cycle untouched rather than being dropped.
const MODELLED_ROOT_TAGS: &[&str] = &[
    "DataVersion",
    "xPos",
    "yPos",
    "zPos",
    "Status",
    "status",
    "Heightmaps",
    "sections",
    "block_entities",
    "block_ticks",
    "fluid_ticks",
    "isLightOn",
    "InhabitedTime",
    "PumpkinCustomData",
    "BukkitValues",
    // The `structures` field and the attachment codec own these two.
    "structures",
    crate::attachments::ATTACHMENTS_NBT_KEY,
    crate::attachments::REPLACED_NBT_KEY,
    // The `post_processing` field owns the marks: a preserved copy would bring back marks that
    // already ran.
    POST_PROCESSING_TAG,
];

fn preserved_root_tags(root_tag: &NbtCompound) -> NbtCompound {
    let mut preserved = NbtCompound::new();
    for (name, tag) in &root_tag.child_tags {
        let modelled = MODELLED_ROOT_TAGS.contains(&&**name);
        // Without a mod that registers an attachment type, nothing else keeps the attachments.
        let unread_attachments = &**name == crate::attachments::ATTACHMENTS_NBT_KEY
            && crate::attachments::CHUNK_ATTACHMENT_CODEC.get().is_none();
        if !modelled || unread_attachments {
            preserved.put(name, tag.clone());
        }
    }
    preserved
}

mod ironpumpkin;
mod pump_block_biomes;
mod unread;
use pump_block_biomes::{PUMP_BLOCK_BIOMES_TAG, pump_block_biomes, read_pump_block_biomes};
use unread::{
    PUMP_UNREAD_PALETTES_TAG, SavedPalette, extract_u8_array, extract_u16_array, keep_list,
    keep_unread_pump_palette, numeric_state_tag, read_block_entities, read_ticks, report_unread,
    restore_pump_palettes, retain_unread_block_entities, save_palette, take_list, tick_tag,
};
pub(super) use unread::{move_waiting_palettes, report_sections_below};

impl SingleChunkDataSerializer for ChunkData {
    #[inline]
    fn from_bytes(bytes: &Bytes, pos: Vector2<i32>) -> Result<Self, ChunkReadingError> {
        Self::internal_from_bytes(bytes, pos).map_err(ChunkReadingError::ParsingError)
    }

    #[inline]
    fn to_bytes(&self) -> Result<Bytes, ChunkSerializingError> {
        self.internal_to_bytes()
    }

    #[inline]
    fn to_pump_bytes(&self) -> Result<Bytes, ChunkSerializingError> {
        self.internal_to_pump_bytes()
    }

    #[inline]
    fn position(&self) -> (i32, i32) {
        (self.x, self.z)
    }
}

impl PathFromLevelFolder for ChunkData {
    #[inline]
    fn file_path(folder: &LevelFolder, file_name: &str) -> PathBuf {
        folder.region_folder.join(file_name)
    }
}

impl Dirtiable for ChunkData {
    #[inline]
    fn mark_dirty(&self, flag: bool) {
        self.dirty.store(flag, Ordering::Relaxed);
    }

    #[inline]
    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }
}

/// The section stores `Y` as a byte, short, int or long depending on who wrote
/// the file. The datafixer writes ints. Reading only bytes would map every int
/// section to `Y = 0`, and they would overwrite each other.
fn section_y(section: &NbtCompound) -> i32 {
    use pumpkin_nbt::tag::NbtTag;

    match section.get("Y") {
        Some(NbtTag::Byte(value)) => i32::from(*value),
        Some(NbtTag::Short(value)) => i32::from(*value),
        Some(NbtTag::Int(value)) => *value,
        Some(NbtTag::Long(value)) => i32::try_from(*value).unwrap_or(0),
        _ => 0,
    }
}

/// What vanilla does when `yPos` is missing, for example after it upgrades a
/// world in place: the lowest section that stores biomes, and never above 0.
/// That gives `-4` in the Overworld and `0` in the Nether and End, which are
/// the section minimums of those dimensions.
fn lowest_biome_section_y(root_tag: &NbtCompound) -> Option<i32> {
    let sections = root_tag.get_list("sections")?;
    sections
        .iter()
        .filter_map(|tag| match tag {
            pumpkin_nbt::tag::NbtTag::Compound(compound)
                if compound.has("biomes") || compound.has("noise_biomes") =>
            {
                Some(section_y(compound))
            }
            _ => None,
        })
        .min()
        .map(|y| y.min(0))
}

/// The biome of a section whose palette names none, or one the registry does not know. Vanilla
/// and the chunk writer use plains too.
const DEFAULT_BIOME: u8 = Biome::PLAINS.id;

/// The id of a biome palette entry. A biome of a namespace other than `minecraft` that is not
/// registered may belong to a plugin that registers it later, so the chunk waits for it. Any
/// other unknown name loads as plains, as vanilla `PalettedContainer` reads it. Then the second
/// value is `false`, and the save keeps the name.
fn palette_biome_id(name: &str) -> Result<(u8, bool), ChunkParsingError> {
    let vanilla_name = name.strip_prefix("minecraft:");
    if let Some(biome) = Biome::from_name(vanilla_name.unwrap_or(name)) {
        return Ok((biome.id, true));
    }
    if let Some(custom) = crate::biome::custom::id(name) {
        return Ok((custom, true));
    }
    if vanilla_name.is_none() && name.contains(':') {
        return Err(ChunkParsingError::MissingCustomBiome(Box::from(name)));
    }
    Ok((DEFAULT_BIOME, false))
}

fn read_section_biomes<const DIM: usize>(
    biomes: &NbtCompound,
    unread: &UnreadPalettes,
    layer: PaletteLayer,
    section: usize,
) -> Result<PalettedContainer<u8, DIM>, ChunkParsingError> {
    let palette = biomes
        .get("palette")
        .map(extract_u8_array)
        .transpose()?
        .flatten()
        .unwrap_or_else(|| SavedPalette::single(DEFAULT_BIOME));
    let data = biomes.get_long_array("data");
    palette.keep_unread::<DIM>(unread, layer, section, data, BIOME_DISK_MIN_BITS);
    Ok(PalettedContainer::<u8, DIM>::from_disk_nbt(
        ChunkSectionBiomes {
            data: data.map(Box::from),
            palette: palette.values,
        },
    ))
}

/// `custom_name` gives the name of a biome that the vanilla registry does not have.
fn write_section_biomes<const DIM: usize>(
    biomes: &PalettedContainer<u8, DIM>,
    unread: &UnreadPalettes,
    layer: PaletteLayer,
    section: usize,
    custom_name: impl Fn(u8) -> Option<Box<str>>,
) -> NbtCompound {
    use pumpkin_nbt::tag::NbtTag;

    let name = |id| {
        NbtTag::String(custom_name(id).unwrap_or_else(|| {
            let name = Biome::from_id(id).map_or("plains", |biome| biome.registry_id);
            pumpkin_data::dynamic::namespaced_name(name)
                .into_owned()
                .into()
        }))
    };
    let unread = unread.section(layer, section, biomes, |_| DEFAULT_BIOME);
    save_palette(biomes, unread, BIOME_DISK_MIN_BITS, name)
}

/// Vanilla `SavedTick.filterTickListForChunk`: a saved tick outside its chunk is dropped.
fn chunk_ticks<T: Hash + Eq + 'static>(
    ticks: Vec<ScheduledTick<&T>>,
    chunk: Vector2<i32>,
) -> ChunkTickScheduler<&T> {
    ticks
        .into_iter()
        .filter(|tick| tick.position.chunk_position() == chunk)
        .collect()
}

fn parse_scheduled_tick<T>(nbt: &pumpkin_nbt::compound::NbtCompound) -> Option<ScheduledTick<T>>
where
    T: FromResourceLocation,
{
    let x = nbt.get_int("x")?;
    let y = nbt.get_int("y")?;
    let z = nbt.get_int("z")?;
    let delay = nbt.get_int("t")?;
    let priority = TickPriority::by_value(nbt.get_int("p")?);
    let res_loc_str = nbt.get_string("i")?;
    let res_loc = ResourceLocation::from_str(res_loc_str).ok()?;
    let value = T::from_resource_location(&res_loc)?;
    Some(ScheduledTick {
        delay,
        priority,
        position: BlockPos::new(x, y, z),
        value,
    })
}

/// Restores the sky sections a writer left out because they are uniformly lit. Everything above
/// the highest stored array is open sky; absent sections below it stay dark.
///
/// Mirrors vanilla `SkyLightSectionStorage::getLightValue`, which answers 15 above the top
/// section it holds data for. Nothing is stored below the world, so a chunk without any sky
/// array at all (the nether) is left untouched.
///
// TODO: vanilla also reconstructs an absent section *inside* the band, by repeating the bottom
// row of the nearest stored section above it (`SkyLightSectionStorage::createDataLayer` ->
// `repeatFirstLayer`). Pumpkin never writes that shape, so this only matters for imported
// vanilla saves whose band has a gap.
fn restore_open_sky(sky_lights: &mut [LightContainer]) {
    let Some(top) = sky_lights
        .iter()
        .rposition(|container| matches!(container, LightContainer::Full(_)))
    else {
        return;
    };

    for container in &mut sky_lights[top + 1..] {
        *container = LightContainer::Empty(15);
    }
}

/// The highest sky section the writer must store for `restore_open_sky` to rebuild the column:
/// the topmost section that isn't open sky, or the bottom one when every section is. `None` when
/// the whole column is dark, which reloads correctly without any array.
fn top_stored_sky_section(sky_lights: &[LightContainer]) -> Option<usize> {
    if sky_lights
        .iter()
        .all(|container| matches!(container, LightContainer::Empty(0)))
    {
        return None;
    }

    Some(
        sky_lights
            .iter()
            .rposition(|container| !matches!(container, LightContainer::Empty(15)))
            .unwrap_or(0),
    )
}

// Per-section light flags in the Pump format. A layer with neither flag is dark.
const PUMP_BLOCK_LIGHT_FULL: u8 = 1;
const PUMP_SKY_LIGHT_FULL: u8 = 1 << 1;
const PUMP_BLOCK_LIGHT_UNIFORM: u8 = 1 << 2;
const PUMP_SKY_LIGHT_UNIFORM: u8 = 1 << 3;

/// Current native `PCHK` chunk payload schema version (PUMP 1.1.0).
///
/// Every save writes this version, and legacy v1-v3 chunks are upgraded to it on startup.
/// Builds before PUMP 1.1 can't read v4, so rolling back needs a backup made before the upgrade.
/// Builds before signed tick delays misread a saved `t` outside 0..=255 (Pump clamps it, Anvil
/// wraps it) and fail on a tick list over 65536 entries, so the same applies to them.
/// A newer version is refused, so the stored chunk is not regenerated.
pub(crate) const PUMP_CHUNK_VERSION: u8 = 4;

const PUMP_HEIGHTMAP_WORLD_SURFACE: u8 = 0;
const PUMP_HEIGHTMAP_MOTION_BLOCKING: u8 = 4;
const PUMP_HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES: u8 = 5;

const PUMP_MAX_STRING_BYTES: usize = 1024;
const PUMP_MAX_BLOCK_PROPERTIES: usize = 64;
const PUMP_MAX_HEIGHTMAPS: usize = 16;
const PUMP_MAX_HEIGHTMAP_LONGS: usize = 256;

fn write_pump_str(out: &mut Vec<u8>, s: &str) {
    let bytes = s.as_bytes();
    out.put_u16(bytes.len() as u16);
    out.extend_from_slice(bytes);
}

fn write_pump_resource_location(out: &mut Vec<u8>, name: &str) {
    if name.contains(':') {
        write_pump_str(out, name);
    } else {
        let len = "minecraft:".len() + name.len();
        out.put_u16(len as u16);
        out.extend_from_slice(b"minecraft:");
        out.extend_from_slice(name.as_bytes());
    }
}

fn read_pump_str<'a>(buf: &mut &'a [u8], what: &str) -> Result<&'a str, ChunkParsingError> {
    if buf.remaining() < 2 {
        return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
            "Unexpected EOF reading {what} length"
        )));
    }
    let len = buf.get_u16() as usize;
    if len > PUMP_MAX_STRING_BYTES || buf.remaining() < len {
        return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
            "Invalid {what} length {len}"
        )));
    }
    let raw = &buf[..len];
    buf.advance(len);
    if raw.contains(&0) {
        return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
            "Null byte in {what}"
        )));
    }
    std::str::from_utf8(raw).map_err(|err| {
        ChunkParsingError::ErrorDeserializingChunk(format!("Invalid UTF-8 in {what}: {err}"))
    })
}

fn read_pump_v4_block_state_table(
    buf: &mut &[u8],
    unregistered: &Cell<Option<Box<str>>>,
) -> Result<SavedPalette<BlockStateId>, ChunkParsingError> {
    if buf.remaining() < 2 {
        return Err(ChunkParsingError::ErrorDeserializingChunk(
            "Unexpected EOF reading block state table count".into(),
        ));
    }
    let count = buf.get_u16() as usize;
    let mut table = Vec::with_capacity(count);
    let mut unread = Vec::new();
    let mut properties = Vec::new();
    for _ in 0..count {
        let name = read_pump_str(buf, "block state name")?;
        if !buf.has_remaining() {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Unexpected EOF reading block property count".into(),
            ));
        }
        let prop_count = buf.get_u8() as usize;
        if prop_count > PUMP_MAX_BLOCK_PROPERTIES {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Block property count {prop_count} exceeds maximum {PUMP_MAX_BLOCK_PROPERTIES}"
            )));
        }
        properties.clear();
        for _ in 0..prop_count {
            let key = read_pump_str(buf, "block property key")?;
            let value = read_pump_str(buf, "block property value")?;
            properties.push((key, value));
        }
        if is_unregistered_mod_block(name) {
            unregistered.set(Some(name.into()));
        }
        let (state, complete) = palette_state(name, &properties);
        if !complete {
            unread.push((table.len(), palette_entry(name, &properties)));
        }
        table.push(state);
    }
    Ok(SavedPalette {
        values: table.into_boxed_slice(),
        unread,
    })
}

fn read_pump_v4_biome_table(
    buf: &mut &[u8],
    mut resolve: impl FnMut(u8, &str) -> Option<u8>,
) -> Result<SavedPalette<u8>, ChunkParsingError> {
    if buf.remaining() < 2 {
        return Err(ChunkParsingError::ErrorDeserializingChunk(
            "Unexpected EOF reading biome table count".into(),
        ));
    }
    let count = buf.get_u16() as usize;
    let mut table = Vec::with_capacity(count);
    let mut unread = Vec::new();
    let mut next_custom_id = u8::MAX;
    for _ in 0..count {
        let name = read_pump_str(buf, "biome name")?;
        let key = name.strip_prefix("minecraft:").unwrap_or(name);
        let id = if let Some(biome) = Biome::from_name(key) {
            biome.id
        } else {
            while Biome::from_id(next_custom_id).is_some() && next_custom_id > 0 {
                next_custom_id -= 1;
            }
            if let Some(custom) = resolve(next_custom_id, name) {
                next_custom_id = next_custom_id.saturating_sub(1);
                custom
            } else {
                let (id, complete) = palette_biome_id(name)?;
                if !complete {
                    let name = pumpkin_nbt::tag::NbtTag::String(name.into());
                    unread.push((table.len(), name));
                }
                id
            }
        };
        table.push(id);
    }
    Ok(SavedPalette {
        values: table.into_boxed_slice(),
        unread,
    })
}

/// The names of the table with their blocks. A block that is not registered has no block here.
fn read_pump_v4_block_table<'a>(
    buf: &mut &'a [u8],
) -> Result<Vec<(&'a str, Option<&'static Block>)>, ChunkParsingError> {
    if buf.remaining() < 2 {
        return Err(ChunkParsingError::ErrorDeserializingChunk(
            "Unexpected EOF reading block tick table count".into(),
        ));
    }
    let count = buf.get_u16() as usize;
    let mut table = Vec::with_capacity(count);
    for _ in 0..count {
        let name = read_pump_str(buf, "block tick target")?;
        table.push((name, Block::from_name(name)));
    }
    Ok(table)
}

fn read_pump_v4_fluid_table<'a>(
    buf: &mut &'a [u8],
) -> Result<Vec<(&'a str, Option<&'static Fluid>)>, ChunkParsingError> {
    if buf.remaining() < 2 {
        return Err(ChunkParsingError::ErrorDeserializingChunk(
            "Unexpected EOF reading fluid tick table count".into(),
        ));
    }
    let count = buf.get_u16() as usize;
    let mut table = Vec::with_capacity(count);
    for _ in 0..count {
        let name = read_pump_str(buf, "fluid tick target")?;
        let key = name.strip_prefix("minecraft:").unwrap_or(name);
        table.push((name, Fluid::from_registry_key(key)));
    }
    Ok(table)
}

/// How one light layer of a section is stored in the Pump format.
enum PumpLight<'a> {
    Full(&'a [u8]),
    /// A single nonzero level, stored as one byte.
    Uniform(u8),
    Dark,
}

fn pump_light_payload(container: Option<&LightContainer>) -> PumpLight<'_> {
    match container {
        Some(LightContainer::Full(data)) if data.len() == LightContainer::ARRAY_SIZE => {
            PumpLight::Full(data)
        }
        Some(LightContainer::Empty(level)) if *level != 0 => PumpLight::Uniform(*level),
        _ => PumpLight::Dark,
    }
}

fn read_pump_light(
    buf: &mut &[u8],
    light_flags: u8,
    full_flag: u8,
    uniform_flag: u8,
    what: &str,
) -> Result<LightContainer, ChunkParsingError> {
    if light_flags & full_flag != 0 {
        if buf.remaining() < LightContainer::ARRAY_SIZE {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Unexpected EOF reading {what}"
            )));
        }
        let data: Box<[u8]> = buf[..LightContainer::ARRAY_SIZE].into();
        buf.advance(LightContainer::ARRAY_SIZE);
        Ok(LightContainer::Full(data))
    } else if light_flags & uniform_flag != 0 {
        if !buf.has_remaining() {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Unexpected EOF reading {what}"
            )));
        }
        let level = buf.get_u8();
        if level > 15 {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Invalid {what} level {level}"
            )));
        }
        Ok(LightContainer::Empty(level))
    } else {
        Ok(LightContainer::Empty(0))
    }
}
const fn check_chunk_data_version(data_version: i32) -> Result<(), ChunkParsingError> {
    if is_readable_data_version(data_version) {
        Ok(())
    } else {
        Err(ChunkParsingError::UnsupportedDataVersion(data_version))
    }
}

/// Mods register their blocks after the startup upgrade and the offline conversions have run.
/// Until then a mod block is unknown, and a chunk written back would lose it.
fn content_pending() -> bool {
    pumpkin_data::dynamic::tables().is_none()
}

fn first_unregistered_mod_block(root_tag: &NbtCompound) -> Option<&str> {
    root_tag
        .get_list("sections")?
        .iter()
        .filter_map(|section| {
            section
                .extract_compound()?
                .get_compound("block_states")?
                .get_list("palette")
        })
        .flatten()
        .filter_map(palette_entry_name)
        .find(|name| is_unregistered_mod_block(name))
}

const NOISE_BIOMES_STATUS: &str = chunk_status_name(ChunkStatus::NoiseBiomes);

const fn chunk_status_name(status: ChunkStatus) -> &'static str {
    match status {
        ChunkStatus::Empty => "minecraft:empty",
        ChunkStatus::StructureStarts => "minecraft:structure_starts",
        ChunkStatus::StructureReferences => "minecraft:structure_references",
        ChunkStatus::NoiseBiomes => "minecraft:noise_biomes",
        ChunkStatus::Biomes => "minecraft:biomes",
        ChunkStatus::Terrain => "minecraft:terrain",
        ChunkStatus::Features => "minecraft:features",
        ChunkStatus::InitializeLight => "minecraft:initialize_light",
        ChunkStatus::Light => "minecraft:light",
        ChunkStatus::Spawn => "minecraft:spawn",
        ChunkStatus::Full => "minecraft:full",
    }
}

/// The status of a saved chunk. A chunk that waits for its block biomes has its real status in
/// `retrogen` (vanilla `MoveNoiseBiomesFix`). The tag is taken out, because a save writes a new one
/// with the status of that time.
///
/// An older build saved the real status under `Status`, next to a `status` and a `retrogen` that it
/// had not updated. It could also save partial progress or an unknown stage there, next to the
/// `status` of a complete vanilla chunk: `minecraft:full` always counts.
///
/// The tag of a below zero upgrade stays: only vanilla can finish that upgrade. This server uses
/// the chunk as it is. Its generation would replace the blocks of the old chunk.
fn take_chunk_status(root_tag: &mut NbtCompound) -> ChunkStatus {
    use pumpkin_nbt::tag::NbtTag;

    let retrogen = match root_tag.child_tags.remove("retrogen") {
        Some(NbtTag::Compound(retrogen)) => Some(retrogen),
        _ => None,
    };
    let below_zero =
        !root_tag.has("Status") && retrogen.as_ref().is_some_and(is_below_zero_retrogen);
    let old = root_tag
        .get_string("Status")
        .map_or(ChunkStatus::Empty, parse_chunk_status);
    let status = root_tag.get_string("status").unwrap_or("minecraft:empty");
    let waits = status == NOISE_BIOMES_STATUS;
    let current = retrogen
        .as_ref()
        .filter(|_| waits || below_zero)
        .and_then(|retrogen| retrogen.get_string("target_status"))
        .map_or_else(|| parse_chunk_status(status), parse_chunk_status);
    if below_zero && let Some(retrogen) = retrogen {
        root_tag.put_compound("retrogen", retrogen);
    }
    if old == ChunkStatus::Empty || current == ChunkStatus::Full {
        current
    } else {
        old
    }
}

fn is_below_zero_retrogen(retrogen: &NbtCompound) -> bool {
    retrogen.get_bool("has_below_zero_retrogen") == Some(true)
}

fn parse_chunk_status(name: &str) -> ChunkStatus {
    match name {
        "minecraft:structure_starts" => ChunkStatus::StructureStarts,
        "minecraft:structure_references" => ChunkStatus::StructureReferences,
        "minecraft:noise_biomes" => ChunkStatus::NoiseBiomes,
        "minecraft:biomes" => ChunkStatus::Biomes,
        "minecraft:terrain" | "minecraft:noise" | "minecraft:surface" | "minecraft:carvers" => {
            ChunkStatus::Terrain
        }
        "minecraft:features" => ChunkStatus::Features,
        "minecraft:initialize_light" => ChunkStatus::InitializeLight,
        "minecraft:light" => ChunkStatus::Light,
        "minecraft:spawn" => ChunkStatus::Spawn,
        "minecraft:full" => ChunkStatus::Full,
        _ => ChunkStatus::Empty,
    }
}

/// The heightmaps this server models, by their NBT name.
const fn heightmap_slots(
    heightmaps: &mut ChunkHeightmaps,
) -> [(&'static str, &mut Option<Box<[i64]>>); 3] {
    [
        ("WORLD_SURFACE", &mut heightmaps.world_surface),
        ("MOTION_BLOCKING", &mut heightmaps.motion_blocking),
        (
            "MOTION_BLOCKING_NO_LEAVES",
            &mut heightmaps.motion_blocking_no_leaves,
        ),
    ]
}

/// Runs the NBT parts of a pump chunk saved at `data_version` through the fixes that an Anvil
/// chunk of that version gets. The palettes and the ticks hold ids, which the caller mapped.
fn upgrade_pump_nbt(
    data_version: i32,
    status: &mut ChunkStatus,
    heightmaps: &mut ChunkHeightmaps,
    block_entities: &mut Vec<pumpkin_nbt::tag::NbtTag>,
    preserved_tags: &mut NbtCompound,
) {
    use pumpkin_nbt::tag::NbtTag;

    let mut root = std::mem::take(preserved_tags);
    root.put_string("Status", chunk_status_name(*status).to_string());
    let mut heightmaps_tag = NbtCompound::new();
    for (name, slot) in heightmap_slots(heightmaps) {
        if let Some(heightmap) = slot.take() {
            heightmaps_tag.put(name, NbtTag::LongArray(heightmap.into_vec()));
        }
    }
    root.put_compound("Heightmaps", heightmaps_tag);
    root.put_list("block_entities", std::mem::take(block_entities));

    pumpkin_datafix::update_to_current(
        pumpkin_datafix::DataFixType::Chunk,
        &mut root,
        data_version,
        &pumpkin_datafix::FixContext::default(),
    );

    *status = take_chunk_status(&mut root);
    if let Some(NbtTag::Compound(tag)) = root.child_tags.remove("Heightmaps") {
        for (name, slot) in heightmap_slots(heightmaps) {
            *slot = tag.get_long_array(name).map(Box::from);
        }
    }
    *block_entities = take_list(&mut root, "block_entities");
    root.child_tags.remove("status");
    *preserved_tags = root;
}

impl ChunkData {
    pub fn internal_from_bytes(
        chunk_data: &[u8],
        position: Vector2<i32>,
    ) -> Result<Self, ChunkParsingError> {
        Self::decode_bytes(chunk_data, position, false)
    }

    /// Reads a chunk that is written back without a running level. It fails on a mod block that
    /// may still be registered, so the stored chunk stays as it is.
    pub(crate) fn from_bytes_to_rewrite(
        chunk_data: &[u8],
        position: Vector2<i32>,
    ) -> Result<Self, ChunkParsingError> {
        Self::decode_bytes(chunk_data, position, content_pending())
    }

    #[allow(clippy::too_many_lines)]
    fn decode_bytes(
        chunk_data: &[u8],
        position: Vector2<i32>,
        content_pending: bool,
    ) -> Result<Self, ChunkParsingError> {
        if chunk_data.starts_with(&pump::PUMP_CHUNK_MAGIC) {
            return Self::decode_pump(chunk_data, position, content_pending, |_, name| {
                crate::biome::custom::id(name)
            });
        }

        let is_named = chunk_data.len() >= 3
            && chunk_data[0] == 0x0a
            && chunk_data[1] == 0x00
            && chunk_data[2] == 0x00;

        let mut cursor = std::io::Cursor::new(chunk_data);
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::from_file(&mut cursor);
        let nbt = if is_named {
            pumpkin_nbt::Nbt::read(&mut reader)
        } else {
            pumpkin_nbt::Nbt::read_unnamed(&mut reader)
        }
        .map_err(|e| ChunkParsingError::ErrorDeserializingChunk(e.to_string()))?;

        let mut root_tag = nbt.root_tag;

        // Vanilla reads a missing version as the oldest one.
        let data_version = root_tag.get_int("DataVersion").unwrap_or(-1);
        if root_tag.has("DataVersion") {
            check_chunk_data_version(data_version)?;
        }
        let upgraded = if data_version < WORLD_DATA_VERSION {
            pumpkin_datafix::update_to_current(
                pumpkin_datafix::DataFixType::Chunk,
                &mut root_tag,
                data_version,
                &pumpkin_datafix::FixContext::default(),
            )
        } else {
            false
        };
        if content_pending && let Some(name) = first_unregistered_mod_block(&root_tag) {
            return Err(ChunkParsingError::UnregisteredBlock(name.into()));
        }

        let x_pos = root_tag.get_int("xPos").ok_or_else(|| {
            ChunkParsingError::ErrorDeserializingChunk("Missing xPos".to_string())
        })?;
        let z_pos = root_tag.get_int("zPos").ok_or_else(|| {
            ChunkParsingError::ErrorDeserializingChunk("Missing zPos".to_string())
        })?;

        if x_pos != position.x || z_pos != position.y {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Expected data for chunk {},{} but got it for {},{}!",
                position.x, position.y, x_pos, z_pos,
            )));
        }

        // Vanilla omits yPos when it upgrades a world in place. It uses the
        // dimension minimum for such chunks, which is the lowest section that
        // stores biomes. Do the same instead of rejecting the chunk.
        let min_y_section = match root_tag.get_int("yPos") {
            Some(y_pos) => y_pos,
            None => lowest_biome_section_y(&root_tag).ok_or_else(|| {
                ChunkParsingError::ErrorDeserializingChunk("Missing yPos".to_string())
            })?,
        };

        // Section indices are bytes in this format, and the loops below already
        // treat them as such. Reject a yPos outside that range instead of
        // truncating it, because the untruncated value sizes the vectors below.
        let Ok(min_y_section) = i8::try_from(min_y_section) else {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "yPos {min_y_section} is outside the range of a section index"
            )));
        };

        let mut max_y_section = min_y_section;
        if let Some(sections_list) = root_tag.get_list("sections") {
            for section_tag in sections_list {
                if let pumpkin_nbt::tag::NbtTag::Compound(section_compound) = section_tag {
                    let y = section_y(section_compound) as i8;
                    if y > max_y_section {
                        max_y_section = y;
                    }
                }
            }
        }

        // Pumpkin builds before the 26.4 layout wrote `Status`, with the noise biomes under
        // `biomes`. Vanilla generates such a chunk again, so it is saved again in the new layout.
        let old_layout = root_tag.has("Status");
        // A chunk that waits for its block biomes has another `status` here. Before the features
        // they are computed again from the exact noise biomes.
        let mut has_block_biomes = root_tag.get_string("status").is_some_and(|status| {
            matches!(
                parse_chunk_status(status),
                ChunkStatus::Features
                    | ChunkStatus::InitializeLight
                    | ChunkStatus::Light
                    | ChunkStatus::Spawn
                    | ChunkStatus::Full
            )
        });
        let status = match take_chunk_status(&mut root_tag) {
            // This server computes the noise biomes before the structures and vanilla after them,
            // so the biomes that vanilla saved here are placeholders. The structures of such a
            // chunk are computed again in any case (`ProtoChunk::from_chunk_data`).
            ChunkStatus::StructureStarts | ChunkStatus::StructureReferences => ChunkStatus::Empty,
            status => status,
        };

        let section_count =
            (i32::from(max_y_section) - i32::from(min_y_section) + 1).max(0) as usize;
        let mut block_lights = vec![LightContainer::Empty(0); section_count];
        let mut sky_lights = vec![LightContainer::Empty(0); section_count];
        let mut block_palettes = vec![BlockPalette::default(); section_count];
        let mut biome_palettes = vec![BiomePalette::Homogeneous(DEFAULT_BIOME); section_count];
        let mut block_biomes = vec![SectionBiomePalette::Homogeneous(DEFAULT_BIOME); section_count];
        let unread_palettes = UnreadPalettes::default();

        if let Some(sections_list) = root_tag.get_list("sections") {
            for section_tag in sections_list {
                if let pumpkin_nbt::tag::NbtTag::Compound(section_compound) = section_tag {
                    let y = section_y(section_compound);
                    let Ok(index) = usize::try_from(y.saturating_sub(i32::from(min_y_section)))
                    else {
                        continue;
                    };
                    if index >= section_count {
                        continue;
                    }

                    let block_light = section_compound
                        .get("BlockLight")
                        .and_then(|tag| tag.extract_byte_array())
                        .map(|arr| -> Box<[u8]> {
                            // SAFETY: `arr` is an `i8` slice (`&[i8]`). `u8` and `i8` have identical memory layout, alignment (1 byte), and lifetime.
                            unsafe {
                                Box::from(std::slice::from_raw_parts(
                                    arr.as_ptr().cast::<u8>(),
                                    arr.len(),
                                ))
                            }
                        });

                    let sky_light = section_compound
                        .get("SkyLight")
                        .and_then(|tag| tag.extract_byte_array())
                        .map(|arr| -> Box<[u8]> {
                            // SAFETY: `arr` is an `i8` slice (`&[i8]`). `u8` and `i8` have identical memory layout, alignment (1 byte), and lifetime.
                            unsafe {
                                Box::from(std::slice::from_raw_parts(
                                    arr.as_ptr().cast::<u8>(),
                                    arr.len(),
                                ))
                            }
                        });

                    // `Full` skips the length check `LightContainer::new` makes,
                    // and every reader indexes it up to `ARRAY_SIZE`, so a
                    // short array from disk is dropped instead of stored.
                    block_lights[index] = block_light
                        .filter(|data| data.len() == LightContainer::ARRAY_SIZE)
                        .map_or(LightContainer::Empty(0), LightContainer::Full);
                    sky_lights[index] = sky_light
                        .filter(|data| data.len() == LightContainer::ARRAY_SIZE)
                        .map_or(LightContainer::Empty(0), LightContainer::Full);

                    if let Some(bs_compound) = section_compound.get_compound("block_states") {
                        let data = bs_compound.get_long_array("data");
                        let palette = bs_compound
                            .get("palette")
                            .and_then(|palette| extract_u16_array(palette, data_version))
                            .unwrap_or_else(|| SavedPalette::single(BlockStateId::AIR));
                        palette.keep_unread::<16>(
                            &unread_palettes,
                            PaletteLayer::Blocks,
                            index,
                            data,
                            BLOCK_DISK_MIN_BITS,
                        );

                        block_palettes[index] =
                            BlockPalette::from_disk_nbt(ChunkSectionBlockStates {
                                data: data.map(Box::from),
                                palette: palette.values,
                            });
                    } else {
                        block_palettes[index] = BlockPalette::default();
                    }

                    let biomes = section_compound.get_compound("biomes");
                    let mut noise_biomes = section_compound.get_compound("noise_biomes");
                    if old_layout {
                        noise_biomes = noise_biomes.or(biomes);
                    } else if let Some(biomes) = biomes {
                        let biomes: SectionBiomePalette = read_section_biomes(
                            biomes,
                            &unread_palettes,
                            PaletteLayer::BlockBiomes,
                            index,
                        )?;
                        biome_palettes[index] = biomes.noise_biomes();
                        block_biomes[index] = biomes;
                    } else if noise_biomes.is_some() {
                        has_block_biomes = false;
                    }
                    if let Some(noise_biomes) = noise_biomes {
                        biome_palettes[index] = read_section_biomes(
                            noise_biomes,
                            &unread_palettes,
                            PaletteLayer::NoiseBiomes,
                            index,
                        )?;
                    }
                }
            }
        }

        restore_open_sky(&mut sky_lights);

        // Assemble the LightEngine
        let light_engine = ChunkLight {
            block_light: block_lights.into_boxed_slice(),
            sky_light: sky_lights.into_boxed_slice(),
        };

        // Assemble the ChunkSections
        let min_y = section_coords::section_to_block(i32::from(min_y_section));
        let (random_tick_sections, randomly_ticking_mask) =
            ChunkSections::build_random_tick_sections_cache(&block_palettes);
        let section = ChunkSections {
            count: block_palettes.len(),
            block_sections: RwLock::new(block_palettes.into_boxed_slice()),
            random_tick_sections: RwLock::new(random_tick_sections),
            randomly_ticking_mask: crate::chunk::RandomTickMask::from_bits(randomly_ticking_mask),
            biome_sections: RwLock::new(biome_palettes.into_boxed_slice()),
            block_biomes: RwLock::new(has_block_biomes.then(|| block_biomes.into_boxed_slice())),
            keep_block_biomes: AtomicBool::new(has_block_biomes),
            unread: unread_palettes,
            min_y,
            below: None,
        };

        let heightmaps = root_tag.get_compound("Heightmaps").map_or(
            ChunkHeightmaps {
                world_surface: None,
                motion_blocking: None,
                motion_blocking_no_leaves: None,
            },
            // A heightmap of the wrong length is dropped rather than stored:
            // every reader indexes it by column and would run off the end.
            |h_compound| ChunkHeightmaps {
                world_surface: h_compound
                    .get_long_array("WORLD_SURFACE")
                    .filter(|a| a.len() == ChunkHeightmaps::LONGS)
                    .map(|a| a.to_vec().into_boxed_slice()),
                motion_blocking: h_compound
                    .get_long_array("MOTION_BLOCKING")
                    .filter(|a| a.len() == ChunkHeightmaps::LONGS)
                    .map(|a| a.to_vec().into_boxed_slice()),
                motion_blocking_no_leaves: h_compound
                    .get_long_array("MOTION_BLOCKING_NO_LEAVES")
                    .filter(|a| a.len() == ChunkHeightmaps::LONGS)
                    .map(|a| a.to_vec().into_boxed_slice()),
            },
        );
        let mut preserved_tags = preserved_root_tags(&root_tag);
        let mut unread = Vec::new();
        let list = root_tag.get_list("block_ticks").unwrap_or_default();
        let block_ticks = read_ticks::<&'static Block>(list, &mut unread);
        keep_list(
            &mut preserved_tags,
            "block_ticks",
            std::mem::take(&mut unread),
        );
        let list = root_tag.get_list("fluid_ticks").unwrap_or_default();
        let fluid_ticks = read_ticks::<&'static Fluid>(list, &mut unread);
        keep_list(
            &mut preserved_tags,
            "fluid_ticks",
            std::mem::take(&mut unread),
        );
        let list = root_tag.get_list("block_entities").unwrap_or_default();
        let block_entities = read_block_entities(list.iter().cloned(), &mut unread);
        keep_list(&mut preserved_tags, "block_entities", unread);
        report_unread(position, &section.unread, &preserved_tags);

        let light_correct = root_tag.get_bool("isLightOn").unwrap_or(false);

        let mut custom_data = root_tag
            .get_compound("PumpkinCustomData")
            .or_else(|| root_tag.get_compound("BukkitValues"))
            .cloned()
            .unwrap_or_default();
        let mut post_processing = PostProcessing::read(&root_tag);
        post_processing.take_legacy_sculk_veins(
            &mut custom_data,
            position,
            section.min_y,
            section.count,
        );
        let structures = root_tag
            .get_compound("structures")
            .cloned()
            .unwrap_or_default();

        let chunk = Self {
            section,
            heightmap: std::sync::Mutex::new(heightmaps),
            x: position.x,
            z: position.y,
            // Mark dirty when datafixer upgraded an older chunk so it saves at current version.
            dirty: AtomicBool::new(upgraded || old_layout),
            block_ticks: chunk_ticks(block_ticks, position),
            fluid_ticks: chunk_ticks(fluid_ticks, position),
            block_entity_snapshot_revision: AtomicU64::new(0),
            pending_block_entities: std::sync::Mutex::new(block_entities),
            light_engine: std::sync::Mutex::new(light_engine),
            light_populated: AtomicBool::new(light_correct),
            status,
            blending_data: None,
            inhabited_time: AtomicU64::new(root_tag.get_long("InhabitedTime").unwrap_or(0) as u64),
            custom_data: std::sync::Mutex::new(custom_data),
            structures,
            attachments: crate::attachments::Attachments::default(),
            post_processing: std::sync::Mutex::new(post_processing),
            sky_light_height_cache: std::sync::atomic::AtomicU32::new(0),
            preserved_tags: std::sync::Mutex::new(preserved_tags),
            structure_spawn_bounds: arc_swap::ArcSwapOption::empty(),
        };
        crate::attachments::read_chunk(&chunk, &root_tag);
        Ok(chunk)
    }

    pub fn internal_to_bytes(&self) -> Result<Bytes, ChunkSerializingError> {
        self.to_anvil_bytes(crate::biome::custom::name)
    }

    #[allow(clippy::too_many_lines)]
    fn to_anvil_bytes(
        &self,
        biome_name: impl Fn(u8) -> Option<Box<str>>,
    ) -> Result<Bytes, ChunkSerializingError> {
        use pumpkin_nbt::tag::NbtTag;

        fn extract_light_ref(light: Option<&LightContainer>) -> Option<&[u8]> {
            match light {
                Some(LightContainer::Full(data)) => Some(data.as_ref()),
                _ => None,
            }
        }

        if let Some(whole) = self.joined() {
            return whole.to_anvil_bytes(biome_name);
        }

        let is_light_correct = self
            .light_populated
            .load(std::sync::atomic::Ordering::Relaxed);

        let block_entities_nbt = {
            let entities_guard = self
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            entities_guard.values().cloned().collect::<Vec<_>>()
        };

        let light_lock = self
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let heightmap_lock = self
            .heightmap
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let block_lock = self
            .section
            .block_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let block_biomes_lock = self
            .section
            .block_biomes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let biome_lock = self
            .section
            .biome_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let min_section_y = (self.section.min_y >> 4) as i8;

        let mut root_compound = NbtCompound::new();

        // First, so that every tag this server does model overwrites whatever
        // the chunk arrived with. Going the other way round would let a stale
        // value survive any name missing from `MODELLED_ROOT_TAGS`, which is a
        // worse failure than the dropped tags this exists to prevent.
        {
            let preserved = self
                .preserved_tags
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            for (name, tag) in &preserved.child_tags {
                root_compound.put(name, tag.clone());
            }
        }

        // Of these lists the preserved tags have the entries that this server cannot use.
        let mut block_ticks_list = take_list(&mut root_compound, "block_ticks");
        let mut fluid_ticks_list = take_list(&mut root_compound, "fluid_ticks");
        let mut block_entities_list = take_list(&mut root_compound, "block_entities");

        root_compound.put_int("DataVersion", WORLD_DATA_VERSION);
        root_compound.put_int("xPos", self.x);
        root_compound.put_int("zPos", self.z);
        root_compound.put_int("yPos", section_coords::block_to_section(self.section.min_y));

        let status = chunk_status_name(self.status);
        let before_block_biomes = matches!(
            self.status,
            ChunkStatus::Empty
                | ChunkStatus::StructureStarts
                | ChunkStatus::StructureReferences
                | ChunkStatus::NoiseBiomes
        );
        let below_zero = match root_compound.child_tags.remove("retrogen") {
            Some(NbtTag::Compound(retrogen)) => Some(retrogen).filter(is_below_zero_retrogen),
            _ => None,
        };
        // Vanilla reads the tag of a below zero upgrade only in the second form.
        let block_biomes = block_biomes_lock.as_ref().filter(|_| below_zero.is_none());
        if before_block_biomes || block_biomes.is_some() {
            root_compound.put_string("status", status.to_string());
        } else {
            // The form of vanilla `MoveNoiseBiomesFix`. When vanilla loads the chunk, it computes
            // the block biomes from the noise biomes of the chunk and its neighbours, and keeps
            // everything else.
            root_compound.put_string("status", NOISE_BIOMES_STATUS.to_string());
            let mut retrogen = below_zero.unwrap_or_default();
            retrogen.put_string("target_status", status.to_string());
            if !retrogen.has("statuses_to_rerun") {
                let rerun = NbtTag::String(chunk_status_name(ChunkStatus::Biomes).into());
                retrogen.put_list("statuses_to_rerun", vec![rerun]);
            }
            root_compound.put_compound("retrogen", retrogen);
        }

        let mut heightmaps_compound = NbtCompound::new();
        if let Some(ref arr) = heightmap_lock.world_surface {
            heightmaps_compound.put("WORLD_SURFACE", NbtTag::LongArray(arr.to_vec()));
        }
        if let Some(ref arr) = heightmap_lock.motion_blocking {
            heightmaps_compound.put("MOTION_BLOCKING", NbtTag::LongArray(arr.to_vec()));
        }
        if let Some(ref arr) = heightmap_lock.motion_blocking_no_leaves {
            heightmaps_compound.put("MOTION_BLOCKING_NO_LEAVES", NbtTag::LongArray(arr.to_vec()));
        }
        root_compound.put_compound("Heightmaps", heightmaps_compound);

        let top_stored_sky = top_stored_sky_section(&light_lock.sky_light);

        let mut sections_list = Vec::new();
        for i in 0..self.section.count {
            let mut section_comp = NbtCompound::new();
            let y_val = i as i8 + min_section_y;
            section_comp.put_byte("Y", y_val);

            // block_states
            let state_tag = |id| NbtTag::Compound(BlockStateCodec::state_to_nbt(id));
            let unread_blocks =
                self.section
                    .unread
                    .section(PaletteLayer::Blocks, i, &block_lock[i], |tag| {
                        read_palette_entry(tag).0
                    });
            let bs_comp = save_palette(
                &block_lock[i],
                unread_blocks,
                BLOCK_DISK_MIN_BITS,
                state_tag,
            );
            section_comp.put_compound("block_states", bs_comp);

            // biomes, or the noise biomes that they are computed from
            if let Some(block_biomes) = block_biomes.and_then(|sections| sections.get(i)) {
                let biomes = write_section_biomes(
                    block_biomes,
                    &self.section.unread,
                    PaletteLayer::BlockBiomes,
                    i,
                    &biome_name,
                );
                section_comp.put_compound("biomes", biomes);
            } else {
                let biomes = write_section_biomes(
                    &biome_lock[i],
                    &self.section.unread,
                    PaletteLayer::NoiseBiomes,
                    i,
                    &biome_name,
                );
                section_comp.put_compound("noise_biomes", biomes);
            }

            // block_light
            if let Some(light_data) = extract_light_ref(light_lock.block_light.get(i)) {
                let bytes: Box<[i8]> = light_data.iter().map(|&x| x as i8).collect();
                section_comp.put("BlockLight", NbtTag::ByteArray(bytes));
            }

            // sky_light, uniform sections included where the reader can't infer them
            match light_lock.sky_light.get(i) {
                Some(LightContainer::Full(data)) => {
                    let bytes: Box<[i8]> = data.iter().map(|&x| x as i8).collect();
                    section_comp.put("SkyLight", NbtTag::ByteArray(bytes));
                }
                Some(LightContainer::Empty(level))
                    if top_stored_sky.is_some_and(|top| i == top || (i < top && *level != 0)) =>
                {
                    let packed = (*level << 4 | *level) as i8;
                    let bytes: Box<[i8]> = vec![packed; LightContainer::ARRAY_SIZE].into();
                    section_comp.put("SkyLight", NbtTag::ByteArray(bytes));
                }
                _ => {}
            }

            sections_list.push(NbtTag::Compound(section_comp));
        }
        root_compound.put_list("sections", sections_list);

        block_ticks_list.extend(self.block_ticks.to_vec().into_iter().map(|tick| {
            let target = tick.value.to_resource_location();
            tick_tag(tick.position, tick.delay, tick.priority as i32, target)
        }));
        root_compound.put_list("block_ticks", block_ticks_list);

        fluid_ticks_list.extend(self.fluid_ticks.to_vec().into_iter().map(|tick| {
            let target = tick.value.to_resource_location();
            tick_tag(tick.position, tick.delay, tick.priority as i32, target)
        }));
        root_compound.put_list("fluid_ticks", fluid_ticks_list);

        // The typed records are the last ones: the last record of a position counts.
        retain_unread_block_entities(&mut block_entities_list, &block_entities_nbt);
        block_entities_list.extend(block_entities_nbt.into_iter().map(NbtTag::Compound));
        root_compound.put_list("block_entities", block_entities_list);

        root_compound.put_bool("isLightOn", is_light_correct);
        root_compound.put_long(
            "InhabitedTime",
            self.inhabited_time.load(Ordering::Relaxed) as i64,
        );

        let mut custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        // Same lock as the copy below, so a late quadrant flag can't slip in between.
        crate::lighting::SkyLightHeightMigration::persist_locked(self, &mut custom_data);
        if !custom_data.is_empty() {
            root_compound.put_compound("PumpkinCustomData", custom_data.clone());
        }
        if !self.structures.is_empty() {
            root_compound.put_compound("structures", self.structures.clone());
        }
        self.post_processing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .write(&mut root_compound);
        crate::attachments::write_chunk(self, &mut root_compound);

        let nbt = pumpkin_nbt::Nbt::from(root_compound);
        nbt.try_write().map_err(Into::into)
    }

    pub fn internal_to_pump_bytes(&self) -> Result<Bytes, ChunkSerializingError> {
        self.to_pump_bytes_with_custom_biomes(crate::biome::custom::name)
    }

    #[allow(clippy::too_many_lines)]
    fn to_pump_bytes_with_custom_biomes(
        &self,
        custom_biome_name: impl Fn(u8) -> Option<Box<str>>,
    ) -> Result<Bytes, ChunkSerializingError> {
        if let Some(whole) = self.joined() {
            return whole.to_pump_bytes_with_custom_biomes(custom_biome_name);
        }
        let is_light_correct = self.light_populated.load(Ordering::Relaxed);
        let block_entities_nbt = {
            let entities_guard = self
                .pending_block_entities
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            entities_guard.values().cloned().collect::<Vec<_>>()
        };

        let light_lock = self
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let heightmap_lock = self
            .heightmap
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let block_lock = self
            .section
            .block_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let block_biomes_lock = self
            .section
            .block_biomes
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let biome_lock = self
            .section
            .biome_sections
            .read()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        crate::lighting::SkyLightHeightMigration::persist_locked(self, &mut custom_data);
        let mut preserved_tags = self
            .preserved_tags
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .clone();
        // The binary layout has no field for these parts: they travel as the vanilla root tags.
        self.post_processing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .write(&mut preserved_tags);
        if !self.structures.is_empty() {
            preserved_tags.put_compound("structures", self.structures.clone());
        }
        crate::attachments::write_chunk(self, &mut preserved_tags);
        let mut unread_block_entities = take_list(&mut preserved_tags, "block_entities");
        retain_unread_block_entities(&mut unread_block_entities, &block_entities_nbt);
        keep_list(&mut preserved_tags, "block_entities", unread_block_entities);

        let ws = heightmap_lock
            .world_surface
            .as_deref()
            .filter(|a| a.len() == ChunkHeightmaps::LONGS);
        let mb = heightmap_lock
            .motion_blocking
            .as_deref()
            .filter(|a| a.len() == ChunkHeightmaps::LONGS);
        let mbnl = heightmap_lock
            .motion_blocking_no_leaves
            .as_deref()
            .filter(|a| a.len() == ChunkHeightmaps::LONGS);
        let has_custom = !custom_data.is_empty();

        let status_u8 = match self.status {
            ChunkStatus::Empty => 0,
            ChunkStatus::StructureStarts => 1,
            ChunkStatus::StructureReferences => 2,
            ChunkStatus::Biomes => 3,
            ChunkStatus::Terrain => 4,
            ChunkStatus::Features => 5,
            ChunkStatus::InitializeLight => 6,
            ChunkStatus::Light => 7,
            ChunkStatus::Spawn => 8,
            ChunkStatus::Full => 9,
            // Appended so existing files keep their ids.
            ChunkStatus::NoiseBiomes => 10,
        };

        let block_ticks = self.block_ticks.to_vec();
        let fluid_ticks = self.fluid_ticks.to_vec();

        let mut block_state_table = Vec::new();
        let mut block_state_index = FxHashMap::default();
        let mut biome_table = Vec::new();
        let mut biome_index = FxHashMap::default();
        for i in 0..self.section.count {
            block_lock[i].collect_pump_v4_states(&mut block_state_table, &mut block_state_index);
            biome_lock[i].collect_pump_v4_biomes(&mut biome_table, &mut biome_index);
        }
        if let Some(sections) = block_biomes_lock.as_ref()
            && self.section.keep_block_biomes.load(Ordering::Relaxed)
        {
            for section in sections {
                section.collect_pump_v4_biomes(&mut biome_table, &mut biome_index);
            }
            preserved_tags.put_list(
                PUMP_BLOCK_BIOMES_TAG,
                pump_block_biomes(sections, &biome_lock, &biome_index),
            );
        }

        // The preserved tags have the raw entries that found no place in this chunk.
        let mut unread_palettes = take_list(&mut preserved_tags, PUMP_UNREAD_PALETTES_TAG);
        unread_palettes.extend(
            self.pump_unread_palettes(
                &block_lock,
                &biome_lock,
                block_biomes_lock
                    .as_deref()
                    .filter(|_| self.section.keep_block_biomes.load(Ordering::Relaxed)),
            ),
        );
        keep_list(
            &mut preserved_tags,
            PUMP_UNREAD_PALETTES_TAG,
            unread_palettes,
        );

        let has_preserved = !preserved_tags.is_empty();
        let mut flags = u8::from(is_light_correct);
        if has_custom {
            flags |= 1 << 4;
        }
        // Unmodeled Anvil root tags, so Anvil -> Pump -> Anvil keeps them.
        if has_preserved {
            flags |= 1 << 5;
        }

        let mut block_tick_table: Vec<&'static Block> = Vec::new();
        let mut block_tick_index: FxHashMap<BlockId, u16> = FxHashMap::default();
        for tick in &block_ticks {
            if !block_tick_index.contains_key(&tick.value.id)
                && let Ok(idx) = u16::try_from(block_tick_table.len())
            {
                block_tick_index.insert(tick.value.id, idx);
                block_tick_table.push(tick.value);
            }
        }

        let mut fluid_tick_table: Vec<&'static Fluid> = Vec::new();
        let mut fluid_tick_index: FxHashMap<u16, u16> = FxHashMap::default();
        for tick in &fluid_ticks {
            if !fluid_tick_index.contains_key(&tick.value.id)
                && let Ok(idx) = u16::try_from(fluid_tick_table.len())
            {
                fluid_tick_index.insert(tick.value.id, idx);
                fluid_tick_table.push(tick.value);
            }
        }

        let mut out = Vec::with_capacity(16 * 1024);
        out.extend_from_slice(&pump::PUMP_CHUNK_MAGIC);
        out.put_u8(PUMP_CHUNK_VERSION);
        out.put_i32(WORLD_DATA_VERSION);
        out.put_i32(self.x);
        out.put_i32(self.z);
        out.put_i32(self.section.min_y);
        out.put_u8(status_u8);
        out.put_u8(flags);
        out.put_u64(self.inhabited_time.load(Ordering::Relaxed));

        let heightmaps = [
            (PUMP_HEIGHTMAP_WORLD_SURFACE, ws),
            (PUMP_HEIGHTMAP_MOTION_BLOCKING, mb),
            (PUMP_HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES, mbnl),
        ];
        let heightmap_count = heightmaps.iter().filter(|(_, hm)| hm.is_some()).count() as u8;
        out.put_u8(heightmap_count);
        for (kind, hm) in heightmaps {
            if let Some(arr) = hm {
                out.put_u8(kind);
                out.put_u16(arr.len() as u16);
                for &val in arr {
                    out.put_i64(val);
                }
            }
        }

        out.put_u16(block_state_table.len() as u16);
        for state_id in block_state_table {
            let block = Block::from_state_id(state_id);
            write_pump_resource_location(&mut out, block.name);
            // `property_values` misses the properties of a mod block that have no `Property`.
            let properties = block.string_properties(state_id).unwrap_or_default();
            out.put_u8(properties.len() as u8);
            for (key, value) in properties {
                write_pump_str(&mut out, key);
                write_pump_str(&mut out, value);
            }
        }

        out.put_u16(biome_table.len() as u16);
        for biome_id in biome_table {
            if let Some(biome) = Biome::from_id(biome_id) {
                write_pump_resource_location(&mut out, biome.registry_id);
            } else if let Some(name) = custom_biome_name(biome_id) {
                if name.len() > PUMP_MAX_STRING_BYTES {
                    return Err(ChunkSerializingError::BiomeNameTooLong(biome_id));
                }
                write_pump_str(&mut out, &name);
            } else {
                write_pump_resource_location(&mut out, "plains");
            }
        }

        out.put_u16(block_tick_table.len() as u16);
        for block in block_tick_table {
            write_pump_resource_location(&mut out, block.name);
        }

        out.put_u16(fluid_tick_table.len() as u16);
        for fluid in fluid_tick_table {
            write_pump_resource_location(&mut out, fluid.name);
        }

        out.put_u16(self.section.count as u16);
        for i in 0..self.section.count {
            block_lock[i].write_pump_binary_v4(&mut out, &block_state_index);
            biome_lock[i].write_pump_binary_v4(&mut out, &biome_index);

            let bl = pump_light_payload(light_lock.block_light.get(i));
            let sl = pump_light_payload(light_lock.sky_light.get(i));
            let mut light_flags = 0u8;
            for (payload, full_flag, uniform_flag) in [
                (&bl, PUMP_BLOCK_LIGHT_FULL, PUMP_BLOCK_LIGHT_UNIFORM),
                (&sl, PUMP_SKY_LIGHT_FULL, PUMP_SKY_LIGHT_UNIFORM),
            ] {
                match payload {
                    PumpLight::Full(_) => light_flags |= full_flag,
                    PumpLight::Uniform(_) => light_flags |= uniform_flag,
                    PumpLight::Dark => {}
                }
            }
            out.put_u8(light_flags);
            for payload in [bl, sl] {
                match payload {
                    PumpLight::Full(data) => out.extend_from_slice(data),
                    PumpLight::Uniform(level) => out.put_u8(level),
                    PumpLight::Dark => {}
                }
            }
        }

        out.put_u32(block_ticks.len() as u32);
        for tick in block_ticks {
            out.put_i32(tick.position.0.x);
            out.put_i32(tick.position.0.y);
            out.put_i32(tick.position.0.z);
            out.put_i32(tick.delay);
            out.put_i8(tick.priority as i32 as i8);
            out.put_u16(block_tick_index.get(&tick.value.id).copied().unwrap_or(0));
        }

        out.put_u32(fluid_ticks.len() as u32);
        for tick in fluid_ticks {
            out.put_i32(tick.position.0.x);
            out.put_i32(tick.position.0.y);
            out.put_i32(tick.position.0.z);
            out.put_i32(tick.delay);
            out.put_i8(tick.priority as i32 as i8);
            out.put_u16(fluid_tick_index.get(&tick.value.id).copied().unwrap_or(0));
        }

        out.put_u32(block_entities_nbt.len() as u32);
        for compound in block_entities_nbt
            .into_iter()
            .chain(has_custom.then(|| custom_data.clone()))
            .chain(has_preserved.then_some(preserved_tags))
        {
            let bytes = pumpkin_nbt::Nbt::from(compound).try_write_unnamed()?;
            out.put_u32(bytes.len() as u32);
            out.extend_from_slice(&bytes);
        }

        Ok(out.into())
    }

    pub fn internal_from_pump_bytes(
        chunk_data: &[u8],
        position: Vector2<i32>,
    ) -> Result<Self, ChunkParsingError> {
        Self::decode_pump(chunk_data, position, false, |_, name| {
            crate::biome::custom::id(name)
        })
    }

    /// Conversion runs before plugins register biomes. Keep the IDs local to this chunk.
    pub(crate) fn pump_to_anvil_bytes(
        chunk_data: &[u8],
        position: Vector2<i32>,
    ) -> Result<Bytes, ChunkConversionError> {
        let mut names = std::collections::HashMap::new();
        let chunk = Self::decode_pump(chunk_data, position, content_pending(), |id, name| {
            names.insert(id, Box::<str>::from(name));
            Some(id)
        })
        .map_err(ChunkReadingError::ParsingError)?;
        chunk
            .to_anvil_bytes(|id| names.get(&id).cloned())
            .map_err(Into::into)
    }

    /// Upgrades a legacy `PCHK` v1/v2/v3 payload to v4 while preserving custom biome names
    /// before plugins register them.
    pub(crate) fn upgrade_pump_chunk_bytes(
        chunk_data: &[u8],
        position: Vector2<i32>,
    ) -> Result<Bytes, ChunkConversionError> {
        let mut names = std::collections::HashMap::new();
        let chunk = Self::decode_pump(chunk_data, position, content_pending(), |id, name| {
            names.insert(id, Box::<str>::from(name));
            Some(id)
        })
        .map_err(ChunkReadingError::ParsingError)?;
        chunk
            .to_pump_bytes_with_custom_biomes(|id| names.get(&id).cloned())
            .map_err(Into::into)
    }

    #[allow(clippy::too_many_lines)]
    fn decode_pump(
        chunk_data: &[u8],
        position: Vector2<i32>,
        content_pending: bool,
        mut resolve: impl FnMut(u8, &str) -> Option<u8>,
    ) -> Result<Self, ChunkParsingError> {
        const HEADER_MIN_LEN: usize = 4 + 1 + 4 + 4 + 4 + 4 + 1 + 1 + 8;
        const MAX_SECTIONS: usize = 256;

        if chunk_data.len() < HEADER_MIN_LEN || chunk_data[..4] != pump::PUMP_CHUNK_MAGIC {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Invalid pump chunk header".into(),
            ));
        }

        let mut buf = &chunk_data[4..];
        let version = buf.get_u8();
        if version > PUMP_CHUNK_VERSION {
            return Err(ChunkParsingError::UnsupportedPumpVersion(version));
        }
        if version == 0 {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Invalid pump chunk version 0".into(),
            ));
        }
        let is_v4 = version >= PUMP_CHUNK_VERSION;

        let data_version = buf.get_i32();
        // Legacy PCHK v1/v2/v3 payloads store raw numeric IDs tied to a single DataVersion.
        let ids = if is_v4 {
            check_chunk_data_version(data_version)?;
            pump_ids::PumpIds::Current
        } else {
            pump_ids::PumpIds::for_data_version(data_version)?
        };
        let unregistered = Cell::new(None);
        let x_pos = buf.get_i32();
        let z_pos = buf.get_i32();
        if x_pos != position.x || z_pos != position.y {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Expected data for chunk {},{} but got it for {},{}!",
                position.x, position.y, x_pos, z_pos,
            )));
        }

        let min_y = buf.get_i32();
        let status_u8 = buf.get_u8();
        let flags = buf.get_u8();
        let inhabited_time = buf.get_u64();

        let mut status = match status_u8 {
            1 => ChunkStatus::StructureStarts,
            2 => ChunkStatus::StructureReferences,
            3 => ChunkStatus::Biomes,
            10 => ChunkStatus::NoiseBiomes,
            4 => ChunkStatus::Terrain,
            5 => ChunkStatus::Features,
            6 => ChunkStatus::InitializeLight,
            7 => ChunkStatus::Light,
            8 => ChunkStatus::Spawn,
            9 => ChunkStatus::Full,
            _ => ChunkStatus::Empty,
        };
        let light_correct = (flags & 1) != 0;

        let mut heightmaps = if is_v4 {
            if !buf.has_remaining() {
                return Err(ChunkParsingError::ErrorDeserializingChunk(
                    "Unexpected EOF reading heightmap count".into(),
                ));
            }
            let count = buf.get_u8() as usize;
            if count > PUMP_MAX_HEIGHTMAPS {
                return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                    "Heightmap count {count} exceeds maximum {PUMP_MAX_HEIGHTMAPS}"
                )));
            }
            let mut world_surface = None;
            let mut motion_blocking = None;
            let mut motion_blocking_no_leaves = None;
            for _ in 0..count {
                if buf.remaining() < 3 {
                    return Err(ChunkParsingError::ErrorDeserializingChunk(
                        "Unexpected EOF reading heightmap header".into(),
                    ));
                }
                let kind = buf.get_u8();
                let long_count = buf.get_u16() as usize;
                if long_count > PUMP_MAX_HEIGHTMAP_LONGS || buf.remaining() < long_count * 8 {
                    return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                        "Invalid heightmap long count {long_count}"
                    )));
                }
                if long_count == ChunkHeightmaps::LONGS
                    && matches!(
                        kind,
                        PUMP_HEIGHTMAP_WORLD_SURFACE
                            | PUMP_HEIGHTMAP_MOTION_BLOCKING
                            | PUMP_HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES
                    )
                {
                    let mut hm = Vec::with_capacity(long_count);
                    for _ in 0..long_count {
                        hm.push(buf.get_i64());
                    }
                    let boxed = hm.into_boxed_slice();
                    match kind {
                        PUMP_HEIGHTMAP_WORLD_SURFACE => world_surface = Some(boxed),
                        PUMP_HEIGHTMAP_MOTION_BLOCKING => motion_blocking = Some(boxed),
                        PUMP_HEIGHTMAP_MOTION_BLOCKING_NO_LEAVES => {
                            motion_blocking_no_leaves = Some(boxed);
                        }
                        _ => {}
                    }
                } else {
                    buf.advance(long_count * 8);
                }
            }
            ChunkHeightmaps {
                world_surface,
                motion_blocking,
                motion_blocking_no_leaves,
            }
        } else {
            let read_heightmap =
                |buf: &mut &[u8], present: bool| -> Result<Option<Box<[i64]>>, ChunkParsingError> {
                    if !present {
                        return Ok(None);
                    }
                    if buf.remaining() < ChunkHeightmaps::LONGS * 8 {
                        return Err(ChunkParsingError::ErrorDeserializingChunk(
                            "Unexpected EOF reading heightmap".into(),
                        ));
                    }
                    let mut hm = Vec::with_capacity(ChunkHeightmaps::LONGS);
                    for _ in 0..ChunkHeightmaps::LONGS {
                        hm.push(buf.get_i64());
                    }
                    Ok(Some(hm.into_boxed_slice()))
                };

            ChunkHeightmaps {
                world_surface: read_heightmap(&mut buf, (flags & (1 << 1)) != 0)?,
                motion_blocking: read_heightmap(&mut buf, (flags & (1 << 2)) != 0)?,
                motion_blocking_no_leaves: read_heightmap(&mut buf, (flags & (1 << 3)) != 0)?,
            }
        };

        let (v4_tables, biome_ids) = if is_v4 {
            (
                Some((
                    read_pump_v4_block_state_table(&mut buf, &unregistered)?,
                    read_pump_v4_biome_table(&mut buf, &mut resolve)?,
                    read_pump_v4_block_table(&mut buf)?,
                    read_pump_v4_fluid_table(&mut buf)?,
                )),
                None,
            )
        } else {
            let raw_ids = ids.biomes();
            let biome_ids = if version == PUMP_CHUNK_VERSION_NAMED_BIOMES {
                let raw_ids = raw_ids.unwrap_or_else(|| std::array::from_fn(|id| id as u8));
                Some(read_pump_biome_names(&mut buf, raw_ids, &mut resolve)?)
            } else {
                raw_ids
            };
            (None, biome_ids)
        };

        if buf.remaining() < 2 {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Unexpected EOF reading section count".into(),
            ));
        }
        let section_count = buf.get_u16() as usize;
        if section_count > MAX_SECTIONS {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Section count {section_count} exceeds maximum {MAX_SECTIONS}"
            )));
        }

        let mut block_palettes = Vec::with_capacity(section_count);
        let mut biome_palettes = Vec::with_capacity(section_count);
        let mut block_lights = Vec::with_capacity(section_count);
        let mut sky_lights = Vec::with_capacity(section_count);
        let unread_palettes = UnreadPalettes::default();

        for section in 0..section_count {
            if let Some((ref block_state_table, ref biome_table, _, _)) = v4_tables {
                let stored = buf;
                block_palettes.push(BlockPalette::read_pump_binary_v4(
                    &mut buf,
                    &block_state_table.values,
                )?);
                if !block_state_table.unread.is_empty() {
                    keep_unread_pump_palette::<16>(
                        &unread_palettes,
                        PaletteLayer::Blocks,
                        section,
                        block_state_table,
                        |indexes| {
                            PalettedContainer::<u16, 16>::read_pump_binary_v4(
                                &mut { stored },
                                indexes,
                            )
                        },
                    )?;
                }
                let stored = buf;
                biome_palettes.push(BiomePalette::read_pump_binary_v4(
                    &mut buf,
                    &biome_table.values,
                )?);
                if !biome_table.unread.is_empty() {
                    keep_unread_pump_palette::<4>(
                        &unread_palettes,
                        PaletteLayer::NoiseBiomes,
                        section,
                        biome_table,
                        |indexes| {
                            PalettedContainer::<u16, 4>::read_pump_binary_v4(
                                &mut { stored },
                                indexes,
                            )
                        },
                    )?;
                }
            } else {
                let mut stored = buf;
                let unknown = RefCell::new(BTreeSet::new());
                block_palettes.push(BlockPalette::read_pump_binary(&mut buf, |raw| {
                    ids.block_state(raw).unwrap_or_else(|| {
                        if content_pending {
                            unregistered.set(Some(format!("with the state id {raw}").into()));
                        }
                        unknown.borrow_mut().insert(raw);
                        unknown_block_state()
                    })
                })?);
                let unknown: Vec<_> = unknown
                    .into_inner()
                    .into_iter()
                    .map(|raw| {
                        let tag = numeric_state_tag(i64::from(raw), data_version);
                        (usize::from(raw), tag)
                    })
                    .collect();
                if !unknown.is_empty() {
                    let ids =
                        PalettedContainer::<u16, 16>::read_pump_binary(&mut stored, |raw| raw)?;
                    unread_palettes.keep_section(
                        PaletteLayer::Blocks,
                        section,
                        &unknown,
                        ids.iter(),
                    );
                }
                biome_palettes.push(BiomePalette::read_pump_binary(
                    &mut buf,
                    biome_ids.as_ref(),
                )?);
            }

            if !buf.has_remaining() {
                return Err(ChunkParsingError::ErrorDeserializingChunk(
                    "Unexpected EOF reading section light flags".into(),
                ));
            }
            let light_flags = buf.get_u8();
            // v1 is read the same way: older writers never set the uniform flags, and v1
            // files from before the bump that did set them mean the same thing.
            let block_light = read_pump_light(
                &mut buf,
                light_flags,
                PUMP_BLOCK_LIGHT_FULL,
                PUMP_BLOCK_LIGHT_UNIFORM,
                "block light",
            )?;
            let sky_light = read_pump_light(
                &mut buf,
                light_flags,
                PUMP_SKY_LIGHT_FULL,
                PUMP_SKY_LIGHT_UNIFORM,
                "sky light",
            )?;
            block_lights.push(block_light);
            sky_lights.push(sky_light);
        }

        let light_engine = ChunkLight {
            block_light: block_lights.into_boxed_slice(),
            sky_light: sky_lights.into_boxed_slice(),
        };

        let tick_record_bytes = if is_v4 { 19 } else { 16 };
        if buf.remaining() < 4 {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Unexpected EOF reading block tick count".into(),
            ));
        }
        let block_tick_count = buf.get_u32() as usize;
        // No count limit, like vanilla: the writer has none, and the remaining bytes bound the
        // allocation.
        if buf.remaining() < block_tick_count * tick_record_bytes {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Invalid block tick count".into(),
            ));
        }
        let mut block_ticks = Vec::with_capacity(block_tick_count);
        let mut unread_block_ticks = Vec::new();
        for _ in 0..block_tick_count {
            let x = buf.get_i32();
            let y = buf.get_i32();
            let z = buf.get_i32();
            // v4 keeps vanilla's signed `t`, negative when overdue.
            let delay = if is_v4 {
                buf.get_i32()
            } else {
                i32::from(buf.get_u8())
            };
            let priority = i32::from(buf.get_i8());
            let raw_id = buf.get_u16();
            let block = if let Some((_, _, ref block_table, _)) = v4_tables {
                let (name, block) = *block_table.get(raw_id as usize).ok_or_else(|| {
                    ChunkParsingError::ErrorDeserializingChunk(format!(
                        "Block tick target index {raw_id} out of bounds (len {})",
                        block_table.len()
                    ))
                })?;
                // A tick of an absent mod stays in the save, as in `read_ticks`.
                let block = block.filter(|block| !block.is_placeholder());
                if block.is_none() {
                    let pos = BlockPos::new(x, y, z);
                    unread_block_ticks.push(tick_tag(pos, delay, priority, name.to_string()));
                }
                block
            } else {
                ids.block(raw_id).map(Block::from_id)
            };
            if let Some(value) = block {
                block_ticks.push(ScheduledTick {
                    delay,
                    priority: TickPriority::by_value(priority),
                    position: BlockPos::new(x, y, z),
                    value,
                });
            }
        }

        if buf.remaining() < 4 {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Unexpected EOF reading fluid tick count".into(),
            ));
        }
        let fluid_tick_count = buf.get_u32() as usize;
        if buf.remaining() < fluid_tick_count * tick_record_bytes {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Invalid fluid tick count".into(),
            ));
        }
        let mut fluid_ticks = Vec::with_capacity(fluid_tick_count);
        let mut unread_fluid_ticks = Vec::new();
        for _ in 0..fluid_tick_count {
            let x = buf.get_i32();
            let y = buf.get_i32();
            let z = buf.get_i32();
            // v4 keeps vanilla's signed `t`, negative when overdue.
            let delay = if is_v4 {
                buf.get_i32()
            } else {
                i32::from(buf.get_u8())
            };
            let priority = i32::from(buf.get_i8());
            let raw_id = buf.get_u16();
            let fluid = if let Some((_, _, _, ref fluid_table)) = v4_tables {
                let (name, fluid) = *fluid_table.get(raw_id as usize).ok_or_else(|| {
                    ChunkParsingError::ErrorDeserializingChunk(format!(
                        "Fluid tick target index {raw_id} out of bounds (len {})",
                        fluid_table.len()
                    ))
                })?;
                if fluid.is_none() {
                    let pos = BlockPos::new(x, y, z);
                    unread_fluid_ticks.push(tick_tag(pos, delay, priority, name.to_string()));
                }
                fluid
            } else {
                ids.fluid(raw_id)
            };
            if let Some(value) = fluid {
                fluid_ticks.push(ScheduledTick {
                    delay,
                    priority: TickPriority::by_value(priority),
                    position: BlockPos::new(x, y, z),
                    value,
                });
            }
        }

        if buf.remaining() < 4 {
            return Err(ChunkParsingError::ErrorDeserializingChunk(
                "Unexpected EOF reading block entity count".into(),
            ));
        }
        // No count limit: the writer has none, and each record is read before the list grows.
        let be_count = buf.get_u32() as usize;
        let mut block_entities_nbt = Vec::new();
        for _ in 0..be_count {
            if buf.remaining() < 4 {
                return Err(ChunkParsingError::ErrorDeserializingChunk(
                    "Unexpected EOF reading block entity length".into(),
                ));
            }
            let len = buf.get_u32() as usize;
            if buf.remaining() < len {
                return Err(ChunkParsingError::ErrorDeserializingChunk(
                    "Unexpected EOF reading block entity payload".into(),
                ));
            }
            let mut cursor = std::io::Cursor::new(&buf[..len]);
            let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::from_file(&mut cursor);
            let nbt = pumpkin_nbt::Nbt::read_unnamed(&mut reader)
                .map_err(|e| ChunkParsingError::ErrorDeserializingChunk(e.to_string()))?
                .root_tag;
            buf.advance(len);
            block_entities_nbt.push(pumpkin_nbt::tag::NbtTag::Compound(nbt));
        }

        let read_nbt = |buf: &mut &[u8], what: &str| -> Result<NbtCompound, ChunkParsingError> {
            if buf.remaining() < 4 {
                return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                    "Unexpected EOF reading {what} length"
                )));
            }
            let len = buf.get_u32() as usize;
            if buf.remaining() < len {
                return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                    "Unexpected EOF reading {what} payload"
                )));
            }
            let mut cursor = std::io::Cursor::new(&buf[..len]);
            let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::from_file(&mut cursor);
            let nbt = pumpkin_nbt::Nbt::read_unnamed(&mut reader)
                .map_err(|e| ChunkParsingError::ErrorDeserializingChunk(e.to_string()))?
                .root_tag;
            buf.advance(len);
            Ok(nbt)
        };

        let mut custom_data = if (flags & (1 << 4)) != 0 {
            read_nbt(&mut buf, "custom data")?
        } else {
            NbtCompound::default()
        };
        let mut preserved_tags = if (flags & (1 << 5)) != 0 {
            read_nbt(&mut buf, "preserved tags")?
        } else {
            NbtCompound::default()
        };
        if content_pending && let Some(name) = unregistered.take() {
            return Err(ChunkParsingError::UnregisteredBlock(name));
        }

        // The preserved tags have the entries of these lists that no server could use so far. The
        // binary records come last: the last record of a position counts.
        for (name, unread) in [
            ("block_ticks", unread_block_ticks),
            ("fluid_ticks", unread_fluid_ticks),
        ] {
            let mut list = take_list(&mut preserved_tags, name);
            list.extend(unread);
            keep_list(&mut preserved_tags, name, list);
        }
        let mut stored_block_entities = take_list(&mut preserved_tags, "block_entities");
        stored_block_entities.append(&mut block_entities_nbt);
        let mut block_entities_nbt = stored_block_entities;

        // An older conversion lost the status and left the tag of the source in the preserved tags.
        if status == ChunkStatus::Empty {
            status = take_chunk_status(&mut preserved_tags);
        }
        for tag in ["Status", "status"] {
            preserved_tags.child_tags.remove(tag);
        }
        if data_version < WORLD_DATA_VERSION {
            upgrade_pump_nbt(
                data_version,
                &mut status,
                &mut heightmaps,
                &mut block_entities_nbt,
                &mut preserved_tags,
            );
        }
        // The binary status is the real one, as `Status` in `take_chunk_status`.
        if preserved_tags
            .get_compound("retrogen")
            .is_some_and(|retrogen| !is_below_zero_retrogen(retrogen))
        {
            preserved_tags.child_tags.remove("retrogen");
        }
        let stored = preserved_tags.child_tags.remove(PUMP_BLOCK_BIOMES_TAG);
        let mut block_biomes = match (stored, &v4_tables) {
            (Some(pumpkin_nbt::tag::NbtTag::List(stored)), Some((_, table, _, _))) => {
                read_pump_block_biomes(&stored, &biome_palettes, table, &unread_palettes)
            }
            _ => None,
        };
        let waiting = restore_pump_palettes(
            take_list(&mut preserved_tags, PUMP_UNREAD_PALETTES_TAG),
            &unread_palettes,
            &mut block_palettes,
            &mut biome_palettes,
            block_biomes.as_deref_mut(),
        );
        keep_list(&mut preserved_tags, PUMP_UNREAD_PALETTES_TAG, waiting);

        let (random_tick_sections, randomly_ticking_mask) =
            ChunkSections::build_random_tick_sections_cache(&block_palettes);
        let section = ChunkSections {
            count: block_palettes.len(),
            block_sections: RwLock::new(block_palettes.into_boxed_slice()),
            random_tick_sections: RwLock::new(random_tick_sections),
            randomly_ticking_mask: crate::chunk::RandomTickMask::from_bits(randomly_ticking_mask),
            biome_sections: RwLock::new(biome_palettes.into_boxed_slice()),
            keep_block_biomes: AtomicBool::new(block_biomes.is_some()),
            block_biomes: RwLock::new(block_biomes),
            unread: unread_palettes,
            min_y,
            below: None,
        };
        let mut post_processing = PostProcessing::read(&preserved_tags);
        preserved_tags.child_tags.remove(POST_PROCESSING_TAG);
        post_processing.take_legacy_sculk_veins(
            &mut custom_data,
            position,
            section.min_y,
            section.count,
        );
        let mut unread = Vec::new();
        let list = take_list(&mut preserved_tags, "block_ticks");
        block_ticks.extend(read_ticks::<&'static Block>(&list, &mut unread));
        keep_list(
            &mut preserved_tags,
            "block_ticks",
            std::mem::take(&mut unread),
        );
        let list = take_list(&mut preserved_tags, "fluid_ticks");
        fluid_ticks.extend(read_ticks::<&'static Fluid>(&list, &mut unread));
        keep_list(
            &mut preserved_tags,
            "fluid_ticks",
            std::mem::take(&mut unread),
        );
        let block_entities = read_block_entities(block_entities_nbt, &mut unread);
        keep_list(&mut preserved_tags, "block_entities", unread);
        let structures = match preserved_tags.child_tags.remove("structures") {
            Some(pumpkin_nbt::tag::NbtTag::Compound(structures)) => structures,
            _ => NbtCompound::new(),
        };
        report_unread(position, &section.unread, &preserved_tags);
        let root_tags = preserved_tags.clone();
        if crate::attachments::CHUNK_ATTACHMENT_CODEC.get().is_some() {
            preserved_tags
                .child_tags
                .remove(crate::attachments::ATTACHMENTS_NBT_KEY);
        }

        let chunk = Self {
            section,
            heightmap: std::sync::Mutex::new(heightmaps),
            x: position.x,
            z: position.y,
            // Mark legacy PCHK v1/v2/v3 or upgraded chunks dirty so they save as current v4.
            dirty: AtomicBool::new(!is_v4 || data_version < WORLD_DATA_VERSION),
            block_ticks: chunk_ticks(block_ticks, position),
            fluid_ticks: chunk_ticks(fluid_ticks, position),
            block_entity_snapshot_revision: AtomicU64::new(0),
            pending_block_entities: std::sync::Mutex::new(block_entities),
            light_engine: std::sync::Mutex::new(light_engine),
            light_populated: AtomicBool::new(light_correct),
            status,
            blending_data: None,
            inhabited_time: AtomicU64::new(inhabited_time),
            custom_data: std::sync::Mutex::new(custom_data),
            attachments: crate::attachments::Attachments::default(),
            structures,
            post_processing: std::sync::Mutex::new(post_processing),
            sky_light_height_cache: std::sync::atomic::AtomicU32::new(0),
            preserved_tags: std::sync::Mutex::new(preserved_tags),
            structure_spawn_bounds: arc_swap::ArcSwapOption::empty(),
        };
        crate::attachments::read_chunk(&chunk, &root_tags);
        Ok(chunk)
    }

    pub fn set_custom_data(&self, namespace: &str, key: &str, value: pumpkin_nbt::tag::NbtTag) {
        self.write_custom_data(namespace, key, value);
        self.dirty.store(true, Ordering::Relaxed);
    }

    /// Stores custom data **without** marking the chunk dirty.
    ///
    /// Only for values that are purely derived from the chunk and can be recomputed for
    /// free if they are lost — a cache written back, not user state. Marking the chunk
    /// dirty here would force a full rewrite of every chunk merely because something read
    /// it, which is exactly the load-time overhead such caches exist to avoid. The value
    /// still rides along whenever the chunk is saved for some other reason.
    pub fn set_derived_custom_data(
        &self,
        namespace: &str,
        key: &str,
        value: pumpkin_nbt::tag::NbtTag,
    ) {
        self.write_custom_data(namespace, key, value);
    }

    fn write_custom_data(&self, namespace: &str, key: &str, value: pumpkin_nbt::tag::NbtTag) {
        let mut custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let mut namespace_data = custom_data
            .child_tags
            .remove(namespace)
            .and_then(|tag| match tag {
                pumpkin_nbt::tag::NbtTag::Compound(compound) => Some(compound),
                _ => None,
            })
            .unwrap_or_default();

        namespace_data.child_tags.insert(key.into(), value);
        custom_data.child_tags.insert(
            namespace.into(),
            pumpkin_nbt::tag::NbtTag::Compound(namespace_data),
        );
    }

    pub fn get_custom_data(&self, namespace: &str, key: &str) -> Option<pumpkin_nbt::tag::NbtTag> {
        let custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        custom_data
            .get(namespace)?
            .extract_compound()?
            .get(key)
            .cloned()
    }

    pub fn remove_custom_data(&self, namespace: &str, key: &str) {
        let mut custom_data = self
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);

        let Some(pumpkin_nbt::tag::NbtTag::Compound(mut namespace_data)) =
            custom_data.child_tags.remove(namespace)
        else {
            return;
        };

        namespace_data.child_tags.remove(key);
        if !namespace_data.is_empty() {
            custom_data.child_tags.insert(
                namespace.into(),
                pumpkin_nbt::tag::NbtTag::Compound(namespace_data),
            );
        }
        self.dirty.store(true, Ordering::Relaxed);
    }

    pub fn has_custom_data(&self, namespace: &str, key: &str) -> bool {
        self.get_custom_data(namespace, key).is_some()
    }
}

impl PathFromLevelFolder for ChunkEntityData {
    #[inline]
    fn file_path(folder: &LevelFolder, file_name: &str) -> PathBuf {
        folder.entities_folder.join(file_name)
    }
}

impl Dirtiable for ChunkEntityData {
    #[inline]
    fn mark_dirty(&self, flag: bool) {
        self.dirty.store(flag, Ordering::Relaxed);
    }

    #[inline]
    fn is_dirty(&self) -> bool {
        self.dirty.load(Ordering::Relaxed)
    }
}

impl SingleChunkDataSerializer for ChunkEntityData {
    #[inline]
    fn from_bytes(bytes: &Bytes, pos: Vector2<i32>) -> Result<Self, ChunkReadingError> {
        Self::internal_from_bytes(bytes, pos).map_err(ChunkReadingError::ParsingError)
    }

    #[inline]
    fn to_bytes(&self) -> Result<Bytes, ChunkSerializingError> {
        self.internal_to_bytes()
    }

    #[inline]
    fn position(&self) -> (i32, i32) {
        (self.x, self.z)
    }

    fn write_started(&self) {
        self.stored.write_started();
    }

    fn write_finished(&self, written: bool) {
        self.stored.write_finished(written);
    }
}

/// The root tags of an entity chunk that this server reads and writes.
const ENTITY_CHUNK_TAGS: [&str; 5] = [
    "DataVersion",
    "Position",
    "Position-X",
    "Position-Z",
    "Entities",
];

impl ChunkEntityData {
    fn internal_from_bytes(
        chunk_data: &[u8],
        position: Vector2<i32>,
    ) -> Result<Self, ChunkParsingError> {
        let is_named = chunk_data.len() >= 3
            && chunk_data[0] == 0x0a
            && chunk_data[1] == 0x00
            && chunk_data[2] == 0x00;
        let mut cursor = std::io::Cursor::new(chunk_data);
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::from_file(
            pumpkin_nbt::deserializer::NbtStreamReader(&mut cursor),
        );
        let nbt = if is_named {
            pumpkin_nbt::Nbt::read(&mut reader)
        } else {
            pumpkin_nbt::Nbt::read_unnamed(&mut reader)
        }
        .map_err(|e| ChunkParsingError::ErrorDeserializingChunk(e.to_string()))?;

        let mut root_tag = nbt.root_tag;
        let data_version = root_tag.get_int("DataVersion").ok_or_else(|| {
            ChunkParsingError::ErrorDeserializingChunk("Missing DataVersion".to_string())
        })?;
        check_chunk_data_version(data_version)?;
        let upgraded = data_version < WORLD_DATA_VERSION
            && pumpkin_datafix::update_to_current(
                pumpkin_datafix::DataFixType::EntityChunk,
                &mut root_tag,
                data_version,
                &pumpkin_datafix::FixContext::default(),
            );

        let pos_array = match (
            root_tag.get_int("Position-X"),
            root_tag.get_int("Position-Z"),
        ) {
            (Some(x), Some(z)) => [x, z],
            _ => {
                if let Some(pumpkin_nbt::tag::NbtTag::IntArray(pos)) = root_tag.get("Position") {
                    if pos.len() >= 2 {
                        [pos[0], pos[1]]
                    } else {
                        [0, 0]
                    }
                } else {
                    [0, 0]
                }
            }
        };

        if pos_array[0] != position.x || pos_array[1] != position.y {
            return Err(ChunkParsingError::ErrorDeserializingChunk(format!(
                "Expected data for entity chunk {},{} but got it for {},{}!",
                position.x, position.y, pos_array[0], pos_array[1],
            )));
        }

        let mut entities = Vec::new();
        let mut unread_entities = Unread::<Vec<_>>::default();
        for tag in take_list(&mut root_tag, "Entities") {
            match tag {
                pumpkin_nbt::tag::NbtTag::Compound(record) => entities.push(record),
                tag => unread_entities.keep(tag),
            }
        }
        let mut unread_tags = Unread::<NbtCompound>::default();
        for (name, tag) in root_tag.child_tags {
            if !ENTITY_CHUNK_TAGS.contains(&&*name) {
                unread_tags.keep(&name, tag);
            }
        }

        let mut chunk = Self::new(position, entities);
        chunk.unread_entities = unread_entities;
        chunk.unread_tags = unread_tags;
        chunk.dirty.store(upgraded, Ordering::Relaxed);
        Ok(chunk)
    }

    fn internal_to_bytes(&self) -> Result<Bytes, ChunkSerializingError> {
        let mut root = NbtCompound::new();
        root.put_int("DataVersion", WORLD_DATA_VERSION);
        root.put(
            "Position",
            pumpkin_nbt::tag::NbtTag::IntArray(vec![self.x, self.z]),
        );
        let data = self
            .data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        self.stored.serialized(&data);
        let mut entities_tag: Vec<pumpkin_nbt::tag::NbtTag> = data
            .iter()
            .map(|c| pumpkin_nbt::tag::NbtTag::Compound(c.clone()))
            .collect();
        drop(data);
        self.unread_entities.write_into(&mut entities_tag);
        root.put_list("Entities", entities_tag);
        self.unread_tags.write_into(&mut root);

        let nbt = pumpkin_nbt::Nbt::from(root);
        nbt.try_write().map_err(Into::into)
    }
}

#[derive(Clone)]
pub struct ChunkSectionBiomes {
    pub(crate) data: Option<Box<[i64]>>,
    pub(crate) palette: Box<[u8]>,
}

#[derive(Clone)]
pub struct ChunkSectionBlockStates {
    pub(crate) data: Option<Box<[i64]>>,
    pub(crate) palette: Box<[BlockStateId]>,
}

#[derive(Debug, Clone)]
pub enum LightContainer {
    Empty(u8),
    Full(Box<[u8]>),
}

impl LightContainer {
    pub const DIM: usize = 16;
    pub const ARRAY_SIZE: usize = Self::DIM * Self::DIM * Self::DIM / 2;

    #[must_use]
    pub fn new_empty(default: u8) -> Self {
        assert!(default <= 15, "Default value must be between 0 and 15");
        Self::Empty(default)
    }

    #[must_use]
    pub fn new(data: Box<[u8]>) -> Self {
        assert!(
            data.len() == Self::ARRAY_SIZE,
            "Data length must be {}",
            Self::ARRAY_SIZE
        );
        Self::Full(data)
    }

    #[must_use]
    pub fn new_filled(default: u8) -> Self {
        assert!(default <= 15, "Default value must be between 0 and 15");
        let value = default << 4 | default;
        Self::Full([value; Self::ARRAY_SIZE].into())
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        matches!(self, Self::Empty(_))
    }

    /// The one level every cell holds, or `None` once the section carries a real array
    #[must_use]
    pub const fn uniform_level(&self) -> Option<u8> {
        match self {
            Self::Empty(level) => Some(*level),
            Self::Full(_) => None,
        }
    }

    #[inline]
    const fn index(x: usize, y: usize, z: usize) -> usize {
        y * 16 * 16 + z * 16 + x
    }

    #[inline]
    #[must_use]
    pub fn get(&self, x: usize, y: usize, z: usize) -> u8 {
        match self {
            Self::Full(data) => {
                let index = Self::index(x, y, z);
                (data[index >> 1] >> (4 * (index & 1))) & 0x0F
            }
            Self::Empty(default) => *default,
        }
    }

    #[inline]
    pub fn set(&mut self, x: usize, y: usize, z: usize, value: u8) {
        match self {
            Self::Full(data) => {
                let index = Self::index(x, y, z);
                let shift = 4 * (index & 1);
                let mask = 0x0F << shift;
                data[index >> 1] = (data[index >> 1] & !mask) | (value << shift);
            }
            Self::Empty(default) => {
                if value != *default {
                    *self = Self::new_filled(*default);
                    self.set(x, y, z, value);
                }
            }
        }
    }

    #[inline]
    pub fn set_column_y_range(
        &mut self,
        x: usize,
        z: usize,
        y_start: usize,
        y_end: usize,
        value: u8,
    ) {
        if y_start >= y_end {
            return;
        }
        match self {
            Self::Full(data) => {
                let shift = 4 * (x & 1);
                let mask = 0x0F << shift;
                let val = (value & 0x0F) << shift;
                let mut byte_idx = (y_start * 256 + z * 16 + x) >> 1;
                for _ in y_start..y_end {
                    data[byte_idx] = (data[byte_idx] & !mask) | val;
                    byte_idx += 128;
                }
            }
            Self::Empty(default) => {
                if value != *default {
                    *self = Self::new_filled(*default);
                    self.set_column_y_range(x, z, y_start, y_end, value);
                }
            }
        }
    }

    #[inline]
    pub fn fill(&mut self, value: u8) {
        *self = Self::new_filled(value);
    }
}

impl Default for LightContainer {
    fn default() -> Self {
        Self::new_empty(15)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::world_info::MINIMUM_SUPPORTED_WORLD_DATA_VERSION;
    use pumpkin_data::Block;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_nbt::tag::NbtTag;

    pub(super) fn test_section(y: i32, block: &str, with_biomes: bool) -> NbtCompound {
        let mut block_states = NbtCompound::new();
        let mut air = NbtCompound::new();
        air.put_string("Name", "minecraft:air".to_string());
        let mut solid = NbtCompound::new();
        solid.put_string("Name", block.to_string());
        block_states.put(
            "palette",
            NbtTag::List(vec![NbtTag::Compound(air), NbtTag::Compound(solid)]),
        );
        block_states.put("data", NbtTag::LongArray(vec![1; 256]));

        let mut section = NbtCompound::new();
        section.put_int("Y", y);
        section.put("block_states", NbtTag::Compound(block_states));
        if with_biomes {
            let mut biomes = NbtCompound::new();
            biomes.put(
                "palette",
                NbtTag::List(vec![NbtTag::String("minecraft:plains".into())]),
            );
            section.put("biomes", NbtTag::Compound(biomes));
        }
        section
    }

    pub(super) fn test_chunk(sections: Vec<NbtCompound>) -> pumpkin_nbt::Nbt {
        let mut root = NbtCompound::new();
        root.put_int("DataVersion", WORLD_DATA_VERSION);
        root.put_int("xPos", 0);
        root.put_int("zPos", 0);
        root.put_string("status", "minecraft:full".to_string());
        root.put(
            "sections",
            NbtTag::List(sections.into_iter().map(NbtTag::Compound).collect()),
        );
        pumpkin_nbt::Nbt::new(String::new(), root)
    }

    fn pump_chunk_with_leftover_status(stage: ChunkStatus, leftover: &str) -> Bytes {
        let nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        let mut chunk =
            ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");
        chunk.status = stage;
        chunk
            .preserved_tags
            .lock()
            .unwrap()
            .put_string("status", leftover.to_string());
        chunk.to_pump_bytes().expect("chunk serializes")
    }

    #[test]
    fn pump_chunk_recorded_as_empty_recovers_its_leftover_status() {
        let bytes = pump_chunk_with_leftover_status(ChunkStatus::Empty, "minecraft:full");

        let chunk = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("pump chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Full);

        let converted =
            ChunkData::pump_to_anvil_bytes(&bytes, Vector2::new(0, 0)).expect("chunk converts");
        let chunk = ChunkData::from_bytes(&converted, Vector2::new(0, 0)).expect("chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Full);
    }

    /// An older converter could export `Status` as empty next to the original `status`.
    #[test]
    fn empty_uppercase_status_falls_back_to_the_lowercase_one() {
        let mut nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        nbt.root_tag
            .put_string("Status", "minecraft:empty".to_string());
        nbt.root_tag
            .put_string("status", "minecraft:full".to_string());

        let chunk = ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Full);
    }

    /// A `Status` this server can't read says no more about the chunk than an empty one.
    #[test]
    fn unknown_uppercase_status_falls_back_to_the_lowercase_one() {
        let mut nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        nbt.root_tag
            .put_string("Status", "minecraft:not_a_stage".to_string());
        nbt.root_tag
            .put_string("status", "minecraft:full".to_string());

        let chunk = ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Full);
    }

    #[test]
    fn full_lowercase_status_survives_partial_uppercase_progress() {
        let mut nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        nbt.root_tag
            .put_string("Status", "minecraft:structure_starts".to_string());
        nbt.root_tag
            .put_string("status", "minecraft:full".to_string());

        let chunk = ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Full);
    }

    /// A recorded stage past empty means the server has worked on the chunk since.
    #[test]
    fn pump_chunk_with_a_recorded_stage_ignores_its_leftover_status() {
        let bytes = pump_chunk_with_leftover_status(ChunkStatus::Features, "minecraft:full");

        let chunk = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("pump chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Features);
    }

    /// Vanilla 26.4 only writes the lowercase label.
    #[test]
    fn chunk_with_only_the_lowercase_status_keeps_its_stage() {
        let mut nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        nbt.root_tag.child_tags.remove("Status");
        nbt.root_tag
            .put_string("status", "minecraft:full".to_string());

        let chunk = ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Full);
    }

    /// Older builds wrote `Status` and carried an outdated `status` along with it.
    #[test]
    fn uppercase_status_wins_over_a_stale_lowercase_one() {
        let mut nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        nbt.root_tag
            .put_string("Status", "minecraft:full".to_string());
        nbt.root_tag
            .put_string("status", "minecraft:empty".to_string());

        let chunk = ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Full);
    }

    #[test]
    fn legacy_pump_chunk_reads_and_rewrites_as_v4() {
        let [v0, v1, v2, v3] = WORLD_DATA_VERSION.to_be_bytes();
        #[rustfmt::skip]
        let legacy = [
            b'P', b'C', b'H', b'K', 1,
            v0, v1, v2, v3, // World data version.
            0, 0, 0, 0, 0, 0, 0, 0, // Chunk coordinates.
            255, 255, 255, 192, // Bottom Y = -64.
            9, 0, // Full status and flags.
            0, 0, 0, 0, 0, 0, 0, 0, // Inhabited time.
            0, 1, // One section.
            0, 0, 0, // Homogeneous air blocks.
            0, 41, // Raw biome ID from the legacy chunk.
            0, // Section light flags.
            0, 0, 0, 0, // Block ticks.
            0, 0, 0, 0, // Fluid ticks.
            0, 0, 0, 0, // Block entities.
        ];
        let chunk = ChunkData::internal_from_pump_bytes(&legacy, Vector2::new(0, 0))
            .expect("legacy chunk decodes");
        assert!(chunk.dirty.load(Ordering::Relaxed));
        assert_eq!(
            chunk.section.get_rough_biome_absolute_y(0, -64, 0),
            Some(41)
        );
        let saved = chunk.internal_to_pump_bytes().expect("legacy chunk saves");
        assert_eq!(saved[4], PUMP_CHUNK_VERSION);
        let reloaded = ChunkData::internal_from_pump_bytes(&saved, Vector2::new(0, 0))
            .expect("upgraded v4 chunk decodes");
        assert!(!reloaded.dirty.load(Ordering::Relaxed));
        assert_eq!(
            reloaded.section.get_rough_biome_absolute_y(0, -64, 0),
            Some(41)
        );
    }

    #[test]
    fn pump_biomes_resolve_by_name_when_raw_ids_change() {
        use crate::biome::custom;

        let old_id = 245;
        let new_id = 246;
        let name = "pumpkin_test:pump_saved_biome";
        custom::register(old_id, name);
        let chunk = ChunkData::empty(0, 0);
        {
            let mut sections = chunk.section.biome_sections.write().unwrap();
            sections[0] = BiomePalette::Homogeneous(old_id);
            sections[1] = BiomePalette::Homogeneous(Biome::PLAINS.id);
            sections[1].set(0, 0, 0, old_id)
        };

        let bytes = chunk.internal_to_pump_bytes().expect("chunk saves");
        assert_eq!(bytes[4], PUMP_CHUNK_VERSION);
        custom::register(old_id, "pumpkin_test:pump_reused_biome_id");
        assert!(matches!(
            ChunkData::internal_from_pump_bytes(&bytes, Vector2::new(0, 0)),
            Err(ChunkParsingError::MissingCustomBiome(missing)) if &*missing == name
        ));

        let converted = ChunkData::pump_to_anvil_bytes(&bytes, Vector2::new(0, 0))
            .expect("offline conversion preserves unregistered biomes");
        custom::register(new_id, name);
        let anvil = ChunkData::internal_from_bytes(&converted, Vector2::new(0, 0))
            .expect("converted chunk loads under the new registry");
        assert_eq!(
            anvil.section.get_rough_biome_absolute_y(0, -64, 0),
            Some(new_id)
        );
        let chunk = ChunkData::internal_from_pump_bytes(&bytes, Vector2::new(0, 0))
            .expect("chunk loads under the new registry");
        let sections = chunk.section.biome_sections.read().unwrap();
        assert_eq!(sections[0].get(0, 0, 0), new_id);
        assert_eq!(sections[1].get(0, 0, 0), new_id);
        assert_eq!(sections[1].get(1, 0, 0), Biome::PLAINS.id);
    }

    #[test]
    fn pump_biome_table_rejects_truncated_names() {
        let mut table: &[u8] = &[0, 1, 245, 0, 4, b'a'];
        assert!(matches!(
            read_pump_biome_names(&mut table, std::array::from_fn(|id| id as u8), |id, _| {
                Some(id)
            }),
            Err(ChunkParsingError::ErrorDeserializingChunk(_))
        ));
    }

    #[test]
    fn chunk_without_y_pos_uses_the_lowest_biome_section() {
        use crate::chunk::ChunkData;
        use pumpkin_util::math::vector2::Vector2;

        // The datafixer writes Y as an int, so the test must too.
        let bytes = test_chunk(vec![test_section(-4, "minecraft:stone", true)])
            .try_write()
            .unwrap();
        let chunk =
            ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("chunk without yPos parses");
        assert_eq!(
            chunk.section.get_block_absolute_y(0, -64, 0),
            Some(Block::STONE.default_state.id)
        );
    }

    #[test]
    fn chunk_with_int_y_sections_keeps_every_section() {
        use crate::chunk::ChunkData;
        use pumpkin_util::math::vector2::Vector2;

        let bytes = test_chunk(vec![
            test_section(-4, "minecraft:stone", true),
            test_section(0, "minecraft:dirt", true),
        ])
        .try_write()
        .unwrap();
        let chunk = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("int Y chunk parses");
        assert_eq!(
            chunk.section.get_block_absolute_y(0, -64, 0),
            Some(Block::STONE.default_state.id)
        );
        assert_eq!(
            chunk.section.get_block_absolute_y(0, 0, 0),
            Some(Block::DIRT.default_state.id)
        );
    }

    #[test]
    fn chunk_with_mixed_numeric_y_tags_keeps_sections() {
        use crate::chunk::ChunkData;
        use pumpkin_util::math::vector2::Vector2;

        // What a real upgraded chunk looks like: the map's own sections store Y
        // as a byte, the datafixer writes ints. The int section must still land
        // at its own height instead of collapsing to Y = 0.
        let mut byte_section = test_section(-4, "minecraft:air", true);
        byte_section.put_byte("Y", -4);

        let bytes = test_chunk(vec![
            byte_section,
            test_section(0, "minecraft:stone", true),
            test_section(4, "minecraft:dirt", true),
        ])
        .try_write()
        .unwrap();
        let chunk =
            ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("mixed Y chunk parses");
        assert_eq!(
            chunk.section.get_block_absolute_y(0, 0, 0),
            Some(Block::STONE.default_state.id)
        );
        assert_eq!(
            chunk.section.get_block_absolute_y(0, 64, 0),
            Some(Block::DIRT.default_state.id)
        );
    }

    #[test]
    fn fallback_ignores_light_only_sections_below_zero() {
        use crate::chunk::ChunkData;
        use pumpkin_util::math::vector2::Vector2;

        // Old worlds keep a light grid at Y = -1 after the upgrade. It has no
        // biomes and must not decide where the chunk starts.
        let mut light_section = NbtCompound::new();
        light_section.put_byte("Y", -1);
        light_section.put(
            "BlockLight",
            NbtTag::ByteArray(vec![0x0Fi8; 2048].into_boxed_slice()),
        );

        let bytes = test_chunk(vec![
            light_section,
            test_section(0, "minecraft:stone", true),
        ])
        .try_write()
        .unwrap();
        let chunk =
            ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("light section ignored");
        assert_eq!(
            chunk.section.get_block_absolute_y(0, 0, 0),
            Some(Block::STONE.default_state.id)
        );
        assert_eq!(chunk.section.get_block_absolute_y(0, -1, 0), None);
    }

    #[test]
    fn fallback_never_goes_above_zero() {
        use crate::chunk::ChunkData;
        use pumpkin_util::math::vector2::Vector2;

        let bytes = test_chunk(vec![test_section(1, "minecraft:stone", true)])
            .try_write()
            .unwrap();
        let chunk = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("caps at zero");
        // The only section sits at Y=1, so the cap has to bring the chunk down
        // to Y=0. Without the cap the chunk would start at Y=1 and a block at
        // Y=0 would be out of range.
        assert_eq!(
            chunk.section.get_block_absolute_y(0, 0, 0),
            Some(Block::AIR.default_state.id)
        );
        assert_eq!(
            chunk.section.get_block_absolute_y(0, 16, 0),
            Some(Block::STONE.default_state.id)
        );
    }

    #[test]
    fn chunk_without_y_pos_or_biomes_still_fails() {
        use crate::chunk::ChunkData;
        use pumpkin_util::math::vector2::Vector2;

        let mut light_section = NbtCompound::new();
        light_section.put_byte("Y", -1);
        light_section.put(
            "BlockLight",
            NbtTag::ByteArray(vec![0x0Fi8; 2048].into_boxed_slice()),
        );

        let bytes = test_chunk(vec![light_section]).try_write().unwrap();
        let Err(error) = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)) else {
            panic!("chunk without yPos and without biomes must fail");
        };
        assert!(format!("{error:?}").contains("Missing yPos"));
    }

    #[test]
    fn extract_u16_array_from_vanilla_compound_palette() {
        let mut entry1 = NbtCompound::new();
        entry1.put_string("Name", "minecraft:stone".to_string());

        let mut entry2 = NbtCompound::new();
        entry2.put_string("Name", "minecraft:repeater".to_string());
        let mut props = NbtCompound::new();
        props.put_string("facing", "north".to_string());
        props.put_string("delay", "2".to_string());
        props.put_string("locked", "false".to_string());
        props.put_string("powered", "false".to_string());
        entry2.put_compound("Properties", props);

        let list_tag = NbtTag::List(vec![NbtTag::Compound(entry1), NbtTag::Compound(entry2)]);
        let result =
            extract_u16_array(&list_tag, WORLD_DATA_VERSION).expect("should extract palette");

        assert_eq!(result.values.len(), 2);
        assert_eq!(result.values[0], Block::STONE.default_state.id);

        let repeater_state = Block::REPEATER
            .from_properties(&[
                pumpkin_data::Property::Facing(pumpkin_data::block_properties::Facing::North),
                pumpkin_data::Property::Delay(2),
                pumpkin_data::Property::Locked(false),
                pumpkin_data::Property::Powered(false),
            ])
            .to_state_id(&Block::REPEATER);
        assert_eq!(result.values[1], repeater_state);
    }

    #[test]
    fn extract_u8_array_resolves_runtime_biome_names() {
        crate::biome::custom::register(250, "pumpkin_test:custom_biome");
        let list_tag = NbtTag::List(vec![NbtTag::String(
            "pumpkin_test:custom_biome".to_string().into(),
        )]);
        let result = extract_u8_array(&list_tag)
            .expect("biome names should resolve")
            .expect("should extract biome palette");

        assert_eq!(*result.values, [250]);
    }

    #[test]
    fn extract_u8_array_from_vanilla_string_palette() {
        let list_tag = NbtTag::List(vec![
            NbtTag::String("minecraft:plains".to_string().into()),
            NbtTag::String("minecraft:the_void".to_string().into()),
        ]);
        let result = extract_u8_array(&list_tag)
            .expect("biome names should resolve")
            .expect("should extract biome palette");

        assert_eq!(result.values.len(), 2);
        assert_eq!(
            result.values[0],
            pumpkin_data::biome::Biome::from_name("plains").unwrap().id
        );
        assert_eq!(
            result.values[1],
            pumpkin_data::biome::Biome::from_name("the_void")
                .unwrap()
                .id
        );
    }

    /// A chunk whose open-sky sections are uniform, the shape the light pass produces.
    fn chunk_with_uniform_sky(top_lit_section: usize) -> ChunkData {
        chunk_with_sky(|index| match index {
            i if i < top_lit_section => LightContainer::Empty(0),
            i if i == top_lit_section => LightContainer::new_filled(7),
            _ => LightContainer::Empty(15),
        })
    }

    fn chunk_with_sky(sky: impl Fn(usize) -> LightContainer) -> ChunkData {
        let chunk = ChunkData::empty(0, 0);
        let count = chunk.section.count;
        chunk
            .light_populated
            .store(true, std::sync::atomic::Ordering::Relaxed);
        {
            let mut light = chunk
                .light_engine
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            light.sky_light = (0..count).map(sky).collect();
            light.block_light = (0..count).map(|_| LightContainer::Empty(0)).collect();
        };
        chunk
    }

    fn sky_levels(chunk: &ChunkData) -> Vec<u8> {
        chunk
            .light_engine
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .sky_light
            .iter()
            .map(|container| container.get(0, 0, 0))
            .collect()
    }

    #[test]
    fn uniform_open_sky_sections_survive_the_disk_round_trip() {
        let top_lit_section = 5;
        let chunk = chunk_with_uniform_sky(top_lit_section);
        let before = sky_levels(&chunk);

        let bytes = chunk.to_bytes().expect("serializes");
        let reloaded = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("deserializes");

        assert_eq!(
            sky_levels(&reloaded),
            before,
            "sections above {top_lit_section} are omitted from disk and must reload as open sky"
        );
    }

    fn assert_sky_round_trip(chunk: &ChunkData) {
        let before = sky_levels(chunk);
        let bytes = chunk.to_bytes().expect("serializes");
        let reloaded = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("deserializes");
        assert_eq!(sky_levels(&reloaded), before);
    }

    #[test]
    fn uniform_sky_sections_survive_the_pump_round_trip() {
        let chunk = chunk_with_sky(|index| match index {
            0..=2 => LightContainer::Empty(0),
            3..=5 => LightContainer::Empty(9),
            6 => LightContainer::new_filled(7),
            _ => LightContainer::Empty(15),
        });
        let before = sky_levels(&chunk);
        let bytes = chunk.to_pump_bytes().expect("serializes");
        let reloaded = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("deserializes");
        assert_eq!(sky_levels(&reloaded), before);
    }

    /// An upgraded chunk keeps its real stage in `retrogen` until it is saved again.
    #[test]
    fn pump_chunk_recovers_its_leftover_retrogen_status() {
        let nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        let mut chunk =
            ChunkData::from_bytes(&nbt.write(), Vector2::new(0, 0)).expect("chunk parses");
        chunk.status = ChunkStatus::Empty;
        let mut retrogen = NbtCompound::new();
        retrogen.put_string("target_status", "minecraft:full".to_string());
        let mut preserved = chunk.preserved_tags.lock().unwrap();
        preserved.put_string("status", "minecraft:noise_biomes".to_string());
        preserved.put_compound("retrogen", retrogen);
        drop(preserved);

        let bytes = chunk.to_pump_bytes().expect("chunk serializes");
        let chunk = ChunkData::from_bytes(&bytes, Vector2::new(0, 0)).expect("pump chunk parses");
        assert_eq!(chunk.status, ChunkStatus::Full);
    }

    #[test]
    fn pump_uniform_light_level_above_15_is_rejected() {
        let mut buf: &[u8] = &[16];
        assert!(
            read_pump_light(
                &mut buf,
                PUMP_SKY_LIGHT_UNIFORM,
                PUMP_SKY_LIGHT_FULL,
                PUMP_SKY_LIGHT_UNIFORM,
                "sky light",
            )
            .is_err()
        );
    }

    fn observer_tick(x: i32, y: i32) -> ScheduledTick<&'static Block> {
        ScheduledTick {
            delay: 2,
            priority: TickPriority::Normal,
            position: BlockPos::new(x, y, 1),
            value: &Block::OBSERVER,
        }
    }

    /// Vanilla `NbtIo.write` writes `""` for a string past the limit, so the rest of the chunk is
    /// saved.
    #[test]
    fn chunk_writers_save_a_chunk_with_an_oversized_string() {
        let chunk = ChunkData::empty_sync(0, 0);
        chunk.set_custom_data("plugin", "text", NbtTag::String("x".repeat(65_536).into()));
        let mut entity = NbtCompound::new();
        entity.put_string("text", "x".repeat(65_536));
        let entities = ChunkEntityData::new(Vector2::new(0, 0), vec![entity]);
        entities.mark_dirty(true);
        for result in [chunk.to_bytes(), chunk.to_pump_bytes(), entities.to_bytes()] {
            assert!(result.is_ok(), "{result:?}");
        }
        let entities =
            ChunkEntityData::from_bytes(&entities.to_bytes().unwrap(), Vector2::new(0, 0));
        let entities = entities.expect("the entities parse");
        let entities = entities.data.lock().unwrap();
        assert_eq!(entities[0].get_string("text"), Some(""));
    }

    #[test]
    fn saved_ticks_outside_the_chunk_are_dropped() {
        // Vanilla `SavedTick.filterTickListForChunk`; x = 32 is chunk (2, 0).
        let chunk = ChunkData::empty_sync(0, 0);
        for (order, x) in [(0, 1), (1, 32)] {
            chunk
                .block_ticks
                .schedule_tick(&observer_tick(x, 64), 0, order);
        }
        let pump = chunk.internal_to_pump_bytes().expect("chunk saves");
        let anvil = chunk.internal_to_bytes().expect("chunk saves");
        for bytes in [&pump[..], &anvil[..]] {
            let reloaded =
                ChunkData::internal_from_bytes(bytes, Vector2::new(0, 0)).expect("chunk loads");
            let kept: Vec<_> = reloaded
                .block_ticks
                .to_vec()
                .iter()
                .map(|tick| tick.position.0.x)
                .collect();
            assert_eq!(kept, [1]);
        }
    }

    #[test]
    fn pump_format_reloads_every_saved_tick() {
        // The writer has no tick limit, so the reader must not have one either.
        let chunk = ChunkData::empty_sync(0, 0);
        let mut order = 0;
        for y in -64..256 {
            for x in 0..16 {
                for z in 0..16 {
                    let mut tick = observer_tick(x, y);
                    tick.position = BlockPos::new(x, y, z);
                    chunk.block_ticks.schedule_tick(&tick, 0, order);
                    order += 1;
                }
            }
        }
        assert!(order > 65_536);
        let bytes = chunk.internal_to_pump_bytes().expect("chunk saves");
        let reloaded =
            ChunkData::internal_from_pump_bytes(&bytes, Vector2::new(0, 0)).expect("chunk loads");
        assert_eq!(reloaded.block_ticks.to_vec().len() as i64, order);
    }

    #[test]
    fn pump_format_keeps_overdue_and_long_tick_delays() {
        let chunk = ChunkData::empty_sync(0, 0);
        for (x, delay) in [(1, 2), (2, 300)] {
            chunk.block_ticks.schedule_tick(
                &ScheduledTick {
                    delay,
                    priority: TickPriority::Normal,
                    position: BlockPos::new(x, 64, 1),
                    value: &Block::OBSERVER,
                },
                0,
                i64::from(x),
            );
        }
        // Eight ticks later the first one is overdue.
        chunk.block_ticks.advance_clock(10);

        let bytes = chunk.internal_to_pump_bytes().expect("chunk saves");
        let reloaded =
            ChunkData::internal_from_pump_bytes(&bytes, Vector2::new(0, 0)).expect("reads v4");
        let delays: Vec<_> = reloaded
            .block_ticks
            .to_vec()
            .iter()
            .map(|tick| tick.delay)
            .collect();
        assert_eq!(delays, [-8, 290]);
    }

    #[test]
    fn pump_format_writes_v4_and_rejects_future_versions() {
        let chunk = chunk_with_sky(|index| match index {
            0 => LightContainer::new_filled(12),
            1 => LightContainer::Empty(0),
            _ => LightContainer::Empty(15),
        });
        let before = sky_levels(&chunk);
        let v4_bytes = chunk.internal_to_pump_bytes().expect("chunk saves");
        assert_eq!(v4_bytes[4], PUMP_CHUNK_VERSION);

        let reloaded =
            ChunkData::internal_from_pump_bytes(&v4_bytes, Vector2::new(0, 0)).expect("reads v4");
        assert_eq!(sky_levels(&reloaded), before);

        let mut future_bytes = v4_bytes.to_vec();
        future_bytes[4] = PUMP_CHUNK_VERSION + 1;
        assert!(matches!(
            ChunkData::internal_from_pump_bytes(&future_bytes, Vector2::new(0, 0)),
            Err(ChunkParsingError::UnsupportedPumpVersion(v)) if v == PUMP_CHUNK_VERSION + 1
        ));
        // The chunk system keeps refused chunks instead of regenerating them.
        let refused = ChunkData::from_bytes(&future_bytes.into(), Vector2::new(0, 0));
        assert!(refused.is_err_and(|err| err.is_unsupported_version()));
    }

    #[test]
    fn pump_format_persists_cached_sky_light_height() {
        let chunk = chunk_with_sky(|_| LightContainer::Empty(15));
        let _ = crate::lighting::SkyLightHeightMigration::get(&chunk);
        chunk
            .custom_data
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .child_tags
            .clear();
        let height = crate::lighting::SkyLightHeightMigration::get(&chunk);

        let bytes = chunk.internal_to_pump_bytes().expect("chunk saves");
        let reloaded =
            ChunkData::internal_from_pump_bytes(&bytes, Vector2::new(0, 0)).expect("reads v2");
        assert!(crate::lighting::SkyLightHeightMigration::fast_load_flag(
            &reloaded
        ));
        assert_eq!(
            crate::lighting::SkyLightHeightMigration::get(&reloaded),
            height
        );
    }

    #[test]
    fn all_uniform_sky_sections_survive_the_disk_round_trip() {
        // Fully open sky
        assert_sky_round_trip(&chunk_with_sky(|_| LightContainer::Empty(15)));
        // Fully dark
        assert_sky_round_trip(&chunk_with_sky(|_| LightContainer::Empty(0)));
        // Uniform but neither dark nor open, under open sky
        assert_sky_round_trip(&chunk_with_sky(|index| match index {
            0..=2 => LightContainer::Empty(0),
            3..=5 => LightContainer::Empty(9),
            _ => LightContainer::Empty(15),
        }));
        // Dark sections at the top of the column
        assert_sky_round_trip(&chunk_with_sky(|index| match index {
            0..=10 => LightContainer::Empty(15),
            _ => LightContainer::Empty(0),
        }));
    }

    /// A vanilla chunk carries tags this server has no field for. Dropping them
    /// on save destroys map data: `structures` is what makes a village a
    /// village to every structure-aware feature, and the generation-phase tags
    /// decide what still has to happen to a chunk that is not finished yet.
    #[test]
    fn saving_keeps_the_top_level_tags_this_server_never_reads() {
        use crate::chunk::ChunkData;
        use pumpkin_util::math::vector2::Vector2;

        let mut nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);

        let mut structures = NbtCompound::new();
        structures.put("starts", NbtTag::Compound(NbtCompound::new()));
        structures.put("References", NbtTag::Compound(NbtCompound::new()));
        nbt.root_tag.put("structures", NbtTag::Compound(structures));
        nbt.root_tag.put(
            "PostProcessing",
            NbtTag::List(vec![NbtTag::List(vec![NbtTag::Short(0x0123)])]),
        );
        nbt.root_tag.put(
            "carving_mask",
            NbtTag::ByteArray(vec![1i8, 2, 3].into_boxed_slice()),
        );
        nbt.root_tag.put_long("LastUpdate", 1_287_805);

        let written = nbt.root_tag.clone();
        let chunk = ChunkData::from_bytes(&nbt.try_write().unwrap(), Vector2::new(0, 0))
            .expect("chunk parses");
        let saved = chunk.to_bytes().expect("chunk serializes");

        let mut cursor = std::io::Cursor::new(saved.as_ref());
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
        let reloaded = pumpkin_nbt::Nbt::read(&mut reader).expect("saved chunk parses");

        for key in ["structures", "PostProcessing", "carving_mask", "LastUpdate"] {
            assert_eq!(
                reloaded.root_tag.get(key),
                written.get(key),
                "{key} did not survive the save"
            );
        }
    }

    /// `MODELLED_ROOT_TAGS` can fall behind the writer. When it does, the name
    /// lands in the preserved bag as well, and the value the server computed
    /// still has to be the one that reaches disk — a stale tag winning would be
    /// a worse bug than the dropped tags this preservation exists to prevent.
    #[test]
    fn a_preserved_tag_never_shadows_one_this_server_owns() {
        use crate::chunk::ChunkData;
        use pumpkin_util::math::vector2::Vector2;

        let nbt = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        let chunk = ChunkData::from_bytes(&nbt.try_write().unwrap(), Vector2::new(0, 0))
            .expect("chunk parses");
        chunk
            .preserved_tags
            .lock()
            .unwrap()
            .put_int("DataVersion", 1);

        let saved = chunk.to_bytes().expect("chunk serializes");
        let mut cursor = std::io::Cursor::new(saved.as_ref());
        let mut reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
        let reloaded = pumpkin_nbt::Nbt::read(&mut reader).expect("saved chunk parses");

        assert_eq!(
            reloaded.root_tag.get_int("DataVersion"),
            Some(WORLD_DATA_VERSION)
        );
    }

    #[test]
    fn chunk_rejects_older_data_version() {
        use crate::chunk::{ChunkData, ChunkEntityData};
        use pumpkin_util::math::vector2::Vector2;

        let mut old_anvil = test_chunk(vec![test_section(-4, "minecraft:stone", true)]);
        old_anvil
            .root_tag
            .put_int("DataVersion", MINIMUM_SUPPORTED_WORLD_DATA_VERSION - 1);
        assert!(matches!(
            ChunkData::from_bytes(&old_anvil.try_write().unwrap(), Vector2::new(0, 0)),
            Err(ChunkReadingError::ParsingError(
                ChunkParsingError::UnsupportedDataVersion(_)
            ))
        ));

        let valid = ChunkData::from_bytes(
            &test_chunk(vec![test_section(-4, "minecraft:stone", true)])
                .try_write()
                .unwrap(),
            Vector2::new(0, 0),
        )
        .expect("current version chunk parses");
        let mut pump_bytes = valid.to_pump_bytes().expect("pump serializes").to_vec();
        pump_bytes[5..9].copy_from_slice(&(MINIMUM_SUPPORTED_WORLD_DATA_VERSION - 1).to_be_bytes());
        assert!(matches!(
            ChunkData::from_bytes(&pump_bytes.into(), Vector2::new(0, 0)),
            Err(ChunkReadingError::ParsingError(
                ChunkParsingError::UnsupportedDataVersion(_)
            ))
        ));

        let mut old_entity = NbtCompound::new();
        old_entity.put_int("DataVersion", MINIMUM_SUPPORTED_WORLD_DATA_VERSION - 1);
        old_entity.put("Position", NbtTag::IntArray(vec![0, 0]));
        let old_entity_bytes = pumpkin_nbt::Nbt::new(String::new(), old_entity)
            .try_write()
            .unwrap();
        assert!(matches!(
            ChunkEntityData::from_bytes(&old_entity_bytes, Vector2::new(0, 0)),
            Err(ChunkReadingError::ParsingError(
                ChunkParsingError::UnsupportedDataVersion(_)
            ))
        ));
    }
}

#[cfg(test)]
#[path = "ironpumpkin_tests.rs"]
mod ironpumpkin_tests;

#[cfg(test)]
#[path = "unread_tests.rs"]
mod unread_tests;
