//! Vanilla `ChunkAccess.postProcessing`: the blocks that world generation marks for an update
//! when the chunk becomes full.
//!
//! World generation writes blocks without neighbour updates. A mark asks for the update that
//! vanilla `LevelChunk.postProcessGeneration` runs: the fluid tick of the block, and the
//! `LiquidBlock` tick or `Block.updateFromNeighbourShapes`.

use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};

/// The vanilla `PostProcessing` tag of the chunk NBT.
pub const POST_PROCESSING_TAG: &str = "PostProcessing";

/// The marks of generated sculk veins in the custom data of chunks saved before the veins used
/// [`PostProcessing`]: packed block positions.
const LEGACY_SCULK_VEINS: &str = "pumpkin:sculk_vein_postprocessing";
/// The veins of [`LEGACY_SCULK_VEINS`] whose fluid ticked already.
const LEGACY_TICKED_VEINS: &str = "pumpkin:sculk_vein_fluid_ticked";

/// The marks per section index, as vanilla `ShortList[]`. Each mark is the packed offset
/// `x | y << 4 | z << 8` of vanilla `ProtoChunk.packOffsetCoordinates`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct PostProcessing {
    sections: Vec<Vec<i16>>,
}

impl PostProcessing {
    /// Vanilla `ProtoChunk.packOffsetCoordinates`.
    #[must_use]
    pub const fn pack(x: i32, y: i32, z: i32) -> i16 {
        ((x & 15) | ((y & 15) << 4) | ((z & 15) << 8)) as i16
    }

    /// Vanilla `ProtoChunk.markPosForPostProcessing`. A section index outside the
    /// `section_count` of the chunk is ignored, as vanilla `isInsideBuildHeight`.
    pub fn mark(&mut self, section_index: i32, section_count: usize, packed: i16) {
        let Ok(index) = usize::try_from(section_index) else {
            return;
        };
        if index >= section_count {
            return;
        }
        if self.sections.len() < section_count {
            self.sections.resize_with(section_count, Vec::new);
        }
        self.sections[index].push(packed);
    }

    /// The number of marks per section, for [`Self::truncate`] and [`Self::after`].
    pub(crate) fn counts(&self) -> Vec<usize> {
        self.sections.iter().map(Vec::len).collect()
    }

    /// Drops the marks made after `counts` was taken.
    pub(crate) fn truncate(&mut self, counts: &[usize]) {
        for (index, section) in self.sections.iter_mut().enumerate() {
            section.truncate(counts.get(index).copied().unwrap_or(0));
        }
    }

    /// The marks made after `counts` was taken.
    pub(crate) fn after(&self, counts: &[usize]) -> Self {
        let sections = self.sections.iter().enumerate();
        Self {
            sections: sections
                .map(|(index, section)| {
                    let count = counts.get(index).copied().unwrap_or(0);
                    section.get(count..).unwrap_or_default().to_vec()
                })
                .collect(),
        }
    }

    /// Adds the marks of `other` after the own marks.
    pub(crate) fn append(&mut self, other: Self) {
        if self.sections.len() < other.sections.len() {
            self.sections.resize_with(other.sections.len(), Vec::new);
        }
        for (section, marks) in self.sections.iter_mut().zip(other.sections) {
            section.extend(marks);
        }
    }

    #[must_use]
    pub fn is_empty(&self) -> bool {
        self.sections.iter().all(Vec::is_empty)
    }

    /// Takes the marks of the lowest `count` sections. The next section is the lowest one then.
    pub(super) fn split_lowest(&mut self, count: usize) -> Self {
        let own = self.sections.split_off(count.min(self.sections.len()));
        Self {
            sections: std::mem::replace(&mut self.sections, own),
        }
    }

    /// Puts `count` sections with the marks of `lower` below the lowest section.
    pub(super) fn put_below(&mut self, lower: &Self, count: usize) {
        if self.is_empty() && lower.is_empty() {
            return;
        }
        let mut sections = lower.sections.clone();
        sections.resize_with(count, Vec::new);
        sections.append(&mut self.sections);
        self.sections = sections;
    }

    /// The marked positions in vanilla order: by section index, then in mark order. Vanilla
    /// `ProtoChunk.unpackOffsetCoordinates`.
    pub fn positions(
        &self,
        chunk_x: i32,
        chunk_z: i32,
        min_section_y: i32,
    ) -> impl Iterator<Item = BlockPos> + '_ {
        self.sections
            .iter()
            .enumerate()
            .flat_map(move |(index, section)| {
                let section_y = min_section_y + index as i32;
                section.iter().map(move |&packed| {
                    let packed = i32::from(packed);
                    BlockPos::new(
                        (chunk_x << 4) + (packed & 15),
                        (section_y << 4) + ((packed >> 4) & 15),
                        (chunk_z << 4) + ((packed >> 8) & 15),
                    )
                })
            })
    }

    /// Vanilla `SerializableChunkData.parse`: a list of short lists, one per section index.
    #[must_use]
    pub fn read(root: &NbtCompound) -> Self {
        let Some(list) = root.get_list(POST_PROCESSING_TAG) else {
            return Self::default();
        };
        let sections = list
            .iter()
            .map(|section| match section {
                NbtTag::List(offsets) => offsets
                    .iter()
                    .map(|offset| match offset {
                        NbtTag::Short(value) => *value,
                        _ => 0,
                    })
                    .collect(),
                _ => Vec::new(),
            })
            .collect();
        Self { sections }
    }

    /// Moves the sculk vein marks of an old save out of `custom_data` into this list. A position in
    /// another chunk is dropped, because a mark has no chunk and would hit a wrong block.
    pub fn take_legacy_sculk_veins(
        &mut self,
        custom_data: &mut NbtCompound,
        chunk: Vector2<i32>,
        min_y: i32,
        section_count: usize,
    ) {
        custom_data.child_tags.remove(LEGACY_TICKED_VEINS);
        let Some(NbtTag::LongArray(positions)) = custom_data.child_tags.remove(LEGACY_SCULK_VEINS)
        else {
            return;
        };
        for packed in positions {
            let pos = BlockPos::from_i64(packed);
            if pos.chunk_position() != chunk {
                continue;
            }
            let pos = pos.0;
            self.mark(
                (pos.y >> 4) - (min_y >> 4),
                section_count,
                Self::pack(pos.x, pos.y, pos.z),
            );
        }
    }

    /// Vanilla `SerializableChunkData.packOffsets`. An empty list is not written.
    pub fn write(&self, root: &mut NbtCompound) {
        if self.is_empty() {
            return;
        }
        let sections = self
            .sections
            .iter()
            .map(|section| {
                NbtTag::List(section.iter().map(|&value| NbtTag::Short(value)).collect())
            })
            .collect();
        root.put_list(POST_PROCESSING_TAG, sections);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn marks_unpack_in_vanilla_order_and_survive_nbt() {
        let mut marks = PostProcessing::default();
        // Overworld: 24 sections from section y -4.
        marks.mark(5, 24, PostProcessing::pack(-17, 20, 33));
        marks.mark(0, 24, PostProcessing::pack(3, -60, 4));
        marks.mark(24, 24, PostProcessing::pack(0, 320, 0));
        marks.mark(-1, 24, PostProcessing::pack(0, -70, 0));

        let positions: Vec<_> = marks.positions(-2, 2, -4).collect();
        assert_eq!(
            positions,
            [BlockPos::new(-29, -60, 36), BlockPos::new(-17, 20, 33)]
        );

        let mut root = NbtCompound::new();
        marks.write(&mut root);
        let list = root.get_list(POST_PROCESSING_TAG).unwrap();
        assert_eq!(list.len(), 24);
        assert_eq!(PostProcessing::read(&root), marks);

        let mut empty = NbtCompound::new();
        PostProcessing::default().write(&mut empty);
        assert!(empty.get_list(POST_PROCESSING_TAG).is_none());
        assert!(PostProcessing::read(&empty).is_empty());
    }

    /// A chunk saved with the sculk vein list of the custom data gets the marks from both
    /// formats, and the old keys are gone. Another custom key stays.
    #[test]
    fn saved_sculk_vein_marks_move_into_the_list() {
        use crate::chunk::ChunkData;

        for encode in [
            ChunkData::internal_to_bytes,
            ChunkData::internal_to_pump_bytes as fn(&ChunkData) -> _,
        ] {
            let chunk = ChunkData::empty(-1, 2);
            let (first, second) = (BlockPos::new(-3, -20, 40), BlockPos::new(-16, -50, 32));
            chunk
                .post_processing
                .lock()
                .unwrap()
                .mark(0, 24, PostProcessing::pack(-1, -64, 33));
            let mut data = chunk.custom_data.lock().unwrap();
            data.put(
                LEGACY_SCULK_VEINS,
                NbtTag::LongArray(vec![
                    first.as_long(),
                    second.as_long(),
                    first.as_long(),
                    // Another chunk.
                    BlockPos::new(13, -20, 40).as_long(),
                ]),
            );
            data.put(LEGACY_TICKED_VEINS, NbtTag::LongArray(vec![1, 0]));
            data.put("test:kept", NbtTag::Int(3));
            drop(data);
            let saved = encode(&chunk).unwrap();
            let loaded = ChunkData::internal_from_bytes(&saved, Vector2::new(-1, 2)).unwrap();
            let marks: Vec<_> = loaded
                .post_processing
                .lock()
                .unwrap()
                .positions(-1, 2, -4)
                .collect();
            assert_eq!(marks, [BlockPos::new(-1, -64, 33), second, first, first]);
            let data = loaded.custom_data.lock().unwrap();
            assert_eq!(data.child_tags.len(), 1);
            assert_eq!(data.get_int("test:kept"), Some(3));
            let preserved = loaded.preserved_tags.lock().unwrap();
            assert!(preserved.get_list(POST_PROCESSING_TAG).is_none());
        }
    }
}
