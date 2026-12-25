//! The biomes of single blocks in the pump format.

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use rustc_hash::FxHashMap;

use super::ChunkSectionBiomes;
use super::unread::SavedPalette;
use crate::chunk::palette::{BIOME_DISK_MIN_BITS, BiomePalette, SectionBiomePalette};
use crate::chunk::unread::{PaletteLayer, UnreadPalettes};

/// The root tag that keeps [`crate::chunk::ChunkSections::block_biomes`] in a pump chunk, whose sections have a
/// field for the noise biomes only. The palettes hold indexes of the biome table of the file.
pub(super) const PUMP_BLOCK_BIOMES_TAG: &str = "PumpkinBlockBiomes";

/// The sections of [`PUMP_BLOCK_BIOMES_TAG`]. One that has the single biome of its noise biomes is
/// left out, so the list can be empty.
pub(super) fn pump_block_biomes(
    sections: &[SectionBiomePalette],
    noise_biomes: &[BiomePalette],
    biome_index: &FxHashMap<u8, u16>,
) -> Vec<NbtTag> {
    let mut stored = Vec::new();
    for (index, (section, noise)) in sections.iter().zip(noise_biomes).enumerate() {
        if let (SectionBiomePalette::Homogeneous(biome), BiomePalette::Homogeneous(noise)) =
            (section, noise)
            && biome == noise
        {
            continue;
        }
        let biomes = section.to_disk_nbt();
        let palette = biomes.palette.iter().map(|id| biome_index[id] as i8);
        let mut tag = NbtCompound::new();
        tag.put_int("Section", index as i32);
        tag.put("palette", NbtTag::ByteArray(palette.collect()));
        if let Some(data) = biomes.data {
            tag.put("data", NbtTag::LongArray(data.into_vec()));
        }
        stored.push(NbtTag::Compound(tag));
    }
    stored
}

/// `None` if the tag does not fit the chunk. `unread` has the raw noise biomes, and gets the raw
/// block biomes: the names of the table that this server does not know.
pub(super) fn read_pump_block_biomes(
    stored: &[NbtTag],
    noise_biomes: &[BiomePalette],
    biome_table: &SavedPalette<u8>,
    unread: &UnreadPalettes,
) -> Option<Box<[SectionBiomePalette]>> {
    let mut sections = vec![None; noise_biomes.len()];
    let mut palettes = Vec::new();
    for tag in stored {
        let tag = tag.extract_compound()?;
        let indexes = tag.get_byte_array("palette")?.iter();
        let indexes = indexes.map(|index| usize::from(*index as u8));
        let values = indexes
            .clone()
            .map(|index| biome_table.values.get(index).copied());
        let names = indexes.enumerate().filter_map(|(at, index)| {
            let (_, name) = biome_table.unread.iter().find(|(of, _)| *of == index)?;
            Some((at, name.clone()))
        });
        let palette = SavedPalette {
            values: values.collect::<Option<Box<[u8]>>>()?,
            unread: names.collect(),
        };
        let data = tag.get_long_array("data");
        let section = usize::try_from(tag.get_int("Section")?).ok()?;
        let biomes = ChunkSectionBiomes {
            data: data.map(Box::from),
            palette: palette.values.clone(),
        };
        *sections.get_mut(section)? = Some(SectionBiomePalette::from_disk_nbt(biomes));
        palettes.push((section, palette, data));
    }
    let left_out: Vec<usize> = (0..sections.len())
        .filter(|&section| sections[section].is_none())
        .collect();
    let sections = sections
        .into_iter()
        .zip(noise_biomes)
        .map(|(section, noise)| match noise {
            BiomePalette::Homogeneous(biome) => {
                Some(section.unwrap_or(SectionBiomePalette::Homogeneous(*biome)))
            }
            BiomePalette::Heterogeneous(_) => section,
        })
        .collect::<Option<_>>()?;

    let layer = PaletteLayer::BlockBiomes;
    for (section, palette, data) in palettes {
        palette.keep_unread::<16>(unread, layer, section, data, BIOME_DISK_MIN_BITS);
    }
    for section in left_out {
        // Such a section has one biome in all its noise cells.
        if let Some(name) = unread.get(PaletteLayer::NoiseBiomes, section, 0) {
            unread.keep_section(layer, section, &[(0, name)], std::iter::repeat(0));
        }
    }
    Some(sections)
}
