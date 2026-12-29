//! The replace rule of the fluid in the target position (vanilla `Fluid#canBeReplacedWith`).

use std::sync::{Arc, Mutex, Weak};

use arc_swap::ArcSwap;
use pumpkin_config::world::LevelConfig;
use pumpkin_data::{
    Block, BlockDirection, BlockStateId,
    dimension::Dimension,
    fluid::{Falling, FlowingFluidProperties, Fluid, Level as FluidLevel},
};
use pumpkin_util::{
    math::{position::BlockPos, vector2::Vector2},
    world_seed::Seed,
};
use pumpkin_world::{chunk::ChunkData, level::Level, world_info::LevelData};

use super::{FluidBehaviour, flowing_trait::FlowingFluid};
use crate::{
    block::{FluidMetadata, registry::default_registry},
    world::World,
};

const POS: BlockPos = BlockPos::new(8, 64, 8);

type Question = (
    Option<FlowingFluidProperties>,
    BlockPos,
    u16,
    BlockDirection,
);

/// A fluid with the lava block and none of the lava rules.
struct TestFluid {
    accepts: bool,
    asked: Arc<Mutex<Vec<Question>>>,
}

impl FluidMetadata for TestFluid {
    fn ids() -> Box<[u16]> {
        [Fluid::LAVA.id].into()
    }
}

impl FluidBehaviour for TestFluid {
    fn on_scheduled_tick(&self, world: &Arc<World>, fluid: &'static Fluid, pos: &BlockPos) {
        self.on_scheduled_tick_internal(world, fluid, pos);
    }

    fn can_be_replaced_with(
        &self,
        state: Option<FlowingFluidProperties>,
        _world: &Arc<World>,
        pos: &BlockPos,
        incoming: &'static Fluid,
        direction: BlockDirection,
    ) -> bool {
        self.asked
            .lock()
            .expect("the log")
            .push((state, *pos, incoming.id, direction));
        self.accepts
    }
}

impl FlowingFluid for TestFluid {
    fn fluid(&self) -> &'static Fluid {
        &Fluid::LAVA
    }

    fn can_convert_to_source(&self, _world: &Arc<World>) -> bool {
        false
    }
}

struct Pool {
    world: Arc<World>,
    _folder: tempfile::TempDir,
}

impl Pool {
    /// A stone floor with air above it, and `test_fluid` in the place of lava when it is there.
    fn new(test_fluid: Option<TestFluid>) -> Self {
        let folder = tempfile::tempdir().expect("a folder");
        let mut registry = default_registry();
        if let Some(fluid) = test_fluid {
            Arc::get_mut(&mut registry)
                .expect("a registry of its own")
                .register_fluid(fluid);
        }
        let world = Arc::new(World::load(
            Level::from_root_folder(
                &LevelConfig::default(),
                folder.path().to_path_buf(),
                0,
                Dimension::OVERWORLD.clone(),
            )
            .expect("open test level"),
            Arc::new(ArcSwap::from_pointee(LevelData::default(Seed(0)))),
            Dimension::OVERWORLD.clone(),
            registry,
            Weak::new(),
        ));
        for x in -1..=1 {
            for z in -1..=1 {
                world
                    .level
                    .loaded_chunks
                    .insert(Vector2::new(x, z), ChunkData::empty_sync(x, z));
            }
        }
        let pool = Self {
            world,
            _folder: folder,
        };
        for x in 0..16 {
            for z in 0..16 {
                pool.set(BlockPos::new(x, 62, z), Block::STONE.default_state.id);
            }
        }
        pool
    }

    /// Sets a block with no tick and no neighbor update.
    fn set(&self, pos: BlockPos, state: BlockStateId) {
        Level::set_block_state(&self.world.level, &pos, state);
    }

    fn at(&self, pos: BlockPos) -> BlockStateId {
        self.world.get_block_state_id(&pos)
    }

    fn tick(&self, fluid: &'static Fluid, pos: BlockPos) {
        self.world
            .block_registry
            .get_pumpkin_fluid(fluid.id)
            .expect("a registered fluid")
            .on_scheduled_tick(&self.world, fluid, &pos);
    }

    /// The horizontal neighbors of `pos` that hold `block`.
    fn sides_with(&self, pos: BlockPos, block: &Block) -> usize {
        BlockDirection::horizontal()
            .into_iter()
            .filter(|dir| self.at(pos.offset(dir.to_offset())).to_block_id() == block.id)
            .count()
    }
}

fn state(fluid: &Fluid, level: FluidLevel, falling: Falling) -> BlockStateId {
    FlowingFluidProperties { level, falling }.to_state_id(fluid)
}

const WATER: BlockStateId = Block::WATER.default_state.id;
const LAVA: BlockStateId = Block::LAVA.default_state.id;

fn test_fluid(accepts: bool) -> (TestFluid, Arc<Mutex<Vec<Question>>>) {
    let asked = Arc::default();
    let fluid = TestFluid {
        accepts,
        asked: Arc::clone(&asked),
    };
    (fluid, asked)
}

#[tokio::test]
async fn the_fluid_in_the_target_decides() {
    for accepts in [true, false] {
        let (fluid, asked) = test_fluid(accepts);
        let pool = Pool::new(Some(fluid));
        let below = POS.down();
        let shallow = FlowingFluidProperties {
            level: FluidLevel::L2,
            falling: Falling::False,
        };
        pool.set(POS, WATER);
        pool.set(below, shallow.to_state_id(&Fluid::LAVA));

        pool.tick(&Fluid::WATER, POS);

        assert_eq!(
            *asked.lock().expect("the log"),
            [(Some(shallow), below, Fluid::WATER.id, BlockDirection::Down)]
        );
        let block = if accepts { &Block::WATER } else { &Block::LAVA };
        assert_eq!(pool.at(below).to_block_id(), block.id);
        let sides = if accepts { 0 } else { 4 };
        assert_eq!(pool.sides_with(POS, &Block::WATER), sides);
        pool.world.level.shutdown().await;
    }
}

#[tokio::test]
async fn a_fluid_that_is_not_water_asks_the_water() {
    let (fluid, _) = test_fluid(true);
    let pool = Pool::new(Some(fluid));
    let pos = POS.down();
    let beside = pos.offset(BlockDirection::East.to_offset());
    pool.set(pos, LAVA);
    pool.set(beside, state(&Fluid::WATER, FluidLevel::L2, Falling::False));

    pool.tick(&Fluid::LAVA, pos);

    assert_eq!(pool.at(beside).to_block_id(), Block::WATER.id);
    assert_eq!(pool.sides_with(pos, &Block::LAVA), 3);
    pool.world.level.shutdown().await;
}

#[tokio::test]
async fn a_water_source_over_water_spreads_to_the_sides() {
    let pool = Pool::new(None);
    pool.set(POS, WATER);
    pool.set(POS.down(), WATER);

    pool.tick(&Fluid::WATER, POS);

    assert_eq!(pool.sides_with(POS, &Block::WATER), 4);
    pool.world.level.shutdown().await;
}

#[tokio::test]
async fn flowing_water_over_water_does_not_spread_to_the_sides() {
    let pool = Pool::new(None);
    pool.set(POS.up(), WATER);
    pool.set(POS, state(&Fluid::WATER, FluidLevel::L8, Falling::True));
    pool.set(POS.down(), WATER);

    pool.tick(&Fluid::WATER, POS);

    assert_eq!(pool.sides_with(POS, &Block::WATER), 0);
    pool.world.level.shutdown().await;
}

#[tokio::test]
async fn lava_beside_water_leaves_the_water() {
    let pool = Pool::new(None);
    let pos = POS.down();
    let beside = pos.offset(BlockDirection::East.to_offset());
    let shallow = state(&Fluid::WATER, FluidLevel::L1, Falling::False);
    pool.set(pos, LAVA);
    pool.set(beside, shallow);

    pool.tick(&Fluid::LAVA, pos);

    assert_eq!(pool.at(beside), shallow);
    pool.world.level.shutdown().await;
}

#[tokio::test]
async fn water_replaces_only_lava_of_four_or_more_levels() {
    // `LavaFluid.canBeReplacedWith` asks for a height of 4/9.
    for (level, block, sides) in [
        (FluidLevel::L3, &Block::LAVA, 4),
        (FluidLevel::L4, &Block::WATER, 0),
    ] {
        let pool = Pool::new(None);
        pool.set(POS, WATER);
        pool.set(POS.down(), state(&Fluid::LAVA, level, Falling::False));

        pool.tick(&Fluid::WATER, POS);

        assert_eq!(pool.at(POS.down()).to_block_id(), block.id, "{level:?}");
        assert_eq!(pool.sides_with(POS, &Block::WATER), sides, "{level:?}");
        pool.world.level.shutdown().await;
    }
}
