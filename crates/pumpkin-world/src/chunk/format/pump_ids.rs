//! The numeric ids of a pump chunk.
//!
//! The payload versions 1 to 3 store block states, block ticks, fluid ticks and biomes by numeric
//! id, and a Minecraft version renumbers them (26.4 adds block states and biomes and merges the
//! flowing fluids). Version 4 stores names. A numeric chunk of an older data version reads through
//! the tables that pumpkin-codegen builds from `assets/legacy/<data version>.json`. A data version
//! without a table is rejected.
//!
//! The fork wrote pump chunks with data version 4903 from 3116c68c1 to 0cc907fad, while its chunk
//! writer produced the 26.2 NBT shape. They hold the ids of 5023 (26.3).

use pumpkin_data::{
    BlockId, BlockStateId,
    fluid::Fluid,
    legacy_ids::{LEGACY_IDS, LegacyIds},
};

use super::{DEFAULT_BIOME, PumpBiomeIds, anvil::WORLD_DATA_VERSION};
use crate::chunk::ChunkParsingError;

#[derive(Clone, Copy)]
pub(super) enum PumpIds {
    /// The ids of [`WORLD_DATA_VERSION`].
    Current,
    /// The ids of an older data version.
    Legacy(&'static LegacyIds),
}

impl PumpIds {
    pub(super) fn for_data_version(data_version: i32) -> Result<Self, ChunkParsingError> {
        if data_version == WORLD_DATA_VERSION {
            return Ok(Self::Current);
        }
        let ids_version = if data_version == 4903 {
            5023
        } else {
            data_version
        };
        LEGACY_IDS
            .iter()
            .find(|ids| ids.data_version == ids_version)
            .map(Self::Legacy)
            .ok_or(ChunkParsingError::UnsupportedDataVersion(data_version))
    }

    pub(super) fn block_state(self, raw: u16) -> Option<BlockStateId> {
        BlockStateId::new(match self {
            Self::Current => raw,
            Self::Legacy(ids) => legacy_id(ids.block_states, raw, BlockStateId::COUNT),
        })
    }

    pub(super) fn block(self, raw: u16) -> Option<BlockId> {
        BlockId::new(match self {
            Self::Current => raw,
            Self::Legacy(ids) => legacy_id(ids.blocks, raw, BlockId::COUNT),
        })
    }

    pub(super) fn fluid(self, raw: u16) -> Option<&'static Fluid> {
        match self {
            Self::Current => Fluid::from_id(raw),
            Self::Legacy(ids) => Fluid::from_id(*ids.fluids.get(usize::from(raw))?),
        }
    }

    /// The biome of each raw id, or `None` when the raw ids are the ids of this version.
    pub(super) fn biomes(self) -> Option<PumpBiomeIds> {
        let Self::Legacy(ids) = self else {
            return None;
        };
        // A raw id outside the table was no biome of that version: the writer names each runtime
        // biome in the chunk (pump version 3), and 26.3 had no runtime biomes. It loads as plains,
        // as an unknown biome of a palette does.
        Some(std::array::from_fn(|raw| {
            ids.biomes.get(raw).copied().unwrap_or(DEFAULT_BIOME)
        }))
    }
}

/// A generated id of the older version maps through its table. A custom id followed the
/// generated ids then and follows them now: the content registry allocates custom ids after the
/// generated counts, in name order, so the same content keeps its offset.
fn legacy_id(table: &[u16], raw: u16, generated_count: u16) -> u16 {
    table.get(usize::from(raw)).copied().unwrap_or_else(|| {
        let custom = usize::from(raw) - table.len();
        // `u16::MAX` is no id: the registry allocates up to `u16::MAX - 1`.
        u16::try_from(custom + usize::from(generated_count)).unwrap_or(u16::MAX)
    })
}

#[cfg(test)]
mod tests {
    use super::legacy_id;

    #[test]
    fn a_custom_id_keeps_its_offset_after_the_generated_ids() {
        let table = [4, 7];
        assert_eq!(legacy_id(&table, 1, 10), 7);
        assert_eq!(legacy_id(&table, 2, 10), 10);
        assert_eq!(legacy_id(&table, 5, 10), 13);
        assert_eq!(legacy_id(&table, u16::MAX, u16::MAX - 1), u16::MAX);
    }
}
