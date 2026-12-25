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

use std::sync::OnceLock;

use pumpkin_data::{
    Block, BlockId, BlockStateId, dynamic,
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
        let table = self.legacy().map(|ids| ids.block_states);
        match StoredId::new(table, raw, BlockStateId::COUNT) {
            StoredId::Generated(id) => BlockStateId::new(id),
            StoredId::Custom(index) => custom_ids()?.block_states.get(index).copied(),
        }
    }

    pub(super) fn block(self, raw: u16) -> Option<BlockId> {
        let table = self.legacy().map(|ids| ids.blocks);
        match StoredId::new(table, raw, BlockId::COUNT) {
            StoredId::Generated(id) => BlockId::new(id),
            StoredId::Custom(index) => custom_ids()?.blocks.get(index).copied(),
        }
    }

    const fn legacy(self) -> Option<&'static LegacyIds> {
        match self {
            Self::Current => None,
            Self::Legacy(ids) => Some(ids),
        }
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

/// What a stored numeric id means.
#[derive(Debug, PartialEq, Eq)]
enum StoredId {
    /// An id of the generated data of this version.
    Generated(u16),
    /// The place in [`CustomIds`].
    Custom(usize),
}

impl StoredId {
    /// `table` has the id of this version for each generated id of an older version. The custom ids
    /// followed the generated ones.
    fn new(table: Option<&[u16]>, raw: u16, generated_count: u16) -> Self {
        let raw_index = usize::from(raw);
        let count = table.map_or(usize::from(generated_count), <[u16]>::len);
        if raw_index >= count {
            return Self::Custom(raw_index - count);
        }
        Self::Generated(table.map_or(raw, |table| table[raw_index]))
    }
}

/// The custom blocks and block states of this server in the order that a numeric chunk has them:
/// by name, with the placeholders of the content manifest between the registered blocks. The ids
/// of today have another order. The block for unknown blocks is younger than these chunks.
struct CustomIds {
    blocks: Vec<BlockId>,
    block_states: Vec<BlockStateId>,
}

/// `None` before the content registry freezes.
fn custom_ids() -> Option<&'static CustomIds> {
    static IDS: OnceLock<CustomIds> = OnceLock::new();
    let tables = dynamic::tables()?;
    Some(IDS.get_or_init(|| {
        let mut blocks: Vec<&Block> = tables
            .blocks()
            .iter()
            .filter(|block| block.name != dynamic::UNKNOWN_BLOCK)
            .collect();
        blocks.sort_unstable_by_key(|block| block.name);
        CustomIds {
            blocks: blocks.iter().map(|block| block.id).collect(),
            block_states: blocks
                .iter()
                .flat_map(|block| block.states.iter().map(|state| state.id))
                .collect(),
        }
    }))
}

#[cfg(test)]
mod tests {
    use super::{PumpIds, StoredId};
    use pumpkin_data::{
        Block, BlockId, BlockStateId,
        dynamic::{self, BlockDefinition, BlockPropertyDefinition},
        legacy_ids::LEGACY_IDS,
    };

    #[test]
    fn a_custom_id_keeps_its_offset_after_the_generated_ids() {
        use StoredId::{Custom, Generated};
        let table = [4, 7];
        assert_eq!(StoredId::new(Some(&table), 1, 10), Generated(7));
        assert_eq!(StoredId::new(Some(&table), 2, 10), Custom(0));
        assert_eq!(StoredId::new(Some(&table), 5, 10), Custom(3));
        assert_eq!(StoredId::new(None, 9, 10), Generated(9));
        assert_eq!(StoredId::new(None, 12, 10), Custom(2));
    }

    /// The writer gave the custom ids in name order. Today a placeholder of the content manifest
    /// has a later id than each registered block, and the reserved one was not there at all.
    #[test]
    fn stored_custom_ids_are_in_name_order() {
        let block = |name: &str, properties| BlockDefinition {
            name: name.to_string(),
            display: Block::STONE.default_state.id,
            properties,
            tags: Vec::new(),
        };
        let lit = || vec![BlockPropertyDefinition::bool("lit", false)];
        dynamic::register_block(block("test:lamp", lit())).unwrap();
        dynamic::register_block(block("test:post", Vec::new())).unwrap();
        dynamic::register_placeholder_block(block("gone:lamp", lit())).unwrap();
        dynamic::register_placeholder_block(block("test:middle", Vec::new())).unwrap();
        dynamic::freeze().unwrap();
        let lamp = Block::from_name("test:lamp").unwrap();
        let gone = Block::from_name("gone:lamp").unwrap();
        assert!(lamp.id.as_u16() < gone.id.as_u16(), "the ids of today");

        let expected_blocks = ["gone:lamp", "test:lamp", "test:middle", "test:post"];
        let expected_states = [
            ("gone:lamp", 0),
            ("gone:lamp", 1),
            ("test:lamp", 0),
            ("test:lamp", 1),
            ("test:middle", 0),
            ("test:post", 0),
        ];
        let legacy = LEGACY_IDS.first().unwrap();
        for (ids, first_block, first_state) in [
            (PumpIds::Current, BlockId::COUNT, BlockStateId::COUNT),
            (
                PumpIds::Legacy(legacy),
                legacy.blocks.len() as u16,
                legacy.block_states.len() as u16,
            ),
        ] {
            for (raw, name) in (first_block..).zip(expected_blocks) {
                let block = ids.block(raw).map(|id| Block::from_id(id).name);
                assert_eq!(block, Some(name));
            }
            for (raw, (name, index)) in (first_state..).zip(expected_states) {
                let state = &Block::from_name(name).unwrap().states[index];
                assert_eq!(ids.block_state(raw), Some(state.id), "{name} {index}");
            }
            assert_eq!(ids.block(first_block + 4), None);
            assert_eq!(ids.block_state(first_state + 6), None);
            assert_eq!(ids.block(u16::MAX), None);
            assert_eq!(ids.block_state(u16::MAX), None);
            // The last generated ids stay what they are.
            let stone = Block::STONE.default_state.id;
            if matches!(ids, PumpIds::Current) {
                assert_eq!(ids.block_state(stone.as_u16()), Some(stone));
            }
        }
    }
}
