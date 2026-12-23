//! Blocks whose saved form this server cannot read in full, for example because their mod is
//! absent. `ChunkSections::unread` keeps them.

use pumpkin_data::Block;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::math::position::BlockPos;
use pumpkin_world::chunk::{ChunkData, io::Dirtiable};

use super::World;

/// The saved form of such a block, to move or copy it.
#[derive(Clone, Debug, PartialEq)]
pub struct UnreadBlock {
    /// The entry in the palette of the chunk.
    pub entry: NbtTag,
    /// The block entity of a block that has only a placeholder in this server.
    pub block_entity: Option<NbtCompound>,
}

/// Whether a placeholder stands at `pos`. The saved block entity there belongs to the missing
/// block, so it stays inactive. Not for a caller that holds the block entities of the chunk.
pub(crate) fn is_placeholder_at(chunk: &ChunkData, pos: &BlockPos) -> bool {
    let relative = pos.chunk_relative_position();
    chunk
        .section
        .get_block_absolute_y(relative.x as usize, relative.y, relative.z as usize)
        .is_some_and(|state| Block::from_state_id(state).is_placeholder())
}

impl World {
    /// The saved form of the block at `pos`, if this server cannot read it in full.
    #[must_use]
    pub fn unread_block(&self, pos: &BlockPos) -> Option<UnreadBlock> {
        self.level.read_chunk_sync(&pos.chunk_position(), |chunk| {
            let relative = pos.chunk_relative_position();
            let (x, z) = (relative.x as usize, relative.z as usize);
            let entry = chunk.section.unread_block(x, relative.y, z)?;
            let block_entity = is_placeholder_at(chunk, pos).then(|| {
                let pending = chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner);
                pending.get(pos).cloned()
            });
            Some(UnreadBlock {
                entry,
                block_entity: block_entity.flatten(),
            })
        })?
    }

    /// Gives the block at `pos` the saved form `block`. The caller sets the state of the copied
    /// block first: another state there means that the block changed, and nothing happens.
    pub fn put_unread_block(&self, pos: &BlockPos, block: &UnreadBlock) {
        self.level.read_chunk_sync(&pos.chunk_position(), |chunk| {
            let relative = pos.chunk_relative_position();
            let (x, z) = (relative.x as usize, relative.z as usize);
            if !chunk
                .section
                .put_unread_block(x, relative.y, z, block.entry.clone())
            {
                return;
            }
            if let Some(mut block_entity) = block.block_entity.clone() {
                block_entity.put_int("x", pos.0.x);
                block_entity.put_int("y", pos.0.y);
                block_entity.put_int("z", pos.0.z);
                chunk
                    .pending_block_entities
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .insert(*pos, block_entity);
            }
            chunk.mark_dirty(true);
        });
    }
}
