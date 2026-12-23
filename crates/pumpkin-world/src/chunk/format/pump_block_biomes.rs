//! The biomes of single blocks in the pump format.

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use rustc_hash::FxHashMap;

use super::ChunkSectionBiomes;
use crate::chunk::palette::{BiomePalette, SectionBiomePalette};

/// The root tag that keeps [`crate::chunk::ChunkSections::block_biomes`] in a pump chunk, whose sections have a
/// field for the noise biomes only. The palettes hold indexes of the biome table of the file.
pub(super) const PUMP_BLOCK_BIOMES_TAG: &str = "PumpkinBlockBiomes";

/// The sections of [`PUMP_BLOCK_BIOMES_TAG`]. One that has the single biome of its noise biomes is
/// left out.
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

/// `None` if the tag does not fit the chunk.
pub(super) fn read_pump_block_biomes(
    stored: &[NbtTag],
    noise_biomes: &[BiomePalette],
    biome_table: &[u8],
) -> Option<Box<[SectionBiomePalette]>> {
    let mut sections = vec![None; noise_biomes.len()];
    for tag in stored {
        let tag = tag.extract_compound()?;
        let palette = tag.get_byte_array("palette")?.iter();
        let biomes = ChunkSectionBiomes {
            data: tag.get_long_array("data").map(Box::from),
            palette: palette
                .map(|index| biome_table.get(usize::from(*index as u8)).copied())
                .collect::<Option<_>>()?,
        };
        let section = usize::try_from(tag.get_int("Section")?).ok()?;
        *sections.get_mut(section)? = Some(SectionBiomePalette::from_disk_nbt(biomes));
    }
    sections
        .into_iter()
        .zip(noise_biomes)
        .map(|(section, noise)| match noise {
            BiomePalette::Homogeneous(biome) => {
                Some(section.unwrap_or(SectionBiomePalette::Homogeneous(*biome)))
            }
            BiomePalette::Heterogeneous(_) => section,
        })
        .collect()
}
