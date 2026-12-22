use std::sync::Arc;

use pumpkin_data::{
    Block, BlockDirection, BlockId, BlockState, BlockStateId,
    block_properties::WallTorchLikeProperties,
    block_transformer::get_unwaxed,
    entity::EntityType,
    tag::{self, Taggable},
    world::WorldEvent,
};
use pumpkin_util::math::{position::BlockPos, vector3::Vector3};

use crate::{
    block::{
        BlockBehaviour, BlockMetadata, OnPlaceArgs, PlacedArgs,
        blocks::{
            chests::CopperChestBlock,
            weathering_copper::{self, WeatherState},
        },
    },
    entity::{
        Entity, EntityBase,
        passive::{
            copper_golem::CopperGolemEntity, iron_golem::IronGolemEntity,
            snow_golem::SnowGolemEntity,
        },
        player::advancement::trigger::AdvancementTrigger,
    },
    world::World,
};

const SNOW_GOLEM_BASE: [&str; 3] = [" ", "#", "#"];
const SNOW_GOLEM_FULL: [&str; 3] = ["^", "#", "#"];
const IRON_GOLEM_BASE: [&str; 3] = ["~ ~", "###", "~#~"];
const IRON_GOLEM_FULL: [&str; 3] = ["~^~", "###", "~#~"];
const COPPER_GOLEM_BASE: [&str; 2] = [" ", "#"];
const COPPER_GOLEM_FULL: [&str; 2] = ["^", "#"];

pub(super) struct SummonPattern {
    rows: &'static [&'static str],
    origin: BlockPos,
    pub(super) forwards: BlockDirection,
    up: BlockDirection,
}

impl SummonPattern {
    pub(super) fn find(
        world: &World,
        origin: &BlockPos,
        rows: &'static [&'static str],
        cell_matches: impl Fn(u8, BlockStateId) -> bool,
    ) -> Option<Self> {
        let dist = rows.len().max(rows[0].len()) as i32;
        for z in 0..dist {
            for y in 0..dist {
                for x in 0..dist {
                    let test_pos = origin.offset(Vector3::new(x, y, z));
                    for forwards in BlockDirection::all() {
                        for up in BlockDirection::all() {
                            if up == forwards || up == forwards.opposite() {
                                continue;
                            }
                            let pattern = Self {
                                rows,
                                origin: test_pos,
                                forwards,
                                up,
                            };
                            let matched = pattern.cells().all(|(pos, cell)| {
                                cell == b' '
                                    || world
                                        .get_block_state_id_if_loaded(&pos)
                                        .is_some_and(|state| cell_matches(cell, state))
                            });
                            if matched {
                                return Some(pattern);
                            }
                        }
                    }
                }
            }
        }
        None
    }

    #[must_use]
    pub(super) fn block_pos(&self, right: i32, down: i32) -> BlockPos {
        let up = self.up.to_offset();
        let right_vector = self.forwards.to_offset().cross(&up);
        self.origin.offset(up * -down + right_vector * right)
    }

    /// Cells in vanilla `clearPatternBlocks` order: columns, then rows.
    fn cells(&self) -> impl Iterator<Item = (BlockPos, u8)> + '_ {
        let width = self.rows[0].len();
        (0..width).flat_map(move |right| {
            self.rows.iter().enumerate().map(move |(down, row)| {
                (
                    self.block_pos(right as i32, down as i32),
                    row.as_bytes()[right],
                )
            })
        })
    }

    fn consume(
        &self,
        world: &Arc<World>,
        cell_matches: &impl Fn(u8, BlockStateId) -> bool,
    ) -> Option<Vec<(BlockPos, BlockStateId)>> {
        let mut cells = Vec::with_capacity(self.rows.len() * self.rows[0].len());
        for (pos, cell) in self.cells() {
            let state = world.get_block_state_id_if_loaded(&pos)?;
            if !cell_matches(cell, state) {
                return None;
            }
            cells.push((pos, state));
        }
        world.clear_summon_blocks(&cells).then_some(cells)
    }

    /// Vanilla `CarvedPumpkinBlock.spawnGolemInWorld` and `WitherSkullBlock.checkSpawn`: clears
    /// the pattern, spawns `entity`, then triggers the advancement and updates the neighbours
    /// whether or not a listener cancels the spawn. Returns the cleared cells in pattern order and
    /// whether the entity joined the world, or `None` when the pattern no longer matches.
    pub(super) fn spawn(
        &self,
        world: &Arc<World>,
        entity: Arc<dyn EntityBase>,
        range: f64,
        cell_matches: impl Fn(u8, BlockStateId) -> bool,
    ) -> Option<(Vec<(BlockPos, BlockStateId)>, bool)> {
        let bounds = entity.get_entity().bounding_box.load().expand_all(range);
        let kind = entity.get_entity().entity_type;
<<<<<<< HEAD
        let cleared = self.consume(world, &cell_matches)?;
        for (pos, state) in &cleared {
            world.sync_world_event(
                WorldEvent::ParticlesAndSoundDestroyBlock,
                *pos,
                i32::from(state.as_u16()),
            );
        }
        let spawned = world.spawn_entity(entity);

        let entity_type = format!("minecraft:{}", kind.resource_name);
        for player in world.get_players_at_box(&bounds) {
            player.trigger_advancement(
                crate::entity::player::advancement::trigger::AdvancementTrigger::SummonedEntity {
                    entity_type: entity_type.clone(),
                },
            );
=======
        let trigger_summoned = || {
            let entity_type = format!("minecraft:{}", kind.resource_name);
            for player in world.get_players_at_box(&bounds) {
                player.trigger_advancement(AdvancementTrigger::SummonedEntity {
                    entity_type: entity_type.clone(),
                });
            }
        };
        let mut cleared = None;
        // Consuming after the spawn event also catches listeners that changed the structure.
        if !world.spawn_entity_with(entity, || {
            let Some(cells) = self.consume(world, &cell_matches) else {
                return false;
            };
            for (pos, state) in &cells {
                world.sync_world_event(
                    WorldEvent::ParticlesAndSoundDestroyBlock,
                    *pos,
                    i32::from(state.as_u16()),
                );
            }

            if kind == &EntityType::WITHER {
                trigger_summoned();
            }
            cleared = Some(cells);
            true
        }) {
            return None;
        }
        let cleared = cleared?;
        // CarvedPumpkinBlock awards the advancement after insertion, WitherSkullBlock before.
        if kind != &EntityType::WITHER {
            trigger_summoned();
>>>>>>> upstream/master
        }
        for (pos, _) in &cleared {
            world.update_neighbors(pos, None);
        }
        Some((cleared, spawned))
    }
}

fn cell_matches(cell: u8, state: BlockStateId, entity_type: &EntityType) -> bool {
    let block = Block::from_state_id(state);
    match cell {
        b'^' => block == &Block::CARVED_PUMPKIN || block == &Block::JACK_O_LANTERN,
        b'#' if entity_type == &EntityType::SNOW_GOLEM => block == &Block::SNOW_BLOCK,
        b'#' if entity_type == &EntityType::COPPER_GOLEM => {
            block.has_tag(&tag::Block::MINECRAFT_COPPER)
        }
        b'#' => block == &Block::IRON_BLOCK,
        b'~' => BlockState::from_id(state).is_air(),
        _ => true,
    }
}

fn find_pattern(
    world: &World,
    origin: &BlockPos,
    entity_type: &'static EntityType,
    rows: &'static [&'static str],
) -> Option<SummonPattern> {
    SummonPattern::find(world, origin, rows, |cell, state| {
        cell_matches(cell, state, entity_type)
    })
}

#[must_use]
pub fn can_spawn_golem(world: &World, top_pos: &BlockPos) -> bool {
    find_pattern(world, top_pos, &EntityType::SNOW_GOLEM, &SNOW_GOLEM_BASE).is_some()
        || find_pattern(world, top_pos, &EntityType::IRON_GOLEM, &IRON_GOLEM_BASE).is_some()
        || find_pattern(
            world,
            top_pos,
            &EntityType::COPPER_GOLEM,
            &COPPER_GOLEM_BASE,
        )
        .is_some()
}

fn weather_state_from_copper_block(block: &'static Block) -> WeatherState {
    let unwaxed = get_unwaxed(block.id).map_or(block, BlockId::to_block);
    weathering_copper::get_weather_state(unwaxed).unwrap_or(WeatherState::Unaffected)
}

fn try_spawn_golem(world: &Arc<World>, top_pos: &BlockPos) {
    if let Some(pattern) = find_pattern(world, top_pos, &EntityType::SNOW_GOLEM, &SNOW_GOLEM_FULL) {
        let spawn_pos = pattern.block_pos(0, 2);
        let golem = SnowGolemEntity::new(Entity::new(
            world.clone(),
            Vector3::default(),
            &EntityType::SNOW_GOLEM,
        ));
        spawn_golem_in_world(world, &pattern, &(golem as Arc<dyn EntityBase>), spawn_pos);
        return;
    }
    if let Some(pattern) = find_pattern(world, top_pos, &EntityType::IRON_GOLEM, &IRON_GOLEM_FULL) {
        let spawn_pos = pattern.block_pos(1, 2);
        let golem = IronGolemEntity::new(Entity::new(
            world.clone(),
            Vector3::default(),
            &EntityType::IRON_GOLEM,
        ));
        golem.set_player_created(true);
        spawn_golem_in_world(world, &pattern, &(golem as Arc<dyn EntityBase>), spawn_pos);
        return;
    }
    if let Some(pattern) = find_pattern(
        world,
        top_pos,
        &EntityType::COPPER_GOLEM,
        &COPPER_GOLEM_FULL,
    ) {
        let pumpkin_pos = pattern.block_pos(0, 0);
        let golem = CopperGolemEntity::new(Entity::new(
            world.clone(),
            Vector3::default(),
            &EntityType::COPPER_GOLEM,
        ));
        let golem_entity: Arc<dyn EntityBase> = golem.clone();
        // Vanilla places the chest from the matched copper whether or not the golem joined.
        if let Some((cells, spawned)) =
            spawn_golem_in_world(world, &pattern, &golem_entity, pumpkin_pos)
            && let [(_, pumpkin), (copper_pos, copper)] = cells.as_slice()
        {
            let facing = WallTorchLikeProperties::from_state_id(*pumpkin).facing;
            let copper_block = copper.to_block();
            CopperChestBlock::place_from_copper_block(world, copper_pos, copper_block, facing);
            if spawned {
                golem.spawn(weather_state_from_copper_block(copper_block));
            }
        }
    }
}

/// Returns the blocks consumed in pattern order and whether the golem joined the world.
fn spawn_golem_in_world(
    world: &Arc<World>,
    pattern: &SummonPattern,
    golem: &Arc<dyn EntityBase>,
    spawn_pos: BlockPos,
) -> Option<(Vec<(BlockPos, BlockStateId)>, bool)> {
    let entity = golem.get_entity();
    entity.set_pos(Vector3::new(
        f64::from(spawn_pos.0.x) + 0.5,
        f64::from(spawn_pos.0.y) + 0.05,
        f64::from(spawn_pos.0.z) + 0.5,
    ));
    let entity_type = entity.entity_type;
    pattern.spawn(world, golem.clone(), 5.0, |cell, state| {
        cell_matches(cell, state, entity_type)
    })
}

pub struct CarvedPumpkinBlock;

impl BlockMetadata for CarvedPumpkinBlock {
    fn ids() -> Box<[BlockId]> {
        [BlockId::JACK_O_LANTERN, BlockId::CARVED_PUMPKIN].into()
    }
}

impl BlockBehaviour for CarvedPumpkinBlock {
    fn on_place(&self, args: OnPlaceArgs<'_>) -> BlockStateId {
        let mut props = WallTorchLikeProperties::default(args.block);
        props.facing = args
            .player
            .living_entity
            .entity
            .get_horizontal_facing()
            .opposite();
        props.to_state_id(args.block)
    }

    fn placed(&self, args: PlacedArgs<'_>) {
        if Block::from_state_id(args.old_state_id) == args.block {
            return;
        }
        try_spawn_golem(args.world, args.position);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::entity::ai::test_support;
    use crate::plugin::{
        EventPriority, EventRwHandler, api::events::entity::entity_spawn::EntitySpawnEvent,
    };
    use crate::server::Server;
    use futures::future::BoxFuture;
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::Difficulty;
    use pumpkin_world::{chunk::ChunkData, world::BlockFlags};
    use std::sync::atomic::{AtomicUsize, Ordering};

    struct CancelSummon(AtomicUsize);

    impl EventRwHandler<EntitySpawnEvent> for CancelSummon {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.0.fetch_add(1, Ordering::Relaxed);
                event.cancelled = true;
            })
        }
    }

    /// Vanilla 26.4 `CarvedPumpkinBlock.spawnGolemInWorld` and `WitherSkullBlock.checkSpawn`
    /// clear the pattern before `addFreshEntity`, and `trySpawnGolem` places the copper chest
    /// whatever the spawn result: a cancelled summon still consumes the structure.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn cancelled_summons_still_consume_the_structure()
    -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.set_difficulty(Difficulty::Normal);
        world.level.loaded_chunks.insert(
            BlockPos::new(8, 64, 8).chunk_position(),
            ChunkData::empty_sync(0, 0),
        );
        let listener = Arc::new(CancelSummon(AtomicUsize::new(0)));
        server
            .plugin_manager
            .register_blocking::<EntitySpawnEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );

        for (index, base) in [
            &Block::SNOW_BLOCK,
            &Block::IRON_BLOCK,
            &Block::COPPER_BLOCK,
            &Block::SOUL_SAND,
        ]
        .into_iter()
        .enumerate()
        {
            let z = 2 + index as i32 * 3;
            let head = BlockPos::new(8, 66, z);
            let mut blocks = vec![(BlockPos::new(8, 65, z), base)];
            if base != &Block::COPPER_BLOCK {
                blocks.push((BlockPos::new(8, 64, z), base));
            }
            if base == &Block::IRON_BLOCK || base == &Block::SOUL_SAND {
                for x in [7, 9] {
                    blocks.push((BlockPos::new(x, 65, z), base));
                }
            }
            if base == &Block::SOUL_SAND {
                for x in 7..=9 {
                    blocks.push((BlockPos::new(x, 66, z), &Block::WITHER_SKELETON_SKULL));
                }
            } else {
                blocks.push((head, &Block::CARVED_PUMPKIN));
            }
            for (pos, block) in &blocks {
                world.set_block_state(pos, block.default_state.id, BlockFlags::empty());
            }
            if base == &Block::SOUL_SAND {
                crate::block::blocks::wither_skull::check_spawn(&world, &head);
                assert!(world.get_block_entity(&head).is_none());
            }
            assert_eq!(listener.0.load(Ordering::Relaxed), index + 1);
            for (pos, block) in blocks {
                let expected = if block == &Block::COPPER_BLOCK {
                    &Block::COPPER_CHEST
                } else {
                    &Block::AIR
                };
                assert_eq!(world.get_block(&pos), expected, "{} at {pos}", base.name);
            }
        }
        assert!(world.entities.load().is_empty());
        server.shutdown().await;
        Ok(())
    }

    struct ReplaceOnSpawn {
        pos: BlockPos,
        state: BlockStateId,
        seen: std::sync::Mutex<Vec<BlockStateId>>,
    }

    impl ReplaceOnSpawn {
        fn new(pos: BlockPos, state: BlockStateId) -> Arc<Self> {
            Arc::new(Self {
                pos,
                state,
                seen: std::sync::Mutex::default(),
            })
        }

        fn seen(&self) -> Vec<BlockStateId> {
            std::mem::take(
                &mut self
                    .seen
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner),
            )
        }
    }

    impl EventRwHandler<EntitySpawnEvent> for ReplaceOnSpawn {
        fn handle<'a>(
            &'a self,
            _server: &'a Arc<Server>,
            event: &'a mut EntitySpawnEvent,
        ) -> BoxFuture<'a, ()> {
            Box::pin(async move {
                self.seen
                    .lock()
                    .unwrap_or_else(std::sync::PoisonError::into_inner)
                    .push(event.world.get_block_state_id(&self.pos));
                event
                    .world
                    .set_block_state(&self.pos, self.state, BlockFlags::empty());
            })
        }
    }

    /// The spawn event of a golem or a wither runs after `clearPatternBlocks`: a listener sees the
    /// cells as air, and a block it places there stays.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn summon_listeners_see_the_cleared_pattern() -> Result<(), Box<dyn std::error::Error>> {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        world.set_difficulty(Difficulty::Normal);
        let head = BlockPos::new(8, 66, 8);
        world
            .level
            .loaded_chunks
            .insert(head.chunk_position(), ChunkData::empty_sync(0, 0));
        let east = BlockPos::new(9, 65, 8);
        let listener = ReplaceOnSpawn::new(east, Block::STONE.default_state.id);
        server
            .plugin_manager
            .register_blocking::<EntitySpawnEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );

        let west = BlockPos::new(7, 65, 8);
        let place = |pos, state| world.set_block_state(&pos, state, BlockFlags::empty());
        for base in [&Block::IRON_BLOCK, &Block::SOUL_SAND] {
            for pos in [west, east, head.down(), head.down().down()] {
                place(pos, base.default_state.id);
            }
            if base == &Block::IRON_BLOCK {
                place(head, Block::CARVED_PUMPKIN.default_state.id);
            } else {
                for pos in [west.up(), head, east.up()] {
                    place(pos, Block::WITHER_SKELETON_SKULL.default_state.id);
                }
                crate::block::blocks::wither_skull::check_spawn(&world, &head);
                assert!(world.get_block_entity(&west.up()).is_none());
            }
            assert_eq!(listener.seen(), [BlockStateId::AIR], "{}", base.name);
            assert_eq!(world.get_block(&east), &Block::STONE);
            assert_eq!(world.get_block(&west), &Block::AIR);
            assert_eq!(world.get_block(&head), &Block::AIR);
        }
        assert_eq!(world.entities.load().len(), 2);
        server.shutdown().await;
        Ok(())
    }

    /// Vanilla 26.4 `CarvedPumpkinBlock.replaceCopperBlockWithChest` and
    /// `getWeatherStateFromPattern` read the copper state that the pattern matched
    /// (`BlockInWorld` caches it), so a block that a spawn listener puts in the cleared cell is
    /// replaced by the chest of the matched copper.
    #[tokio::test(flavor = "multi_thread", worker_threads = 2)]
    async fn copper_summon_uses_the_copper_that_matched() -> Result<(), Box<dyn std::error::Error>>
    {
        let folder = tempfile::tempdir()?;
        let server = test_support::server(&folder).await?;
        let world = server.get_world_from_dimension(&Dimension::OVERWORLD);
        let base = BlockPos::new(8, 65, 8);
        world
            .level
            .loaded_chunks
            .insert(base.chunk_position(), ChunkData::empty_sync(0, 0));
        let listener = ReplaceOnSpawn::new(base, Block::OXIDIZED_COPPER.default_state.id);
        server
            .plugin_manager
            .register_blocking::<EntitySpawnEvent, _>(
                listener.clone(),
                EventPriority::Normal,
                None,
            );
        world.set_block_state(
            &base,
            Block::COPPER_BLOCK.default_state.id,
            BlockFlags::empty(),
        );
        world.set_block_state(
            &base.up(),
            Block::CARVED_PUMPKIN.default_state.id,
            BlockFlags::empty(),
        );
        assert_eq!(listener.seen(), [BlockStateId::AIR]);
        assert_eq!(world.get_block(&base), &Block::COPPER_CHEST);
        assert_eq!(world.get_block(&base.up()), &Block::AIR);
        let entities = world.entities.load();
        let golem = entities
            .iter()
            .find_map(|entity| entity.cast_any().downcast_ref::<CopperGolemEntity>())
            .ok_or("missing copper golem")?;
        assert_eq!(golem.get_weather_state(), WeatherState::Unaffected);
        drop(entities);
        server.shutdown().await;
        Ok(())
    }
}
