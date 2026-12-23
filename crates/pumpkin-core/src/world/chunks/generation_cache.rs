use std::sync::Arc;

use pumpkin_data::{
    Block, BlockState, BlockStateId,
    biome::Biome,
    fluid::{Fluid, FluidState},
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::{
    HeightMap,
    math::{position::BlockPos, vector2::Vector2, vector3::Vector3},
};
use pumpkin_world::{
    ProtoChunk,
    chunk::ChunkHeightmapType,
    generation::{
        blender::blending_data::BlendingData, height_limit::HeightLimitView,
        proto_chunk::GenerationCache,
    },
    tick::TickPriority,
    world::{BlockAccessor, BlockFlags},
};
use rustc_hash::{FxHashMap, FxHashSet};

use crate::block::entities::block_entity_from_nbt;
use crate::entity::r#type::load_static_entity_from_nbt;
use crate::world::World;

pub struct WorldGenerationCache {
    world: Arc<World>,
    center: ProtoChunk,
    pending: Vec<(BlockPos, BlockStateId)>,
    overlay: FxHashMap<BlockPos, BlockStateId>,
    block_entities: Vec<NbtCompound>,
    entities: Vec<NbtCompound>,
    block_ticks: Vec<(BlockPos, &'static Block, u8)>,
    fluid_ticks: Vec<(BlockPos, &'static Fluid, u8)>,
    post_processing: Vec<BlockPos>,
    marked: FxHashSet<BlockPos>,
}

impl WorldGenerationCache {
    #[must_use]
    pub fn new(world: Arc<World>, pos: &BlockPos) -> Self {
        let generator = world.level.world_gen.load();
        let center = ProtoChunk::new(pos.0.x >> 4, pos.0.z >> 4, &generator);
        Self {
            world,
            center,
            pending: Vec::new(),
            overlay: FxHashMap::default(),
            block_entities: Vec::new(),
            entities: Vec::new(),
            block_ticks: Vec::new(),
            fluid_ticks: Vec::new(),
            post_processing: Vec::new(),
            marked: FxHashSet::default(),
        }
    }

    fn read(&self, pos: &BlockPos) -> BlockStateId {
        self.overlay
            .get(pos)
            .copied()
            .unwrap_or_else(|| self.world.get_block_state_id(pos))
    }

    fn heightmap(&self, heightmap: ChunkHeightmapType, x: i32, z: i32) -> i32 {
        let min_y = self.world.dimension.min_y;
        self.world
            .level
            .loaded_chunks
            .get(&Vector2::new(x >> 4, z >> 4))
            .map_or(min_y, |chunk| {
                chunk
                    .heightmap
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .get(heightmap, x & 15, z & 15, min_y)
                    + 1
            })
    }

    pub fn apply(self) {
        self.apply_while(|| true);
    }

    pub(in crate::world) fn apply_while(self, current: impl Fn() -> bool) {
        for (pos, state_id) in self.pending {
            if !current() {
                return;
            }
            self.world
                .set_block_state(&pos, state_id, BlockFlags::NOTIFY_ALL);
        }
        for nbt in self.block_entities {
            if !current() {
                return;
            }
            if let Some(block_entity) = block_entity_from_nbt(&nbt) {
                self.world.add_block_entity(block_entity);
            }
        }
        // A live world has no full chunk step: the marks run after the blocks are placed.
        self.world.run_post_processing(&self.post_processing);
        for (pos, block, delay) in self.block_ticks {
            self.world
                .schedule_block_tick(block, pos, delay, TickPriority::Normal);
        }
        for (pos, fluid, delay) in self.fluid_ticks {
            self.world
                .schedule_fluid_tick(fluid, pos, delay, TickPriority::Normal);
        }
        for nbt in self.entities {
            if let Some(entity) = load_static_entity_from_nbt(&nbt, Vector3::default(), &self.world)
            {
                self.world.spawn_entity(entity);
            }
        }
    }
}

impl HeightLimitView for WorldGenerationCache {
    fn height(&self) -> u16 {
        self.world.dimension.height as u16
    }

    fn bottom_y(&self) -> i8 {
        self.world.dimension.min_y as i8
    }
}

impl BlockAccessor for WorldGenerationCache {
    fn get_block(&self, position: &BlockPos) -> &'static Block {
        Block::from_state_id(self.read(position))
    }

    fn get_block_state(&self, position: &BlockPos) -> &'static BlockState {
        BlockState::from_id(self.read(position))
    }

    fn get_block_state_id(&self, position: &BlockPos) -> BlockStateId {
        self.read(position)
    }

    fn get_block_and_state(&self, position: &BlockPos) -> (&'static Block, &'static BlockState) {
        BlockState::from_id_with_block(self.read(position))
    }
}

impl GenerationCache for WorldGenerationCache {
    fn get_center_chunk_mut(&mut self) -> &mut ProtoChunk {
        &mut self.center
    }

    fn get_sky_light_level(&self, pos: &BlockPos) -> u8 {
        self.world.get_sky_light_level(pos)
    }

    fn get_block_light_level(&self, pos: &BlockPos) -> u8 {
        self.world.get_block_light_level(pos).unwrap_or(0)
    }

    fn get_center_chunk(&self) -> &ProtoChunk {
        &self.center
    }

    fn get_chunk_mut(&mut self, _chunk_x: i32, _chunk_z: i32) -> Option<&mut ProtoChunk> {
        None
    }

    fn get_chunk(&self, _chunk_x: i32, _chunk_z: i32) -> Option<&ProtoChunk> {
        None
    }

    fn try_get_proto_chunk(&self, _chunk_x: i32, _chunk_z: i32) -> Option<&ProtoChunk> {
        None
    }

    fn get_block_state(&self, pos: &Vector3<i32>) -> BlockStateId {
        self.read(&BlockPos(*pos))
    }

    fn get_fluid_and_fluid_state(&self, position: &Vector3<i32>) -> (&'static Fluid, FluidState) {
        Fluid::fluid_state_of(self.read(&BlockPos(*position)))
    }

    fn set_block_state_in_chunk(&mut self, pos: &Vector3<i32>, block_state: &BlockState) {
        let position = BlockPos(*pos);
        self.overlay.insert(position, block_state.id);
        self.pending.push((position, block_state.id));
    }

    /// Vanilla `Level.setBlock` in a live world has no `postProcess` mark: only
    /// `WorldGenRegion.setBlock` makes one.
    fn set_block_state(&mut self, pos: &Vector3<i32>, block_state: &BlockState) {
        self.set_block_state_in_chunk(pos, block_state);
    }

    fn add_block_entity(&mut self, pos: &Vector3<i32>, mut nbt: NbtCompound) {
        nbt.put_int("x", pos.x);
        nbt.put_int("y", pos.y);
        nbt.put_int("z", pos.z);
        self.block_entities.push(nbt);
    }

    fn add_entity(&mut self, _pos: &Vector3<i32>, nbt: NbtCompound) {
        self.entities.push(nbt);
    }

    fn schedule_block_tick(&mut self, pos: &Vector3<i32>, block: &'static Block, delay: u8) {
        self.block_ticks.push((BlockPos(*pos), block, delay));
    }

    fn schedule_fluid_tick(&mut self, pos: &Vector3<i32>, fluid: &'static Fluid, delay: u8) {
        self.fluid_ticks.push((BlockPos(*pos), fluid, delay));
    }

    fn mark_pos_for_post_processing(&mut self, pos: &Vector3<i32>) {
        let pos = BlockPos(*pos);
        if self.marked.insert(pos) {
            self.post_processing.push(pos);
        }
    }

    fn has_scheduled_block_tick(&self, pos: &Vector3<i32>, block: &'static Block) -> bool {
        let pos = BlockPos(*pos);
        self.block_ticks
            .iter()
            .any(|(tick_pos, tick_block, _)| *tick_pos == pos && *tick_block == block)
            || self.world.is_block_tick_scheduled(&pos, block)
    }

    fn top_motion_blocking_block_height_exclusive(&self, x: i32, z: i32) -> i32 {
        self.heightmap(ChunkHeightmapType::MotionBlocking, x, z)
    }

    fn top_motion_blocking_block_no_leaves_height_exclusive(&self, x: i32, z: i32) -> i32 {
        self.heightmap(ChunkHeightmapType::MotionBlockingNoLeaves, x, z)
    }

    fn get_top_y(&self, heightmap: &HeightMap, x: i32, z: i32) -> i32 {
        match heightmap {
            HeightMap::WorldSurfaceWg
            | HeightMap::WorldSurface
            | HeightMap::OceanFloorWg
            | HeightMap::OceanFloor => self.top_block_height_exclusive(x, z),
            HeightMap::MotionBlocking => self.top_motion_blocking_block_height_exclusive(x, z),
            HeightMap::MotionBlockingNoLeaves => {
                self.top_motion_blocking_block_no_leaves_height_exclusive(x, z)
            }
        }
    }

    fn top_block_height_exclusive(&self, x: i32, z: i32) -> i32 {
        self.heightmap(ChunkHeightmapType::WorldSurface, x, z)
    }

    fn ocean_floor_height_exclusive(&self, x: i32, z: i32) -> i32 {
        self.heightmap(ChunkHeightmapType::WorldSurface, x, z)
    }

    fn is_air(&self, local_pos: &Vector3<i32>) -> bool {
        BlockState::from_id(self.read(&BlockPos(*local_pos))).is_air()
    }

    fn get_biome_for_terrain_gen(&self, x: i32, y: i32, z: i32) -> &'static Biome {
        self.world.get_biome(&BlockPos::new(x, y, z))
    }

    fn get_blending_data(&self, _chunk_x: i32, _chunk_z: i32) -> Option<&BlendingData> {
        None
    }
}

#[cfg(test)]
mod tests {
    use pumpkin_util::math::{position::BlockPos, vector3::Vector3};
    use pumpkin_world::generation::proto_chunk::GenerationCache;

    use super::WorldGenerationCache;

    #[tokio::test]
    async fn a_position_is_marked_once_in_mark_order() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = crate::entity::ai::test_support::world(&folder);
        let mut cache = WorldGenerationCache::new(world.clone(), &BlockPos::new(0, 64, 0));
        for pos in [
            Vector3::new(1, 64, 1),
            Vector3::new(0, 64, 0),
            Vector3::new(1, 64, 1),
        ] {
            cache.mark_pos_for_post_processing(&pos);
        }
        let marks = cache.post_processing.clone();
        world.level.shutdown().await;
        assert_eq!(marks, [BlockPos::new(1, 64, 1), BlockPos::new(0, 64, 0)]);
        Ok(())
    }
}
