use std::sync::Arc;

use pumpkin_data::{
    Block, BlockState, BlockStateId, Mirror, Rotation,
    block_properties::{ChestLikeProperties, HorizontalFacing},
    fluid::Fluid,
};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::{
    HeightMap,
    math::{block_box::BlockBox, int_provider::IntProvider, position::BlockPos, vector3::Vector3},
    random::{RandomGenerator, RandomImpl, hash_block_pos, legacy_rand::LegacyRand},
};

use crate::{
    ProtoChunk,
    generation::{
        feature::features::template::{rotated_corner, update_and_mark_shapes},
        proto_chunk::GenerationCache,
        structure::{
            piece::StructurePieceType,
            start::rotation_name,
            structures::{
                StructureGenerator, StructureGeneratorContext, StructurePiece, StructurePieceBase,
                StructurePiecesCollector, StructurePosition, WorldPortalExt,
            },
            template::{
                BlockPlacer, CappedRandom, StructurePlaceSettings, StructureProcessor,
                StructureTemplate, add_template_save_data, get_template, place_template,
                processor::{BlockEntityModifier, PosRuleTest, ProcessorRule, RuleTest},
            },
        },
    },
};

const WARM_RUINS: &[&str] = &[
    "underwater_ruin/warm_1",
    "underwater_ruin/warm_2",
    "underwater_ruin/warm_3",
    "underwater_ruin/warm_4",
    "underwater_ruin/warm_5",
    "underwater_ruin/warm_6",
    "underwater_ruin/warm_7",
    "underwater_ruin/warm_8",
];

const BIG_WARM_RUINS: &[&str] = &[
    "underwater_ruin/big_warm_4",
    "underwater_ruin/big_warm_5",
    "underwater_ruin/big_warm_6",
    "underwater_ruin/big_warm_7",
];

const RUINS_BRICK: &[&str] = &[
    "underwater_ruin/brick_1",
    "underwater_ruin/brick_2",
    "underwater_ruin/brick_3",
    "underwater_ruin/brick_4",
    "underwater_ruin/brick_5",
    "underwater_ruin/brick_6",
    "underwater_ruin/brick_7",
    "underwater_ruin/brick_8",
];

const RUINS_CRACKED: &[&str] = &[
    "underwater_ruin/cracked_1",
    "underwater_ruin/cracked_2",
    "underwater_ruin/cracked_3",
    "underwater_ruin/cracked_4",
    "underwater_ruin/cracked_5",
    "underwater_ruin/cracked_6",
    "underwater_ruin/cracked_7",
    "underwater_ruin/cracked_8",
];

const RUINS_MOSSY: &[&str] = &[
    "underwater_ruin/mossy_1",
    "underwater_ruin/mossy_2",
    "underwater_ruin/mossy_3",
    "underwater_ruin/mossy_4",
    "underwater_ruin/mossy_5",
    "underwater_ruin/mossy_6",
    "underwater_ruin/mossy_7",
    "underwater_ruin/mossy_8",
];

const BIG_RUINS_BRICK: &[&str] = &[
    "underwater_ruin/big_brick_1",
    "underwater_ruin/big_brick_2",
    "underwater_ruin/big_brick_3",
    "underwater_ruin/big_brick_8",
];

const BIG_RUINS_CRACKED: &[&str] = &[
    "underwater_ruin/big_cracked_1",
    "underwater_ruin/big_cracked_2",
    "underwater_ruin/big_cracked_3",
    "underwater_ruin/big_cracked_8",
];

const BIG_RUINS_MOSSY: &[&str] = &[
    "underwater_ruin/big_mossy_1",
    "underwater_ruin/big_mossy_2",
    "underwater_ruin/big_mossy_3",
    "underwater_ruin/big_mossy_8",
];

pub struct OceanRuinGenerator {
    pub is_warm: bool,
}

impl StructureGenerator for OceanRuinGenerator {
    fn get_structure_position(
        &self,
        mut context: StructureGeneratorContext<'_>,
    ) -> Option<StructurePosition> {
        let start_x = context.chunk_x << 4;
        let start_z = context.chunk_z << 4;
        let position = Vector3::new(start_x, 90, start_z);

        let rotation_idx = context.random.next_bounded_i32(4) as u8;
        let rotation = Rotation::from_index(rotation_idx);

        let mut collector = StructurePiecesCollector::default();
        add_pieces(
            &mut collector,
            position,
            rotation,
            &mut context.random,
            self.is_warm,
            0.3,
            0.7,
        );

        Some(StructurePosition {
            start_pos: BlockPos::new(start_x + 8, 64, start_z + 8),
            collector: Arc::new(collector.into()),
        })
    }
}

fn add_pieces(
    collector: &mut StructurePiecesCollector,
    position: Vector3<i32>,
    rotation: Rotation,
    random: &mut RandomGenerator,
    is_warm: bool,
    large_probability: f32,
    cluster_probability: f32,
) {
    let is_large = random.next_f32() <= large_probability;
    let base_integrity = if is_large { 0.9 } else { 0.8 };
    add_piece(
        collector,
        position,
        rotation,
        random,
        is_warm,
        is_large,
        base_integrity,
    );
    if is_large && random.next_f32() <= cluster_probability {
        add_cluster_ruins(collector, random, rotation, position, is_warm);
    }
}

fn add_cluster_ruins(
    collector: &mut StructurePiecesCollector,
    random: &mut RandomGenerator,
    rotation: Rotation,
    p: Vector3<i32>,
    is_warm: bool,
) {
    let parent_pos = Vector3::new(p.x, 90, p.z);
    let parent_corner = StructureTemplate::transform_block_pos(
        Vector3::new(15, 0, 15),
        Mirror::None,
        rotation,
        Vector3::new(0, 0, 0),
    ) + parent_pos;

    let parent_bb = BlockBox::new(
        parent_pos.x.min(parent_corner.x),
        parent_pos.y.min(parent_corner.y),
        parent_pos.z.min(parent_corner.z),
        parent_pos.x.max(parent_corner.x),
        parent_pos.y.max(parent_corner.y),
        parent_pos.z.max(parent_corner.z),
    );

    let parent_bottom_left = Vector3::new(
        parent_pos.x.min(parent_corner.x),
        parent_pos.y,
        parent_pos.z.min(parent_corner.z),
    );

    let mut all_positions = generate_cluster_positions(random, parent_bottom_left);
    let ruins_count = random.next_bounded_i32(5) + 4;

    for _ in 0..ruins_count {
        if all_positions.is_empty() {
            break;
        }
        let idx = random.next_bounded_i32(all_positions.len() as i32) as usize;
        let pos = all_positions.remove(idx);
        let next_rotation = Rotation::from_index(random.next_bounded_i32(4) as u8);
        let next_corner = StructureTemplate::transform_block_pos(
            Vector3::new(5, 0, 6),
            Mirror::None,
            next_rotation,
            Vector3::new(0, 0, 0),
        ) + pos;

        let next_bb = BlockBox::new(
            pos.x.min(next_corner.x),
            pos.y.min(next_corner.y),
            pos.z.min(next_corner.z),
            pos.x.max(next_corner.x),
            pos.y.max(next_corner.y),
            pos.z.max(next_corner.z),
        );

        if !next_bb.intersects(&parent_bb) {
            add_piece(collector, pos, next_rotation, random, is_warm, false, 0.8);
        }
    }
}

fn generate_cluster_positions(
    random: &mut RandomGenerator,
    origin: Vector3<i32>,
) -> Vec<Vector3<i32>> {
    vec![
        origin
            + Vector3::new(
                -16 + random.next_bounded_i32(8) + 1,
                0,
                16 + random.next_bounded_i32(7) + 1,
            ),
        origin
            + Vector3::new(
                -16 + random.next_bounded_i32(8) + 1,
                0,
                random.next_bounded_i32(7) + 1,
            ),
        origin
            + Vector3::new(
                -16 + random.next_bounded_i32(8) + 1,
                0,
                -16 + random.next_bounded_i32(5) + 4,
            ),
        origin
            + Vector3::new(
                random.next_bounded_i32(7) + 1,
                0,
                16 + random.next_bounded_i32(7) + 1,
            ),
        origin
            + Vector3::new(
                random.next_bounded_i32(7) + 1,
                0,
                -16 + random.next_bounded_i32(3) + 4,
            ),
        origin
            + Vector3::new(
                16 + random.next_bounded_i32(7) + 1,
                0,
                16 + random.next_bounded_i32(6) + 3,
            ),
        origin
            + Vector3::new(
                16 + random.next_bounded_i32(7) + 1,
                0,
                random.next_bounded_i32(7) + 1,
            ),
        origin
            + Vector3::new(
                16 + random.next_bounded_i32(7) + 1,
                0,
                -16 + random.next_bounded_i32(5) + 4,
            ),
    ]
}

fn add_piece(
    collector: &mut StructurePiecesCollector,
    position: Vector3<i32>,
    rotation: Rotation,
    random: &mut RandomGenerator,
    is_warm: bool,
    is_large: bool,
    base_integrity: f32,
) {
    if is_warm {
        let pool = if is_large { BIG_WARM_RUINS } else { WARM_RUINS };
        let template_idx = random.next_bounded_i32(pool.len() as i32) as usize;
        let template_name = pool[template_idx];
        if let Some(template) = get_template(template_name) {
            collector.add_piece(Box::new(OceanRuinPiece::new(
                template,
                template_name.to_string(),
                position,
                rotation,
                base_integrity,
                is_warm,
                is_large,
            )));
        }
    } else {
        let (bricks, cracked, mossy) = if is_large {
            (BIG_RUINS_BRICK, BIG_RUINS_CRACKED, BIG_RUINS_MOSSY)
        } else {
            (RUINS_BRICK, RUINS_CRACKED, RUINS_MOSSY)
        };
        let idx = random.next_bounded_i32(bricks.len() as i32) as usize;
        if let Some(template) = get_template(bricks[idx]) {
            collector.add_piece(Box::new(OceanRuinPiece::new(
                template,
                bricks[idx].to_string(),
                position,
                rotation,
                base_integrity,
                is_warm,
                is_large,
            )));
        }
        if let Some(template) = get_template(cracked[idx]) {
            collector.add_piece(Box::new(OceanRuinPiece::new(
                template,
                cracked[idx].to_string(),
                position,
                rotation,
                0.7,
                is_warm,
                is_large,
            )));
        }
        if let Some(template) = get_template(mossy[idx]) {
            collector.add_piece(Box::new(OceanRuinPiece::new(
                template,
                mossy[idx].to_string(),
                position,
                rotation,
                0.5,
                is_warm,
                is_large,
            )));
        }
    }
}

pub struct OceanRuinPiece {
    pub piece: StructurePiece,
    pub template: Arc<StructureTemplate>,
    pub template_name: String,
    pub template_position: Vector3<i32>,
    pub rotation: Rotation,
    pub integrity: f32,
    pub is_warm: bool,
    pub is_large: bool,
}

/// Vanilla `OceanRuinPiece.makeSettings`: `block_rot`, then `archyRuleProcessor`, which turns at
/// most five sand (warm) or gravel (cold) blocks of the whole piece into suspicious ones.
/// `BlockIgnoreProcessor.STRUCTURE_AND_AIR` is the `skip_air` of `place_template`, which never
/// places a structure block.
fn processors(integrity: f32, is_warm: bool) -> [StructureProcessor; 2] {
    let (candidate, replacement, loot_table) = if is_warm {
        (
            &Block::SAND,
            &Block::SUSPICIOUS_SAND,
            "minecraft:archaeology/ocean_ruin_warm",
        )
    } else {
        (
            &Block::GRAVEL,
            &Block::SUSPICIOUS_GRAVEL,
            "minecraft:archaeology/ocean_ruin_cold",
        )
    };
    [
        StructureProcessor::BlockRot {
            integrity,
            rottable_blocks: None,
        },
        StructureProcessor::Capped {
            limit: IntProvider::Constant(5),
            delegate: Box::new(StructureProcessor::Rule(vec![ProcessorRule {
                position_predicate: PosRuleTest::AlwaysTrue,
                input_predicate: RuleTest::BlockMatch(candidate.id),
                location_predicate: RuleTest::AlwaysTrue,
                output_state: replacement.default_state,
                block_entity_modifier: Some(BlockEntityModifier::AppendLoot {
                    loot_table: loot_table.to_string(),
                }),
            }])),
        },
    ]
}

/// Writes with the marks of vanilla `WorldGenRegion.setBlock` and records the placed positions
/// for the shape pass.
struct PiecePlacer<'a> {
    chunk: &'a mut ProtoChunk,
    placed: Vec<Vector3<i32>>,
}

impl BlockPlacer for PiecePlacer<'_> {
    fn get_block_state(&self, pos: &Vector3<i32>) -> BlockStateId {
        BlockPlacer::get_block_state(self.chunk, pos)
    }

    fn set_block_state(&mut self, pos: &Vector3<i32>, state: &BlockState) {
        GenerationCache::set_block_state(self.chunk, pos, state);
        self.placed.push(*pos);
    }

    fn add_block_entity(&mut self, nbt: NbtCompound) {
        self.chunk.add_block_entity(nbt);
    }

    fn schedule_fluid_tick(&mut self, pos: &Vector3<i32>, fluid: &'static Fluid, delay: u8) {
        BlockPlacer::schedule_fluid_tick(self.chunk, pos, fluid, delay);
    }

    fn get_height(&self, heightmap: HeightMap, x: i32, z: i32) -> Option<i32> {
        BlockPlacer::get_height(self.chunk, heightmap, x, z)
    }
}

impl OceanRuinPiece {
    #[must_use]
    pub fn new(
        template: Arc<StructureTemplate>,
        template_name: String,
        position: Vector3<i32>,
        rotation: Rotation,
        integrity: f32,
        is_warm: bool,
        is_large: bool,
    ) -> Self {
        let place_settings = StructurePlaceSettings::new()
            .set_rotation(rotation)
            .set_mirror(Mirror::None);
        let bounding_box = template.get_bounding_box(&place_settings, position);
        Self {
            piece: StructurePiece::new_template(StructurePieceType::OceanTemple, bounding_box),
            template,
            template_name,
            template_position: position,
            rotation,
            integrity,
            is_warm,
            is_large,
        }
    }

    fn calculate_height(pos: Vector3<i32>, corner: Vector3<i32>, chunk: &ProtoChunk) -> i32 {
        let mut new_y = pos.y;
        let mut min_y = 512;
        let top_y = new_y - 1;
        let mut area = 0;
        let min_x = pos.x.min(corner.x);
        let max_x = pos.x.max(corner.x);
        let min_z = pos.z.min(corner.z);
        let max_z = pos.z.max(corner.z);

        for x in min_x..=max_x {
            for z in min_z..=max_z {
                let floor_y = chunk.get_top_y(&HeightMap::OceanFloorWg, x, z) - 1;
                min_y = min_y.min(floor_y);
                if floor_y < top_y - 2 {
                    area += 1;
                }
            }
        }

        let width = (pos.x - corner.x).abs();
        if top_y - min_y > 2 && area > width - 2 {
            new_y = min_y + 1;
        }

        new_y
    }
}

impl StructurePieceBase for OceanRuinPiece {
    fn as_any(&self) -> &dyn std::any::Any {
        self
    }

    fn get_structure_piece(&self) -> &StructurePiece {
        &self.piece
    }

    fn get_structure_piece_mut(&mut self) -> &mut StructurePiece {
        &mut self.piece
    }

    fn add_additional_save_data(&self, tag: &mut NbtCompound) {
        add_template_save_data(
            tag,
            self.template_position,
            self.template.name.as_deref().unwrap_or_default(),
        );
        tag.put_string("Rot", rotation_name(self.rotation).to_string());
        tag.put_float("Integrity", self.integrity);
        tag.put_string(
            "BiomeType",
            if self.is_warm { "WARM" } else { "COLD" }.to_string(),
        );
        tag.put_bool("IsLarge", self.is_large);
    }

    fn translate(&mut self, x: i32, y: i32, z: i32) {
        self.piece.translate(x, y, z);
        self.template_position += Vector3::new(x, y, z);
    }

    #[allow(clippy::too_many_lines)]
    fn place(
        &mut self,
        chunk: &mut ProtoChunk,
        _block_registry: &dyn WorldPortalExt,
        _random: &mut RandomGenerator,
        seed: i64,
        chunk_box: &BlockBox,
    ) {
        let height = chunk.get_top_y(
            &HeightMap::OceanFloorWg,
            self.template_position.x,
            self.template_position.z,
        );
        let mut pos = Vector3::new(self.template_position.x, height, self.template_position.z);
        let size = self.template.size;
        let corner = StructureTemplate::transform_block_pos(
            Vector3::new(size.x - 1, 0, size.z - 1),
            Mirror::None,
            self.rotation,
            Vector3::new(0, 0, 0),
        ) + pos;

        pos.y = Self::calculate_height(pos, corner, chunk);
        self.template_position = pos;
        let place_settings = StructurePlaceSettings::new()
            .set_rotation(self.rotation)
            .set_mirror(Mirror::None);
        self.piece.bounding_box = self
            .template
            .get_bounding_box(&place_settings, self.template_position);
        let box_limit = self.piece.bounding_box;

        let mut placer = PiecePlacer {
            chunk,
            placed: Vec::new(),
        };
        place_template(
            &mut placer,
            &self.template,
            rotated_corner(size, self.template_position, self.rotation),
            (0, 0),
            self.rotation,
            true,
            true,
            &processors(self.integrity, self.is_warm),
            Some(chunk_box),
            CappedRandom {
                world_seed: seed,
                position: self.template_position,
            },
        );
        let placed = placer.placed;
        // Vanilla `TemplateStructurePiece` keeps `knownShape` false.
        update_and_mark_shapes(chunk, &placed);

        for block in &self.template.blocks {
            let palette_entry = &self.template.palette[block.state as usize];
            let rel_pos = StructureTemplate::transform_block_pos(
                block.pos,
                Mirror::None,
                self.rotation,
                Vector3::new(0, 0, 0),
            );
            let world_pos = self.template_position + rel_pos;

            if !box_limit.contains_pos(&world_pos) || !chunk_box.contains_pos(&world_pos) {
                continue;
            }

            if palette_entry.name == "minecraft:structure_block"
                && let Some(nbt) = &block.nbt
            {
                let mode = nbt.get_string("mode").unwrap_or("");
                if mode == "DATA" {
                    let metadata = nbt.get_string("metadata").unwrap_or("");
                    if metadata == "chest" {
                        let is_water =
                            chunk.get_block_state(&world_pos).to_block_id() == Block::WATER.id;
                        let mut props = ChestLikeProperties::default(&Block::CHEST);
                        props.facing = HorizontalFacing::North;
                        props.waterlogged = is_water;
                        let chest_state = BlockState::from_id(props.to_state_id(&Block::CHEST));
                        chunk.set_block_state(world_pos.x, world_pos.y, world_pos.z, chest_state);

                        let mut chest_nbt = NbtCompound::new();
                        chest_nbt.put_string("id", "minecraft:chest".to_string());
                        chest_nbt.put_int("x", world_pos.x);
                        chest_nbt.put_int("y", world_pos.y);
                        chest_nbt.put_int("z", world_pos.z);
                        let loot_table = if self.is_large {
                            "minecraft:chests/underwater_ruin_big"
                        } else {
                            "minecraft:chests/underwater_ruin_small"
                        };
                        chest_nbt.put_string("LootTable", loot_table.to_string());
                        let mut rng = LegacyRand::from_seed(hash_block_pos(
                            world_pos.x,
                            world_pos.y,
                            world_pos.z,
                        ) as u64);
                        chest_nbt.put_long("LootTableSeed", rng.next_i64());
                        chunk.add_block_entity(chest_nbt);
                    } else if metadata == "drowned" {
                        let mut entity_nbt = NbtCompound::new();
                        entity_nbt.put_string("id", "minecraft:drowned".to_string());
                        entity_nbt.put_list(
                            "Pos",
                            vec![
                                (f64::from(world_pos.x) + 0.5).into(),
                                f64::from(world_pos.y).into(),
                                (f64::from(world_pos.z) + 0.5).into(),
                            ],
                        );
                        entity_nbt.put_bool("PersistenceRequired", true);
                        chunk.add_structure_entity(entity_nbt);

                        let replacement = if world_pos.y > chunk.get_sea_level() {
                            Block::AIR.default_state
                        } else {
                            Block::WATER.default_state
                        };
                        chunk.set_block_state(world_pos.x, world_pos.y, world_pos.z, replacement);
                    }
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::generation::{
        generator::{GeneratorInit, VanillaGenerator, WorldGenerator},
        structure::template::place_template,
    };
    use pumpkin_data::dimension::Dimension;
    use pumpkin_util::world_seed::Seed;

    /// Records the placed blocks and the brushable block entities in a world of water.
    #[derive(Default)]
    struct Recorder {
        placed: Vec<Vector3<i32>>,
        suspicious: Vec<[i64; 4]>,
    }

    impl BlockPlacer for Recorder {
        fn get_block_state(&self, _pos: &Vector3<i32>) -> BlockStateId {
            Block::WATER.default_state.id
        }

        fn set_block_state(&mut self, pos: &Vector3<i32>, _state: &BlockState) {
            self.placed.push(*pos);
        }

        fn add_block_entity(&mut self, nbt: NbtCompound) {
            if nbt.get_string("id") == Some("minecraft:brushable_block") {
                let coord = |name| i64::from(nbt.get_int(name).unwrap());
                let seed = nbt.get_long("LootTableSeed").unwrap();
                self.suspicious
                    .push([coord("x"), coord("y"), coord("z"), seed]);
            }
        }

        fn get_height(&self, _heightmap: HeightMap, _x: i32, _z: i32) -> Option<i32> {
            None
        }
    }

    /// `testdata/capped_oracle/ocean_ruin_oracle.jsonl` is vanilla
    /// `StructureTemplate.processBlockInfos` with the settings of `OceanRuinPiece.makeSettings`:
    /// the number of blocks after `block_rot`, and the suspicious blocks with their loot seeds.
    #[test]
    fn suspicious_blocks_match_vanilla() {
        let data = include_str!("../template/testdata/capped_oracle/ocean_ruin_oracle.jsonl");
        for line in data.lines() {
            let case: serde_json::Value = serde_json::from_str(line).unwrap();
            let name = case["template"].as_str().unwrap();
            let template = get_template(name.strip_prefix("minecraft:").unwrap()).unwrap();
            let rotation = match case["rotation"].as_str().unwrap() {
                "none" => Rotation::None,
                "clockwise_90" => Rotation::Clockwise90,
                "clockwise_180" => Rotation::Rotate180,
                "counterclockwise_90" => Rotation::CounterClockwise90,
                other => panic!("{other}"),
            };
            let coord = |i: usize| case["pos"][i].as_i64().unwrap() as i32;
            let position = Vector3::new(coord(0), coord(1), coord(2));
            let mut recorder = Recorder::default();
            place_template(
                &mut recorder,
                &template,
                rotated_corner(template.size, position, rotation),
                (0, 0),
                rotation,
                true,
                false,
                &processors(
                    case["integrity"].as_f64().unwrap() as f32,
                    case["type"] == "warm",
                ),
                None,
                CappedRandom {
                    world_seed: case["seed"].as_i64().unwrap(),
                    position,
                },
            );
            let mut expected: Vec<[i64; 4]> = case["suspicious"]
                .as_array()
                .unwrap()
                .iter()
                .map(|block| std::array::from_fn(|i| block[i].as_i64().unwrap()))
                .collect();
            expected.sort_unstable();
            recorder.suspicious.sort_unstable();
            assert_eq!(recorder.suspicious, expected, "{name}");
            assert_eq!(
                recorder.placed.len() as u64,
                case["processed"].as_u64().unwrap(),
                "{name}"
            );
        }
    }

    /// The piece places the suspicious blocks into the chunk, once per piece.
    #[test]
    fn a_warm_ruin_places_five_suspicious_sand() {
        let world_gen = WorldGenerator::Noise(Arc::new(VanillaGenerator::new(
            Seed(0),
            Dimension::OVERWORLD,
        )));
        let mut chunk = ProtoChunk::new(0, 0, &world_gen);
        for x in 0..16 {
            for z in 0..16 {
                for y in 40..=50 {
                    chunk.set_block_state(x, y, z, Block::STONE.default_state);
                }
                for y in 51..=62 {
                    chunk.set_block_state(x, y, z, Block::WATER.default_state);
                }
            }
        }
        chunk.prime_heightmaps();
        chunk.snapshot_wg_heightmaps();
        let name = "underwater_ruin/warm_1";
        let mut piece = OceanRuinPiece::new(
            get_template(name).unwrap(),
            name.to_string(),
            Vector3::new(2, 90, 2),
            Rotation::None,
            1.0,
            true,
            false,
        );
        let mut random = RandomGenerator::Legacy(LegacyRand::from_seed(0));
        piece.place(
            &mut chunk,
            &crate::generation::feature::placed_features::tests::TestPortal,
            &mut random,
            0,
            &BlockBox::new(0, -64, 0, 15, 319, 15),
        );
        let mut suspicious = 0;
        for x in 0..16 {
            for z in 0..16 {
                for y in 45..=62 {
                    let state = chunk.get_block_state(&Vector3::new(x, y, z));
                    suspicious += u32::from(state.to_block_id() == Block::SUSPICIOUS_SAND.id);
                }
            }
        }
        assert_eq!(suspicious, 5);
        assert!(!chunk.post_processing.is_empty());
    }
}
