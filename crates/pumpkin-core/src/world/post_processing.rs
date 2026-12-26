//! Vanilla `LevelChunk.postProcessGeneration`: the updates that world generation marked in a
//! chunk run when the chunk starts to tick.

use std::sync::Arc;

use pumpkin_data::{Block, fluid::Fluid};
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
use pumpkin_world::{
    chunk::{io::Dirtiable, post_processing::PostProcessing},
    world::BlockFlags,
};
use rustc_hash::{FxHashMap, FxHashSet};

use super::World;
use crate::block::OnScheduledTickArgs;

/// The marks of a chunk that does not tick yet.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum PendingMarks {
    /// An `update_active_chunks` runs them.
    Running,
    /// They wait for a neighbour chunk to load.
    Waiting,
}

/// The chunk and its eight neighbours.
fn square(center: Vector2<i32>) -> impl Iterator<Item = Vector2<i32>> {
    (-1..=1).flat_map(move |dx| (-1..=1).map(move |dz| center.add_raw(dx, dz)))
}

impl World {
    /// Runs the post-processing marks of a chunk that became block ticking, and clears them.
    /// Returns whether the chunk has no more marks, so it can tick.
    ///
    /// Vanilla runs them before the chunk goes to the clients. Here the chunk can be on a
    /// client already, so a changed block is sent to the clients.
    ///
    /// Vanilla `ChunkMap.prepareTickingChunk` runs them when the neighbours are loaded. A chunk
    /// with a neighbour that is not loaded keeps its marks and waits in
    /// `pending_post_processing`.
    pub(super) fn post_process_generation(self: &Arc<Self>, chunk_pos: Vector2<i32>) -> bool {
        // Vanilla unloads chunks only between ticks, so the neighbours stay until the marks ran.
        // The scheduler takes this lock before the chunk map. So no guard of the map and no lock
        // of `update_active_chunks` may be held here.
        let _unloads = self.level.hold_unloads();
        let Some(has_marks) = self.level.read_chunk_sync(&chunk_pos, |chunk| {
            !chunk
                .post_processing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner)
                .is_empty()
        }) else {
            return false;
        };
        if has_marks {
            if !self.neighbours_loaded_or_wait(chunk_pos) {
                return false;
            }
            self.run_marks(chunk_pos);
        }
        self.lock_pending_post_processing().remove(&chunk_pos);
        true
    }

    /// Whether the neighbours of the chunk are loaded. If not, the chunk waits for them.
    fn neighbours_loaded_or_wait(&self, chunk_pos: Vector2<i32>) -> bool {
        // The lock covers the check and the change to `Waiting`: a neighbour that loads after the
        // check is in a later pass of `update_active_chunks`, and that pass sees `Waiting`.
        let mut pending = self.lock_pending_post_processing();
        #[cfg(test)]
        tests::NEIGHBOUR_CHECKS.set(tests::NEIGHBOUR_CHECKS.get() + 1);
        let loaded = square(chunk_pos).all(|pos| self.level.is_chunk_loaded(&pos));
        // A chunk without an entry stopped ticking. It runs its marks when it ticks again.
        if !loaded && let Some(state) = pending.get_mut(&chunk_pos) {
            *state = PendingMarks::Waiting;
        }
        loaded
    }

    fn run_marks(self: &Arc<Self>, chunk_pos: Vector2<i32>) {
        let min_section_y = self.dimension.min_y >> 4;
        let positions: Vec<BlockPos> = self
            .level
            .read_chunk_sync(&chunk_pos, |chunk| {
                chunk
                    .post_processing
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .positions(chunk_pos.x, chunk_pos.y, min_section_y)
                    .collect()
            })
            .unwrap_or_default();
        self.run_post_processing(&positions);
        // Vanilla clears the marks after the run, so a save during the run keeps them.
        self.level.read_chunk_sync(&chunk_pos, |chunk| {
            *chunk
                .post_processing
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner) = PostProcessing::default();
            chunk.mark_dirty(true);
        });
    }

    pub(super) fn lock_pending_post_processing(
        &self,
    ) -> std::sync::MutexGuard<'_, FxHashMap<Vector2<i32>, PendingMarks>> {
        self.pending_post_processing
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
    }

    /// Follows a change of the ticking chunks: the chunks of `started` do not tick until
    /// [`Self::post_process_generation`] ran for them, and a chunk that is not in `ticking` keeps
    /// its marks for the next time it ticks. Returns the waiting chunks to try again, those next
    /// to a chunk of `loaded`. The caller holds the tracker lock.
    pub(super) fn update_pending_post_processing(
        &self,
        ticking: &FxHashSet<Vector2<i32>>,
        started: &[Vector2<i32>],
        loaded: &FxHashSet<Vector2<i32>>,
    ) -> Vec<Vector2<i32>> {
        let mut pending = self.lock_pending_post_processing();
        pending.retain(|pos, _| ticking.contains(pos));
        pending.extend(started.iter().map(|&pos| (pos, PendingMarks::Running)));
        let mut retried = Vec::new();
        for (&pos, state) in pending.iter_mut() {
            if *state == PendingMarks::Waiting && square(pos).any(|near| loaded.contains(&near)) {
                *state = PendingMarks::Running;
                retried.push(pos);
            }
        }
        retried
    }

    /// Vanilla `Block.updateFromNeighbourShapes`, then `Level.setBlock` when the state changed.
    pub(super) fn apply_neighbour_shapes(self: &Arc<Self>, pos: &BlockPos, flags: BlockFlags) {
        let state_id = self.get_block_state_id(pos);
        let new_state_id = self.update_from_neighbor_shapes(state_id, pos);
        if new_state_id != state_id {
            self.set_block_state(pos, new_state_id, flags);
        }
    }

    /// The loop body of vanilla `postProcessGeneration` for each marked position: the fluid
    /// tick, then the `LiquidBlock` tick or `Block.updateFromNeighbourShapes`.
    fn run_post_processing(self: &Arc<Self>, positions: &[BlockPos]) {
        // Vanilla flag 276 has no neighbour update and keeps the shape. The client update is
        // there because the client can have the chunk already.
        let flags = BlockFlags::NOTIFY_LISTENERS
            | BlockFlags::UPDATE_KNOWN_SHAPE
            | BlockFlags::SKIP_BLOCK_ENTITY_REPLACED_CALLBACK;
        for pos in positions {
            let state_id = self.get_block_state_id(pos);
            let fluid = Fluid::of_block_state(state_id);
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
                        state_id,
                        position: pos,
                    });
                }
            } else {
                self.apply_neighbour_shapes(pos, flags);
            }
        }
        #[cfg(test)]
        if let Some(check) = tests::AFTER_THE_MARKS.take() {
            check(self);
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{
        cell::{Cell, RefCell},
        sync::Arc,
    };

    use pumpkin_data::{
        Block, BlockStateId,
        block_properties::{
            HorizontalFacing, OakFenceLikeProperties, PointedDripstoneLikeProperties,
            RedstoneOreLikeProperties, SpeleothemThickness, StairsShape,
            WhiteWoolStairsLikeProperties,
        },
        item::Item,
        item_stack::ItemStack,
    };
    use pumpkin_inventory::Inventory;
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_util::math::{position::BlockPos, vector2::Vector2};
    use pumpkin_world::{
        chunk::{ChunkData, post_processing::PostProcessing},
        tick::{ScheduledTick, TickPriority},
        world::BlockFlags,
    };

    use crate::{
        block::entities::{BlockEntity, chest::ChestBlockEntity},
        entity::ai::test_support::{load_entities, world},
        world::World,
    };

    type MarksCheck = Box<dyn FnOnce(&Arc<World>)>;

    thread_local! {
        /// How often this thread looked for the neighbours of a chunk with marks.
        pub(super) static NEIGHBOUR_CHECKS: Cell<usize> = const { Cell::new(0) };
        /// Runs once after the marks of a chunk ran and before they are cleared.
        pub(super) static AFTER_THE_MARKS: RefCell<Option<MarksCheck>> =
            const { RefCell::new(None) };
    }

    const CENTER: Vector2<i32> = Vector2::new(0, 0);
    const EAST: Vector2<i32> = Vector2::new(1, 0);
    const FENCE: BlockPos = BlockPos::new(2, 64, 2);
    const LAMP: BlockPos = BlockPos::new(6, 64, 6);
    const CHEST: BlockPos = BlockPos::new(8, 64, 8);
    /// The delay that the saved tick of the lamp has left.
    const LAMP_DELAY: i32 = 3;

    fn lit_lamp() -> BlockStateId {
        RedstoneOreLikeProperties { lit: true }.to_state_id(&Block::REDSTONE_LAMP)
    }

    /// The saved form of a chest with five diamonds.
    fn chest_nbt(pos: BlockPos) -> NbtCompound {
        let chest = ChestBlockEntity::new(pos);
        chest.set_stack(0, ItemStack::new(5, &Item::DIAMOND));
        let mut nbt = NbtCompound::new();
        chest.write_internal(&mut nbt);
        nbt
    }

    /// The chunk after a save and a load.
    fn reload(chunk: &ChunkData) -> Result<Arc<ChunkData>, Box<dyn std::error::Error>> {
        let bytes = chunk.internal_to_bytes().map_err(|e| format!("{e:?}"))?;
        Ok(Arc::new(ChunkData::internal_from_bytes(
            &bytes,
            Vector2::new(chunk.x, chunk.z),
        )?))
    }

    /// A saved chunk with a marked fence beside stone, a lit lamp whose tick has a delay left,
    /// and a chest with five diamonds.
    fn marked_chunk() -> Result<Arc<ChunkData>, Box<dyn std::error::Error>> {
        let mut chunk = ChunkData::empty(CENTER.x, CENTER.y);
        let put = |pos: BlockPos, state, mark| {
            place(&chunk, pos.0.x, pos.0.y, pos.0.z, state, mark);
        };
        put(FENCE, Block::OAK_FENCE.default_state.id, true);
        put(FENCE.east(), Block::STONE.default_state.id, false);
        put(LAMP, lit_lamp(), false);
        put(CHEST, Block::CHEST.default_state.id, false);
        chunk
            .pending_block_entities
            .lock()
            .unwrap()
            .insert(CHEST, chest_nbt(CHEST));
        chunk.block_ticks = std::iter::once(ScheduledTick {
            delay: LAMP_DELAY,
            priority: TickPriority::Normal,
            position: LAMP,
            value: &Block::REDSTONE_LAMP,
        })
        .collect();
        reload(&chunk)
    }

    /// Forces the chunk of [`marked_chunk`] and loads all its neighbours except the east one, so
    /// its marks wait.
    fn waiting_world(folder: &tempfile::TempDir) -> Result<Arc<World>, Box<dyn std::error::Error>> {
        let world = world(folder);
        world.level.insert_loaded_chunk(CENTER, marked_chunk()?);
        for x in -1..=1 {
            for z in -1..=1 {
                let pos = Vector2::new(x, z);
                if pos != CENTER && pos != EAST {
                    world
                        .level
                        .insert_loaded_chunk(pos, ChunkData::empty_sync(x, z));
                }
            }
        }
        load_entities(&world, CENTER);
        world.set_chunk_forced_for_test(CENTER, true);
        world.update_active_chunks();
        Ok(world)
    }

    fn load_east(world: &Arc<World>) {
        world
            .level
            .insert_loaded_chunk(EAST, ChunkData::empty_sync(EAST.x, EAST.y));
    }

    fn step(world: &Arc<World>, ticks: i32) {
        for _ in 0..ticks {
            world.update_active_chunks();
            world.tick_chunks();
        }
    }

    fn marks_ran(world: &World) -> bool {
        OakFenceLikeProperties::from_state_id(world.get_block_state_id(&FENCE)).east
    }

    fn diamonds(world: &World, pos: &BlockPos) -> u8 {
        world
            .get_block_entity(pos)
            .and_then(BlockEntity::get_inventory)
            .map_or(0, |chest| chest.get_stack(0).item_count)
    }

    /// Steps the world until the lamp tick is due, and checks that it runs with its saved delay
    /// and only once.
    fn assert_the_lamp_ticks_once(world: &Arc<World>) {
        step(world, LAMP_DELAY - 1);
        assert_eq!(world.get_block_state_id(&LAMP), lit_lamp());
        step(world, 1);
        assert_eq!(
            world.get_block_state_id(&LAMP),
            Block::REDSTONE_LAMP.default_state.id,
            "the tick of the lamp is lost"
        );
        world.set_block_state(&LAMP, lit_lamp(), BlockFlags::empty());
        step(world, 2 * LAMP_DELAY);
        assert_eq!(
            world.get_block_state_id(&LAMP),
            lit_lamp(),
            "the tick of the lamp ran twice"
        );
    }

    #[tokio::test]
    async fn a_chunk_with_waiting_marks_does_not_tick() -> Result<(), Box<dyn std::error::Error>> {
        // Vanilla `ChunkMap.prepareTickingChunk` waits for the neighbours, then runs
        // `postProcessGeneration` (the marks, then the pending block entities), and only then
        // `startTickingChunk` starts the delays of the saved ticks.
        let folder = tempfile::tempdir()?;
        let world = waiting_world(&folder)?;

        step(&world, 2 * LAMP_DELAY);
        world.post_game_event(
            pumpkin_data::game_event::GameEvent::BlockChange,
            CHEST.to_f64(),
            &crate::world::game_event::GameEventContext::NONE,
        );
        let (entity_ticking, block_ticking) = world.activated_ticking_chunks();
        let selected = [&entity_ticking, &block_ticking].map(|set| set.contains(&CENTER));
        let waiting = (
            marks_ran(&world),
            world.get_block_state_id(&LAMP),
            world.get_live_block_entity(&CHEST).is_some(),
            selected,
        );

        load_east(&world);
        world.update_active_chunks();
        assert_eq!(waiting, (false, lit_lamp(), false, [false; 2]));
        assert!(marks_ran(&world));
        assert!(world.get_live_block_entity(&CHEST).is_some());
        assert_the_lamp_ticks_once(&world);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_live_block_entity_of_a_waiting_chunk_ticks() -> Result<(), Box<dyn std::error::Error>>
    {
        // Vanilla `LevelChunk.isTicking` reads only the level of the chunk
        // (`ChunkLevel.fullStatus`). A block entity that something made live
        // (`promotePendingBlockEntity`) ticks also before `postProcessGeneration`.
        let folder = tempfile::tempdir()?;
        let world = waiting_world(&folder)?;
        let block_ticking = world.block_ticking_chunks.read().unwrap().clone();
        assert!(world.block_entities_to_tick(&block_ticking).is_empty());
        assert_eq!(diamonds(&world, &CHEST), 5);
        assert_eq!(world.block_entities_to_tick(&block_ticking).len(), 1);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_waiting_chunk_is_no_spawning_chunk() -> Result<(), Box<dyn std::error::Error>> {
        // Vanilla `ChunkMap.collectSpawningChunks` takes the chunks with a ticking chunk
        // (`ChunkHolder.getTickingChunk`), the result of `prepareTickingChunk`.
        use crate::entity::{EntityBase, ai::test_support};

        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&pumpkin_data::dimension::Dimension::OVERWORLD);
        let (player, _peer) = test_support::java_sound_recipient(&server, &world, "Spawner")?;
        player.get_entity().set_pos(CHEST.to_f64());
        world.level.insert_loaded_chunk(CENTER, marked_chunk()?);
        world.set_chunk_forced_for_test(CENTER, true);
        world.update_active_chunks();
        let spawning = |world: &World| {
            world
                .collect_spawning_chunks()
                .iter()
                .any(|(pos, ..)| *pos == CENTER)
        };
        let while_waiting = spawning(&world);
        for x in -1..=1 {
            for z in -1..=1 {
                if (x, z) != (0, 0) {
                    let neighbour = ChunkData::empty_sync(x, z);
                    world
                        .level
                        .insert_loaded_chunk(Vector2::new(x, z), neighbour);
                }
            }
        }
        world.update_active_chunks();
        let after = spawning(&world);
        server.shutdown().await;
        assert_eq!((while_waiting, after), (false, true));
        Ok(())
    }

    #[tokio::test]
    async fn a_chunk_that_leaves_and_returns_while_it_waits_ticks_once()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = waiting_world(&folder)?;
        step(&world, 2);
        // A player empties the chest while the chunk waits.
        let chest = world.get_block_entity(&CHEST).ok_or("no chest")?;
        let inventory = chest.clone().get_inventory().ok_or("no inventory")?;
        inventory.set_stack(0, ItemStack::EMPTY.clone());

        world.set_chunk_forced_for_test(CENTER, false);
        step(&world, 2);
        load_east(&world);
        step(&world, 2);
        assert!(
            !marks_ran(&world),
            "the marks ran in a chunk that does not tick"
        );
        assert!(world.pending_post_processing.lock().unwrap().is_empty());

        world.set_chunk_forced_for_test(CENTER, true);
        world.update_active_chunks();
        assert!(marks_ran(&world));
        assert!(
            world
                .get_live_block_entity(&CHEST)
                .is_some_and(|live| Arc::ptr_eq(&live, &chest)),
            "the chest was made a second time"
        );
        assert_eq!(diamonds(&world, &CHEST), 0);
        assert_the_lamp_ticks_once(&world);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_chunk_that_saves_and_unloads_while_it_waits_ticks_once()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = waiting_world(&folder)?;
        step(&world, 2);
        let inventory = world
            .get_block_entity(&CHEST)
            .and_then(BlockEntity::get_inventory)
            .ok_or("no inventory")?;
        inventory.set_stack(0, ItemStack::new(2, &Item::DIAMOND));

        let (_, chunk) = world
            .level
            .loaded_chunks
            .remove(&CENTER)
            .ok_or("no chunk")?;
        let _ = world.sync_block_entities_to_chunk(&chunk, true);
        step(&world, 1);
        assert!(!chunk.post_processing.lock().unwrap().is_empty());
        world.level.insert_loaded_chunk(CENTER, reload(&chunk)?);
        step(&world, 2);
        assert!(!marks_ran(&world));
        assert!(world.get_live_block_entity(&CHEST).is_none());

        load_east(&world);
        world.update_active_chunks();
        assert!(marks_ran(&world));
        assert_eq!(diamonds(&world, &CHEST), 2);
        assert_the_lamp_ticks_once(&world);
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn a_waiting_chunk_looks_for_its_neighbours_only_when_one_loads()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let world = waiting_world(&folder)?;
        let checks = |world: &Arc<World>| {
            NEIGHBOUR_CHECKS.set(0);
            for _ in 0..3 {
                world.update_active_chunks();
            }
            NEIGHBOUR_CHECKS.get()
        };
        let quiet = checks(&world);
        world
            .level
            .insert_loaded_chunk(Vector2::new(2, 0), ChunkData::empty_sync(2, 0));
        let far = checks(&world);
        // A block entity that is stored in the waiting chunk waits with the others.
        let second = CHEST.south();
        world
            .level
            .set_block_state(&second, Block::CHEST.default_state.id);
        world.add_block_entity_nbt(second, &chest_nbt(second));
        let stored = checks(&world);
        let live = world.get_live_block_entity(&second).is_some();
        load_east(&world);
        let near = checks(&world);

        assert_eq!((quiet, far, stored, near), (0, 0, 0, 1));
        assert!(!live);
        assert!(marks_ran(&world));
        assert!(world.get_live_block_entity(&second).is_some());
        world.level.shutdown().await;
        Ok(())
    }

    #[tokio::test]
    async fn the_marks_stay_in_the_chunk_until_they_ran() -> Result<(), Box<dyn std::error::Error>>
    {
        // Vanilla `postProcessGeneration` clears a section after its loop, so a save that comes
        // during the run writes the marks.
        let folder = tempfile::tempdir()?;
        let world = waiting_world(&folder)?;
        let chunk = world
            .level
            .read_chunk_sync(&CENTER, Arc::clone)
            .ok_or("no chunk")?;
        let marked = {
            let chunk = chunk.clone();
            move || !chunk.post_processing.lock().unwrap().is_empty()
        };
        let during = std::rc::Rc::new(Cell::new(None));
        let (seen, marked_during) = (during.clone(), marked.clone());
        AFTER_THE_MARKS.set(Some(Box::new(move |world| {
            seen.set(Some((marks_ran(world), marked_during())));
        })));
        load_east(&world);
        world.update_active_chunks();
        assert_eq!(during.get(), Some((true, true)));
        assert!(!marked());
        world.level.shutdown().await;
        Ok(())
    }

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
        let bytes = center.internal_to_bytes().unwrap();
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
        world.set_chunk_forced_for_test(Vector2::new(0, 0), true);

        // The east chunk is not loaded: the marks wait.
        world.update_active_chunks();
        assert_eq!(world.get_block_state_id(&BlockPos::new(2, 64, 2)), fence);

        let east = ChunkData::empty(1, 0);
        place(&east, 16, 64, 0, stone, false);
        world
            .level
            .insert_loaded_chunk(EAST, std::sync::Arc::new(east));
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

    #[tokio::test]
    async fn a_marked_water_source_on_soul_sand_becomes_a_bubble_column()
    -> Result<(), Box<dyn std::error::Error>> {
        // Vanilla `postProcessGeneration` runs `LiquidBlock.tick` for a liquid block, and it
        // calls `BubbleColumnBlock.updateColumn` for a water source.
        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let center = ChunkData::empty(0, 0);
        place(&center, 4, 63, 4, Block::SOUL_SAND.default_state.id, false);
        place(&center, 4, 64, 4, Block::WATER.default_state.id, true);
        world
            .level
            .loaded_chunks
            .insert(Vector2::new(0, 0), std::sync::Arc::new(center));
        for (x, z) in [
            (-1, -1),
            (-1, 0),
            (-1, 1),
            (0, -1),
            (0, 1),
            (1, -1),
            (1, 0),
            (1, 1),
        ] {
            world
                .level
                .loaded_chunks
                .insert(Vector2::new(x, z), ChunkData::empty_sync(x, z));
        }
        world.set_chunk_forced_for_test(Vector2::new(0, 0), true);
        world.update_active_chunks();
        let block = world.get_block(&BlockPos::new(4, 64, 4));
        world.level.shutdown().await;
        assert_eq!(block.id, Block::BUBBLE_COLUMN.id);
        Ok(())
    }

    #[tokio::test]
    async fn saved_sculk_veins_flow_and_lose_the_faces_without_support()
    -> Result<(), Box<dyn std::error::Error>> {
        // Vanilla `postProcessGeneration` ticks the water of a waterlogged vein, then
        // `MultifaceBlock.updateShape` removes each face without support. A vein without a face
        // is air. The marks come from the custom data key of an old save.
        use pumpkin_data::block_properties::{GlowLichenLikeProperties, WaterLikeProperties};
        use pumpkin_nbt::tag::NbtTag;

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let center = ChunkData::empty(0, 0);
        let stone = Block::STONE.default_state.id;
        let vein = |north, down, waterlogged| {
            let mut properties = GlowLichenLikeProperties::default(&Block::SCULK_VEIN);
            properties.north = north;
            properties.down = down;
            properties.waterlogged = waterlogged;
            properties.to_state_id(&Block::SCULK_VEIN)
        };
        let half = BlockPos::new(4, 64, 4);
        let lost = BlockPos::new(8, 64, 8);
        let wet = BlockPos::new(12, 64, 12);
        let wet_lost = BlockPos::new(2, 80, 2);
        for (pos, state) in [
            (half, vein(true, true, false)),
            (half.down(), stone),
            (lost, vein(true, false, false)),
            (wet, vein(true, false, true)),
            (wet.north(), stone),
            (wet_lost, vein(true, false, true)),
        ] {
            place(&center, pos.0.x, pos.0.y, pos.0.z, state, false);
        }
        center.custom_data.lock().unwrap().put(
            "pumpkin:sculk_vein_postprocessing",
            NbtTag::LongArray(
                [half, lost, wet, wet_lost]
                    .map(|pos| pos.as_long())
                    .to_vec(),
            ),
        );
        let bytes = center.internal_to_bytes().unwrap();
        let loaded = ChunkData::internal_from_bytes(&bytes, Vector2::new(0, 0))?;
        run_marks_of(&world, Vector2::new(0, 0), std::sync::Arc::new(loaded));

        let states = [half, lost, wet, wet_lost, wet.down(), wet_lost.down()]
            .map(|pos| world.get_block_state_id(&pos));
        world.level.shutdown().await;
        let air = Block::AIR.default_state.id;
        let falling = WaterLikeProperties { level: 8 }.to_state_id(&Block::WATER);
        assert_eq!(
            states,
            [
                vein(false, true, false),
                air,
                vein(true, false, true),
                air,
                falling,
                falling
            ]
        );
        Ok(())
    }

    /// The world of the oracle captures: air from y 60 to 72, stone elsewhere.
    fn cave_state(y: i32) -> BlockStateId {
        if (60..=72).contains(&y) {
            Block::AIR.default_state.id
        } else {
            Block::STONE.default_state.id
        }
    }

    /// The blocks of an oracle capture of `pumpkin-world`: `(x, y, z, state)` per line after the
    /// header.
    fn oracle_blocks(data: &str) -> Vec<(i32, i32, i32, u16)> {
        data.lines()
            .skip(1)
            .map(|line| {
                let tuple = line.split("//").next().unwrap().trim();
                let tuple = tuple
                    .trim_end_matches(',')
                    .trim_matches(|c| c == '(' || c == ')');
                let values: Vec<i32> = tuple
                    .split(',')
                    .map(|value| value.trim().parse().unwrap())
                    .collect();
                (values[0], values[1], values[2], values[3] as u16)
            })
            .collect()
    }

    /// A chunk of the oracle world.
    fn cave_chunk(x: i32, z: i32) -> ChunkData {
        let chunk = ChunkData::empty(x, z);
        for y in -64..320 {
            let state = cave_state(y);
            if state != Block::AIR.default_state.id {
                for local_x in 0..16 {
                    for local_z in 0..16 {
                        chunk.set_block_absolute_y(local_x, y, local_z, state);
                    }
                }
            }
        }
        chunk
    }

    /// Places the sulfur spring of `seed` in a proto chunk of the oracle world at chunk (0, 0),
    /// and returns the full chunk.
    fn sulfur_spring_chunk(
        world: &std::sync::Arc<crate::world::World>,
        seed: u64,
    ) -> Result<std::sync::Arc<ChunkData>, Box<dyn std::error::Error>> {
        use pumpkin_data::{
            configured_feature::ConfiguredFeature as Feature, placed_feature::PlacedFeature,
        };
        use pumpkin_util::random::{RandomGenerator, xoroshiro128::Xoroshiro};
        use pumpkin_world::{
            ProtoChunk, generation::feature::configured_features::CONFIGURED_FEATURES,
        };

        let portal = crate::world::WorldPortal(world.clone());
        let mut proto = ProtoChunk::new(0, 0, &world.level.world_gen.load());
        for y in -64..320 {
            let state = cave_state(y).to_state();
            if !state.is_air() {
                for x in 0..16 {
                    for z in 0..16 {
                        proto.set_block_state(x, y, z, state);
                    }
                }
            }
        }
        let mut random = RandomGenerator::Xoroshiro(Xoroshiro::from_seed(seed));
        assert!(CONFIGURED_FEATURES[&Feature::SulfurSpring].generate(
            &mut proto,
            &portal,
            -64,
            384,
            PlacedFeature::DesertWell,
            &mut random,
            BlockPos::new(8, 60, 8),
        ));
        full_chunk(proto)
    }

    /// The full chunk of a proto chunk, with its marks.
    fn full_chunk(
        proto: pumpkin_world::ProtoChunk,
    ) -> Result<std::sync::Arc<ChunkData>, Box<dyn std::error::Error>> {
        use pumpkin_config::lighting::LightingEngineConfig;
        use pumpkin_data::dimension::Dimension;
        use pumpkin_world::chunk_system::chunk_state::Chunk;

        let mut chunk = Chunk::Proto(Box::new(proto));
        chunk.upgrade_to_level_chunk(&Dimension::OVERWORLD, &LightingEngineConfig::default());
        match chunk {
            Chunk::Level(chunk) => Ok(chunk),
            Chunk::Proto(_) => Err("the upgrade gave a proto chunk".into()),
        }
    }

    /// Loads `center` at `pos` with empty neighbours, and runs its marks.
    fn run_marks_of(
        world: &std::sync::Arc<crate::world::World>,
        pos: Vector2<i32>,
        center: std::sync::Arc<ChunkData>,
    ) {
        world.level.loaded_chunks.insert(pos, center);
        for dx in -1..=1 {
            for dz in -1..=1 {
                if (dx, dz) != (0, 0) {
                    let (x, z) = (pos.x + dx, pos.y + dz);
                    world
                        .level
                        .loaded_chunks
                        .insert(Vector2::new(x, z), ChunkData::empty_sync(x, z));
                }
            }
        }
        world.set_chunk_forced_for_test(pos, true);
        world.update_active_chunks();
    }

    #[tokio::test]
    async fn generated_soul_sand_magma_and_mushrooms_run_their_marks()
    -> Result<(), Box<dyn std::error::Error>> {
        // Vanilla `WorldGenRegion.setBlock` marks the `postProcess` position of the block
        // (`Blocks.postProcessSelf` and `Blocks.postProcessAbove`). The full chunk then ticks
        // the water above soul sand and magma into a bubble column, and updates the shape of a
        // mushroom that cannot survive to air.
        use pumpkin_data::block_properties::BubbleColumnLikeProperties;
        use pumpkin_util::math::vector3::Vector3;
        use pumpkin_world::{ProtoChunk, generation::proto_chunk::GenerationCache};

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let mut proto = ProtoChunk::new(0, 0, &world.level.world_gen.load());
        for x in [4, 6, 8] {
            for y in 64..=66 {
                proto.set_block_state(x, y, x, Block::WATER.default_state);
            }
        }
        GenerationCache::set_block_state(
            &mut proto,
            &Vector3::new(4, 63, 4),
            Block::SOUL_SAND.default_state,
        );
        GenerationCache::set_block_state(
            &mut proto,
            &Vector3::new(6, 63, 6),
            Block::MAGMA_BLOCK.default_state,
        );
        // Magma of an ore feature: vanilla `BulkSectionAccess` makes no mark.
        GenerationCache::set_block_state_in_chunk(
            &mut proto,
            &Vector3::new(8, 63, 8),
            Block::MAGMA_BLOCK.default_state,
        );
        GenerationCache::set_block_state(
            &mut proto,
            &Vector3::new(10, 70, 10),
            Block::BROWN_MUSHROOM.default_state,
        );
        run_marks_of(&world, Vector2::new(0, 0), full_chunk(proto)?);

        let column = |x| world.get_block_state_id(&BlockPos::new(x, 64, x));
        let soul_sand_column = column(4);
        let magma_column = column(6);
        let ore_magma_water = column(8);
        let mushroom = world.get_block_state_id(&BlockPos::new(10, 70, 10));
        world.level.shutdown().await;
        assert_eq!(soul_sand_column.to_block_id(), Block::BUBBLE_COLUMN.id);
        assert!(!BubbleColumnLikeProperties::from_state_id(soul_sand_column).drag);
        assert_eq!(magma_column.to_block_id(), Block::BUBBLE_COLUMN.id);
        assert!(BubbleColumnLikeProperties::from_state_id(magma_column).drag);
        assert_eq!(ore_magma_water, Block::WATER.default_state.id);
        assert_eq!(mushroom, Block::AIR.default_state.id);
        Ok(())
    }

    #[tokio::test]
    async fn the_sulfur_spring_matches_vanilla_after_the_post_processing()
    -> Result<(), Box<dyn std::error::Error>> {
        // Vanilla updates the template blocks at placement. Here the feature places them in a
        // proto chunk, the full chunk runs the marks, and the result is the vanilla capture of
        // `pumpkin-world` (the `sulfur_spring_matches_vanilla` oracle), with the block states.
        for (seed, data) in [
            (
                1,
                include_str!(
                    "../../../pumpkin-world/src/generation/feature/testdata/sulfur_spring_seed_1.txt"
                ),
            ),
            (
                5,
                include_str!(
                    "../../../pumpkin-world/src/generation/feature/testdata/sulfur_spring_seed_5.txt"
                ),
            ),
        ] {
            let folder = tempfile::tempdir()?;
            let world = world(&folder);
            let center = sulfur_spring_chunk(&world, seed)?;
            world.level.loaded_chunks.insert(Vector2::new(0, 0), center);
            for (x, z) in [
                (-1, -1),
                (-1, 0),
                (-1, 1),
                (0, -1),
                (0, 1),
                (1, -1),
                (1, 0),
                (1, 1),
            ] {
                world
                    .level
                    .loaded_chunks
                    .insert(Vector2::new(x, z), std::sync::Arc::new(cave_chunk(x, z)));
            }
            world.set_chunk_forced_for_test(Vector2::new(0, 0), true);
            world.update_active_chunks();

            let mut blocks = Vec::new();
            for x in 0..16 {
                for y in -64..320 {
                    for z in 0..16 {
                        let state = world.get_block_state_id(&BlockPos::new(x, y, z));
                        if state != cave_state(y) {
                            blocks.push((x, y, z, state.as_u16()));
                        }
                    }
                }
            }
            world.level.shutdown().await;
            let expected = oracle_blocks(data);
            let extra: Vec<_> = blocks.iter().filter(|b| !expected.contains(b)).collect();
            let missing: Vec<_> = expected.iter().filter(|b| !blocks.contains(b)).collect();
            assert!(
                extra.is_empty() && missing.is_empty(),
                "seed {seed}: extra {extra:?}, missing {missing:?}"
            );
        }
        Ok(())
    }

    #[tokio::test]
    async fn marked_aquifer_fluid_flows_when_the_chunk_becomes_full()
    -> Result<(), Box<dyn std::error::Error>> {
        // Vanilla `NoiseBasedChunkGenerator.doFill` marks the water that
        // `Aquifer.shouldScheduleFluidUpdate` names, and `LevelChunk.postProcessGeneration` runs
        // its fluid tick: the fluid spreads. Without the marks no fluid of the chunk moves.
        use pumpkin_data::{dimension::Dimension, fluid::Fluid};
        use pumpkin_util::{math::vector3::Vector3, world_seed::Seed};
        use pumpkin_world::{
            ProtoChunk,
            generation::{generator::WorldGenerator, get_world_gen},
        };

        let world_gen = get_world_gen(
            Seed(0),
            Dimension::OVERWORLD,
            false,
            Vec::new(),
            String::new(),
        );
        let WorldGenerator::Noise(generator) = &*world_gen else {
            return Err("seed 0 has no noise generator".into());
        };
        let noise_chunk = |chunk_x: i32, chunk_z: i32| {
            let mut chunk = ProtoChunk::new(chunk_x, chunk_z, &world_gen);
            chunk.step_to_biomes(generator);
            chunk.set_structure_starts(generator);
            chunk.set_structure_references(generator);
            chunk.step_to_noise(generator);
            chunk
        };
        // A chunk with a marked water or lava source next to the air of the chunk and without
        // a fluid below. A source with a source below does not spread in Pumpkin: `try_flow` takes the
        // source below for a hole, where vanilla `FlowingFluid.spread` spreads to the sides.
        let has_flowing_mark = |chunk: &ProtoChunk| {
            let in_chunk = |n: &Vector3<i32>| n.x >> 4 == chunk.x && n.z >> 4 == chunk.z;
            chunk
                .post_processing
                .positions(chunk.x, chunk.z, -4)
                .any(|pos| {
                    let below = Vector3::new(pos.0.x, pos.0.y - 1, pos.0.z);
                    let state = chunk.get_block_state(&pos.0);
                    (state == Block::WATER.default_state.id
                        || state == Block::LAVA.default_state.id)
                        && Fluid::of_block_state(chunk.get_block_state(&below)).id
                            == Fluid::EMPTY.id
                        && [(0, -1, 0), (1, 0, 0), (-1, 0, 0), (0, 0, 1), (0, 0, -1)]
                            .into_iter()
                            .map(|(dx, dy, dz)| {
                                Vector3::new(pos.0.x + dx, pos.0.y + dy, pos.0.z + dz)
                            })
                            .any(|n| {
                                in_chunk(&n)
                                    && chunk.get_block_state(&n) == Block::AIR.default_state.id
                            })
                })
        };
        let chunk_pos = (-12..12)
            .flat_map(|x| (-12..12).map(move |z| Vector2::new(x, z)))
            .find(|pos| has_flowing_mark(&noise_chunk(pos.x, pos.y)))
            .ok_or("no marked water next to air")?;

        let mut flowing = Vec::new();
        for keep_marks in [true, false] {
            let mut chunk = noise_chunk(chunk_pos.x, chunk_pos.y);
            if !keep_marks {
                chunk.post_processing = PostProcessing::default();
            }
            let folder = tempfile::tempdir()?;
            let world = world(&folder);
            run_marks_of(&world, chunk_pos, full_chunk(chunk)?);
            let mut count = 0;
            for x in 0..16 {
                for z in 0..16 {
                    for y in -64..320 {
                        let pos = BlockPos::new((chunk_pos.x << 4) + x, y, (chunk_pos.y << 4) + z);
                        let state = world.get_block_state_id(&pos);
                        let fluid = Fluid::of_block_state(state);
                        if fluid.id != Fluid::EMPTY.id && !fluid.is_source(state) {
                            count += 1;
                        }
                    }
                }
            }
            world.level.shutdown().await;
            flowing.push(count);
        }
        assert!(flowing[0] > 0, "the marked fluid did not flow");
        assert_eq!(flowing[1], 0, "a fluid flowed without a mark");
        Ok(())
    }

    #[tokio::test]
    async fn an_igloo_connects_the_fences_beside_its_walls()
    -> Result<(), Box<dyn std::error::Error>> {
        // Vanilla `TemplateStructurePiece` places with `knownShape` false, so
        // `StructureTemplate.placeInWorld` runs `updateShapeAtEdge`: a fence of the terrain next
        // to a snow wall of the igloo connects to it (`FenceBlock.connectsTo`).
        use pumpkin_util::{
            math::{block_box::BlockBox, vector3::Vector3},
            random::{RandomGenerator, xoroshiro128::Xoroshiro},
        };
        use pumpkin_world::{
            ProtoChunk,
            generation::structure::{
                structures::{StructurePieceBase, igloo::IglooPiece},
                template::get_template,
            },
        };

        let folder = tempfile::tempdir()?;
        let world = world(&folder);
        let template = get_template("igloo/top").ok_or("no igloo template")?;
        let fence_x = template.size.x;
        let mut proto = ProtoChunk::new(0, 0, &world.level.world_gen.load());
        for x in 0..16 {
            for z in 0..16 {
                for y in -64..=63 {
                    proto.set_block_state(x, y, z, Block::STONE.default_state);
                }
                if x == fence_x {
                    for y in 64..=66 {
                        proto.set_block_state(x, y, z, Block::OAK_FENCE.default_state);
                    }
                }
            }
        }
        proto.prime_heightmaps();
        proto.snapshot_wg_heightmaps();
        let mut piece = IglooPiece::new(
            template,
            "igloo/top".to_string(),
            Vector3::new(0, 90, 0),
            pumpkin_data::Rotation::None,
            0,
        );
        let portal = crate::world::WorldPortal(world.clone());
        let mut random = RandomGenerator::Xoroshiro(Xoroshiro::from_seed(0));
        piece.place(
            &mut proto,
            &portal,
            &mut random,
            0,
            &BlockBox::new(0, -64, 0, 15, 319, 15),
        );
        run_marks_of(&world, Vector2::new(0, 0), full_chunk(proto)?);

        let mut snow_walls = 0;
        let mut wrong = Vec::new();
        for y in 64..=66 {
            for z in 0..16 {
                let fence = world.get_block_state_id(&BlockPos::new(fence_x, y, z));
                let west = world.get_block(&BlockPos::new(fence_x - 1, y, z));
                let connected = OakFenceLikeProperties::from_state_id(fence).west;
                if west.id == Block::SNOW_BLOCK.id {
                    snow_walls += 1;
                    if !connected {
                        wrong.push((y, z));
                    }
                } else if west.id == Block::AIR.id && connected {
                    wrong.push((y, z));
                }
            }
        }
        world.level.shutdown().await;
        assert!(snow_walls > 0, "no snow wall next to the fences");
        assert!(
            wrong.is_empty(),
            "fences with the wrong west side: {wrong:?}"
        );
        Ok(())
    }
}
