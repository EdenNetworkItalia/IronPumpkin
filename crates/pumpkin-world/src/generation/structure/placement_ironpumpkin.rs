use super::{
    BlockPos, DashMap, GlobalStructureCache, StructureKeys, StructurePosition, StructureStart,
    Vector2,
};
use crate::chunk::ChunkData;
use crate::chunk_system::chunk_state::StagedChunkEnum;

/// The structures whose height a new build can compute in another way than the build that saved
/// them, and that reach into more than one chunk.
const fn takes_saved_height(structure: StructureKeys) -> bool {
    matches!(
        structure,
        StructureKeys::Mansion | StructureKeys::DesertPyramid
    )
}

/// Whether the generation of `chunk` still places the structures that it refers to. A chunk that was
/// saved after its structure references does not wait for the chunks of its structures.
pub fn continues_structures(chunk: &ChunkData) -> bool {
    (StagedChunkEnum::StructureReferences..StagedChunkEnum::Features)
        .contains(&StagedChunkEnum::from(chunk.status))
}

impl GlobalStructureCache {
    /// Records a structure start read from chunk data, so lookups find it after a restart. A
    /// start that this run computed at another height is dropped, so that it is built again at
    /// the saved one.
    pub fn add_saved_start(&self, start: StructureStart) {
        let key = (start.structure, start.chunk_pos.x, start.chunk_pos.y);
        self.saved_starts
            .get_or_init(DashMap::new)
            .insert(key, start);
        if let Some(saved) = self.saved_height(start.structure, start.chunk_pos)
            && let Some(computed) = self.structure_starts.starts.get()
        {
            computed.remove_if(&key, |_, cached| {
                cached.get().is_some_and(|position| {
                    position.as_ref().and_then(StructurePosition::min_y) != Some(saved)
                })
            });
        }
    }

    /// The lowest y of the saved pieces of a start. It wins over a computed height, because other
    /// chunks of the structure can hold its blocks already.
    pub(crate) fn saved_height(
        &self,
        structure: StructureKeys,
        chunk_pos: Vector2<i32>,
    ) -> Option<i32> {
        if !takes_saved_height(structure) {
            return None;
        }
        let key = (structure, chunk_pos.x, chunk_pos.y);
        let min_y = self.saved_starts.get()?.get(&key)?.bounding_box.min.y;
        // A pyramid starts at y 64 and finds its height when its first chunk is placed.
        (structure == StructureKeys::Mansion || min_y != 64).then_some(min_y)
    }

    /// The saved starts that the generation of `chunk` needs from disk, with their chunks.
    pub(crate) fn unread_starts(&self, chunk: &ChunkData) -> Vec<(StructureKeys, Vector2<i32>)> {
        let mut references = chunk.structure_references();
        references.retain(|&(structure, pos)| {
            takes_saved_height(structure)
                && (pos.x, pos.y) != (chunk.x, chunk.z)
                && !self.has_saved_start(structure, pos)
        });
        references
    }

    pub(crate) fn has_saved_start(&self, structure: StructureKeys, pos: Vector2<i32>) -> bool {
        self.saved_starts
            .get()
            .is_some_and(|saved| saved.contains_key(&(structure, pos.x, pos.y)))
    }

    /// Vanilla `StructureManager.getStartForStructure`: the start of `structure` owned by
    /// `chunk_pos`, read from chunk data or computed by the generator in this run.
    #[must_use]
    pub fn get_start_for_structure(
        &self,
        structure: StructureKeys,
        chunk_pos: Vector2<i32>,
    ) -> Option<StructureStart> {
        let key = (structure, chunk_pos.x, chunk_pos.y);
        if let Some(saved) = self.saved_starts.get().and_then(|saved| saved.get(&key)) {
            return Some(*saved);
        }
        let computed = self
            .structure_starts
            .starts
            .get()?
            .get(&key)?
            .value()
            .get()?
            .clone()?;
        StructureStart::from_position(structure, chunk_pos, &computed)
    }

    /// The starts that `references` point to and whose bounding box contains `pos`.
    ///
    /// Mirrors vanilla `StructureManager.startsForStructure` over the references of the chunk
    /// that holds `pos`, filtered by `BoundingBox.isInside` as `getStructureAt` does.
    #[must_use]
    pub fn structure_starts_at(
        &self,
        pos: &BlockPos,
        references: &[(StructureKeys, Vector2<i32>)],
    ) -> Vec<StructureStart> {
        references
            .iter()
            .filter_map(|&(structure, chunk_pos)| {
                self.get_start_for_structure(structure, chunk_pos)
            })
            .filter(|start| start.is_inside(pos))
            .collect()
    }
}
