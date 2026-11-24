//! Vanilla `LevelChunk.postProcessGeneration`: the updates that world generation marked in a
//! chunk run when the chunk starts to tick.

use std::sync::Arc;

use pumpkin_data::{Block, fluid::Fluid};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
use pumpkin_world::{chunk::io::Dirtiable, world::BlockFlags};

use super::World;
use crate::block::OnScheduledTickArgs;

impl World {
    /// Runs the post-processing marks of a chunk that became block ticking, and clears them.
    ///
    /// Vanilla runs them before the chunk goes to the clients. Here the chunk can be on a
    /// client already, so a changed block is sent to the clients.
    ///
    /// Vanilla ticks a chunk only when its neighbours are loaded. A chunk with a neighbour that
    /// is not loaded keeps its marks and waits in `pending_post_processing`.
    pub(super) fn post_process_generation(self: &Arc<Self>, chunk_pos: Vector2<i32>) {
        let has_marks = self
            .level
            .read_chunk_sync(&chunk_pos, |chunk| {
                !chunk
                    .post_processing
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .is_empty()
            })
            .unwrap_or(false);
        if !has_marks {
            return;
        }
        let neighbours_loaded = (-1..=1).all(|dx| {
            (-1..=1).all(|dz| {
                self.level
                    .is_chunk_loaded(&Vector2::new(chunk_pos.x + dx, chunk_pos.y + dz))
            })
        });
        if !neighbours_loaded {
            self.pending_post_processing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .insert(chunk_pos);
            return;
        }
        let min_section_y = self.dimension.min_y >> 4;
        let positions: Vec<BlockPos> = self
            .level
            .read_chunk_sync(&chunk_pos, |chunk| {
                let marks = std::mem::take(
                    &mut *chunk
                        .post_processing
                        .lock()
                        .unwrap_or_else(std::sync::PoisonError::into_inner),
                );
                chunk.mark_dirty(true);
                marks
                    .positions(chunk_pos.x, chunk_pos.y, min_section_y)
                    .collect()
            })
            .unwrap_or_default();
        self.run_post_processing(&positions);
    }

    /// Retries the chunks of [`Self::post_process_generation`] that waited for a neighbour.
    /// A chunk that stopped ticking keeps its marks for the next time it ticks.
    pub(super) fn retry_post_processing(
        self: &Arc<Self>,
        block_ticking_chunks: &rustc_hash::FxHashSet<Vector2<i32>>,
    ) {
        let waiting = std::mem::take(
            &mut *self
                .pending_post_processing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner),
        );
        for chunk_pos in waiting {
            if block_ticking_chunks.contains(&chunk_pos) && self.level.is_chunk_loaded(&chunk_pos) {
                self.post_process_generation(chunk_pos);
            }
        }
    }

    /// The loop body of vanilla `postProcessGeneration` for each marked position: the fluid
    /// tick, then the `LiquidBlock` tick or `Block.updateFromNeighbourShapes`.
    pub(crate) fn run_post_processing(self: &Arc<Self>, positions: &[BlockPos]) {
        // Vanilla flag 276 has no neighbour update and keeps the shape. The client update is
        // there because the client can have the chunk already.
        let flags = BlockFlags::NOTIFY_LISTENERS
            | BlockFlags::UPDATE_KNOWN_SHAPE
            | BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK;
        for pos in positions {
            let state_id = self.get_block_state_id(pos);
            let fluid = Self::get_fluid_from_state_id(state_id);
            if fluid.id != Fluid::EMPTY.id
                && let Some(pumpkin_fluid) = self.block_registry.get_pumpkin_fluid(fluid.id)
            {
                pumpkin_fluid.on_scheduled_tick(self, fluid, pos);
            }
            // The fluid tick can change the block.
            let state_id = self.get_block_state_id(pos);
            let block = Block::from_state_id(state_id);
            if block.id == Block::WATER.id || block.id == Block::LAVA.id {
                if let Some(pumpkin_block) = self.block_registry.get_pumpkin_block(block.id) {
                    pumpkin_block.on_scheduled_tick(OnScheduledTickArgs {
                        world: self,
                        block,
                        position: pos,
                    });
                }
            } else {
                let new_state_id = self.update_from_neighbor_shapes(state_id, pos);
                if new_state_id != state_id {
                    self.set_block_state(pos, new_state_id, flags);
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_data::{
        Block, BlockStateId,
        block_properties::{
            HorizontalFacing, OakFenceLikeProperties, PointedDripstoneLikeProperties,
            SpeleothemThickness, StairsShape, WhiteWoolStairsLikeProperties,
        },
    };
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
    use pumpkin_world::chunk::{ChunkData, post_processing::PostProcessing};

    use crate::entity::ai::test_support::world;

    /// Writes a block without updates, as world generation does, and marks it.
    fn place(chunk: &ChunkData, x: i32, y: i32, z: i32, state: BlockStateId, mark: bool) {
        chunk.set_block_absolute_y((x & 15) as usize, y, (z & 15) as usize, state);
        if mark {
            chunk.post_processing.lock().unwrap().mark(
                (y >> 4) + 4,
                24,
                PostProcessing::pack(x, y, z),
            );
        }
    }

    fn stairs(facing: HorizontalFacing) -> BlockStateId {
        let mut properties =
            WhiteWoolStairsLikeProperties::from_state_id(Block::OAK_STAIRS.default_state.id);
        properties.facing = facing;
        properties.to_state_id(&Block::OAK_STAIRS)
    }

    #[tokio::test]
    async fn saved_marks_run_when_the_chunk_starts_to_tick()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let center = ChunkData::empty(0, 0);
        let stone = Block::STONE.default_state.id;
        let fence = Block::OAK_FENCE.default_state.id;
        // A fence next to a stone block, and a fence at the chunk edge next to a stone block of
        // the east chunk.
        place(&center, 2, 64, 2, fence, true);
        place(&center, 3, 64, 2, stone, false);
        place(&center, 15, 64, 0, fence, true);
        // Stairs facing north with stairs facing west in front: vanilla `StairBlock` gives the
        // first one the outer left shape.
        place(&center, 5, 64, 5, stairs(HorizontalFacing::North), true);
        place(&center, 5, 64, 4, stairs(HorizontalFacing::West), true);
        // Two sulfur spikes on stone, both placed as tips: the lower one becomes a frustum, as
        // in the vanilla sulfur spring at seed 1.
        place(&center, 10, 63, 10, stone, false);
        place(
            &center,
            10,
            64,
            10,
            Block::SULFUR_SPIKE.default_state.id,
            true,
        );
        place(
            &center,
            10,
            65,
            10,
            Block::SULFUR_SPIKE.default_state.id,
            true,
        );
        // A poppy whose dirt the template replaced with air.
        place(&center, 8, 65, 8, Block::POPPY.default_state.id, true);

        // The marks go through the chunk NBT, as a proto chunk saved before it is full.
        let bytes = center.internal_to_bytes();
        let loaded = ChunkData::internal_from_bytes(&bytes, Vector2::new(0, 0))?;
        assert_eq!(
            *loaded.post_processing.lock().unwrap(),
            *center.post_processing.lock().unwrap()
        );
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), std::sync::Arc::new(loaded));
        for (x, z) in [(-1, -1), (-1, 0), (-1, 1), (0, -1), (0, 1), (1, -1), (1, 1)] {
            world
                .level
                .loaded_chunks
                .insert(Vector2::new(x, z), ChunkData::empty_sync(x, z));
        }
        world
            .forced_chunks
            .lock()
            .unwrap()
            .insert(Vector2::new(0, 0));

        // The east chunk is not loaded: the marks wait.
        world.update_active_chunks();
        assert_eq!(world.get_block_state_id(&BlockPos::new(2, 64, 2)), fence);

        let east = ChunkData::empty(1, 0);
        place(&east, 16, 64, 0, stone, false);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(1, 0), std::sync::Arc::new(east));
        world.update_active_chunks();

        let fence_at = |x, z| {
            OakFenceLikeProperties::from_state_id(
                world.get_block_state_id(&BlockPos::new(x, 64, z)),
            )
        };
        assert!(fence_at(2, 2).east);
        assert!(!fence_at(2, 2).west);
        assert!(fence_at(15, 0).east);
        let shape = |z| {
            WhiteWoolStairsLikeProperties::from_state_id(
                world.get_block_state_id(&BlockPos::new(5, 64, z)),
            )
            .shape
        };
        assert_eq!(shape(5), StairsShape::OuterLeft);
        assert_eq!(shape(4), StairsShape::Straight);
        let thickness = |y| {
            PointedDripstoneLikeProperties::from_state_id(
                world.get_block_state_id(&BlockPos::new(10, y, 10)),
            )
            .thickness
        };
        assert_eq!(thickness(64), SpeleothemThickness::Frustum);
        assert_eq!(thickness(65), SpeleothemThickness::Tip);
        assert_eq!(
            world.get_block_state_id(&BlockPos::new(8, 65, 8)),
            Block::AIR.default_state.id
        );
        let cleared = world
            .level
            .read_chunk_sync(&Vector2::new(0, 0), |chunk| {
                chunk.post_processing.lock().unwrap().is_empty()
            })
            .unwrap();
        assert!(cleared);
        world.level.shutdown().await;
        Ok(())
    }
}
