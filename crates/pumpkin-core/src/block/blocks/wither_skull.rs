use pumpkin_data::{
    Block, BlockId, BlockState, BlockStateId,
    block_properties::Axis,
    entity::EntityType,
    tag::{self, Taggable},
};
use pumpkin_util::{Difficulty, math::position::BlockPos};
use std::sync::Arc;

use crate::block::entities::skull::SkullBlockEntity;
use crate::{
    block::{
        BlockBehaviour, BlockMetadata, OnNeighborUpdateArgs, OnPlaceArgs, PathComputationType,
        PlacedArgs, PlayerPlacedArgs,
        blocks::{carved_pumpkin::SummonPattern, skull_block::SkullBlock},
    },
    entity::{Entity, boss::wither::WitherEntity},
    world::World,
};

const WITHER_BASE: [&str; 3] = ["   ", "###", "~#~"];
const WITHER_FULL: [&str; 3] = ["^^^", "###", "~#~"];

fn cell_matches(cell: u8, state: BlockStateId) -> bool {
    let block = Block::from_state_id(state);
    match cell {
        b'^' => {
            block == &Block::WITHER_SKELETON_SKULL || block == &Block::WITHER_SKELETON_WALL_SKULL
        }
        b'#' => block.has_tag(&tag::Block::MINECRAFT_WITHER_SUMMON_BASE_BLOCKS),
        b'~' => BlockState::from_id(state).is_air(),
        _ => false,
    }
}

fn find_pattern(
    world: &World,
    pos: &BlockPos,
    rows: &'static [&'static str],
) -> Option<SummonPattern> {
    SummonPattern::find(world, pos, rows, cell_matches)
}

pub(super) fn can_spawn_wither(world: &World, pos: &BlockPos) -> bool {
    pos.0.y >= world.min_y + 2
        && world.level_info.load().difficulty != Difficulty::Peaceful
        && find_pattern(world, pos, &WITHER_BASE).is_some()
}

pub(super) fn check_spawn(world: &Arc<World>, pos: &BlockPos) {
    if pos.0.y < world.min_y
        || world.level_info.load().difficulty == Difficulty::Peaceful
        || world.get_block_entity(pos).is_none()
    {
        return;
    }
    let Some(pattern) = find_pattern(world, pos, &WITHER_FULL) else {
        return;
    };
<<<<<<< HEAD

    for dir in [BlockDirection::North, BlockDirection::West] {
        let opposite = dir.opposite();
        for center in [
            *skull_pos,
            skull_pos.offset(opposite.to_offset()),
            skull_pos.offset(dir.to_offset()),
        ] {
            let top_middle = center.down();
            let base = top_middle.down();
            let arm1 = top_middle.offset(dir.to_offset());
            let arm2 = top_middle.offset(opposite.to_offset());
            let skull1_pos = arm1.up();
            let skull2_pos = arm2.up();
            let under_arm1 = arm1.down();
            let under_arm2 = arm2.down();

            if is_soul_block(world.get_block(&top_middle))
                && is_soul_block(world.get_block(&base))
                && is_soul_block(world.get_block(&arm1))
                && is_soul_block(world.get_block(&arm2))
                && is_skull(&center)
                && is_skull(&skull1_pos)
                && is_skull(&skull2_pos)
                && world.get_block_state(&under_arm1).is_air()
                && world.get_block_state(&under_arm2).is_air()
            {
                return Some(WitherPattern {
                    blocks: [center, skull1_pos, skull2_pos, top_middle, arm1, arm2, base],
                    center: base,
                });
            }
        }
    }

    None
}

fn spawn_wither(world: &Arc<World>, pattern: &WitherPattern) {
    for pos in pattern.blocks {
        let state_id = world.get_block_state_id(&pos);
        world.set_block_state(
            &pos,
            Block::AIR.default_state.id,
            BlockFlags::NOTIFY_LISTENERS,
        );
        world.sync_world_event(
            WorldEvent::ParticlesAndSoundDestroyBlock,
            pos,
            i32::from(state_id.as_u16()),
        );
    }

    let mut spawn_pos = pattern.center.to_centered_f64();
    spawn_pos.y = f64::from(pattern.center.0.y) + 0.55;
=======
    let base = pattern.block_pos(1, 2);
    let mut spawn_pos = base.to_centered_f64();
    spawn_pos.y = f64::from(base.0.y) + 0.55;
>>>>>>> upstream/master
    let entity = Entity::new(world.clone(), spawn_pos, &EntityType::WITHER);
    let yaw = if pattern.forwards.to_axis() == Axis::X {
        0.0
    } else {
        90.0
    };
    entity.set_rotation(yaw, 0.0);
    entity.body_yaw.store(yaw);
    let wither = WitherEntity::new(entity);
    wither.make_invulnerable();
    pattern.spawn(world, wither, 50.0, cell_matches);
}

pub struct WitherSkeletonSkullBlock;

impl BlockMetadata for WitherSkeletonSkullBlock {
    fn ids() -> Box<[BlockId]> {
        [
            BlockId::WITHER_SKELETON_SKULL,
            BlockId::WITHER_SKELETON_WALL_SKULL,
        ]
        .into()
    }
}

impl BlockBehaviour for WitherSkeletonSkullBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        SkullBlock::on_place(&SkullBlock, args)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        args.world
            .add_block_entity(Arc::new(SkullBlockEntity::new(*args.position)));
    }

    fn player_placed(&self, args: PlayerPlacedArgs<'_>) {
        check_spawn(args.world, args.position);
    }

    fn on_neighbor_update(&self, args: OnNeighborUpdateArgs<'_>) {
        SkullBlock::on_neighbor_update(&SkullBlock, args);
    }

    fn is_pathfindable(&self, _state: &BlockState, _computation_type: PathComputationType) -> bool {
        false
    }
}
