use pumpkin_util::random::{RandomGenerator, xoroshiro128::Xoroshiro};

use crate::generation::positions::chunk_pos::{start_block_x, start_block_z};

use super::{NbtCompound, NbtTag, ProtoChunk, StructureInstance, StructureStart, Vector2, start};

impl ProtoChunk {
    /// Vanilla `WorldGenRegion.getRandom` for the region around this chunk. The caller gives it
    /// back with [`Self::put_region_random`], so the next user continues its sequence.
    pub(crate) fn take_region_random(&mut self) -> RandomGenerator {
        self.region_random.take().unwrap_or_else(|| {
            RandomGenerator::Xoroshiro(
                Xoroshiro::from_seed(self.world_seed)
                    .next_splitter()
                    .split_string("minecraft:worldgen_region_random")
                    .next_splitter()
                    .split_pos(start_block_x(self.x), 0, start_block_z(self.z)),
            )
        })
    }

    pub(crate) const fn put_region_random(&mut self, random: RandomGenerator) {
        self.region_random = Some(random);
    }

    /// The vanilla `structures` tag of this chunk, as `SerializableChunkData.packStructureData`
    /// builds it.
    #[must_use]
    pub fn structure_data(&self) -> NbtCompound {
        if let Some(saved) = &self.saved_structure_data {
            return saved.clone();
        }
        let chunk_pos = Vector2::new(self.x, self.z);
        let unread = |name| {
            let kept = self.unread_structures.get_compound(name);
            kept.cloned().unwrap_or_default()
        };
        let mut starts = unread("starts");
        for (structure, instance) in &self.structure_starts {
            if let StructureInstance::Start(position) = instance
                && StructureStart::from_position(*structure, chunk_pos, position).is_some()
            {
                starts.put_compound(
                    &format!("minecraft:{}", structure.to_name()),
                    start::create_tag(chunk_pos, position),
                );
            }
        }
        let mut references = unread("References");
        for (structure, chunks) in &self.packed_structure_references {
            references.put(
                &format!("minecraft:{}", structure.to_name()),
                NbtTag::LongArray(chunks.clone()),
            );
        }
        let mut tag = NbtCompound::new();
        tag.put_compound("starts", starts);
        tag.put_compound("References", references);
        tag
    }
}
