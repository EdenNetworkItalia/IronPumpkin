use std::sync::Arc;

use pumpkin_data::{
    Block, BlockDirection, BlockId, BlockState, BlockStateId, Rotation,
    block_properties::{
        PointedDripstoneLikeProperties, PotentSulfurLikeProperties, PotentSulfurState,
        SpeleothemThickness, VerticalDirection,
    },
    fluid::Fluid,
    processor_list::StaticProcessor,
    tag::{self, Taggable},
};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::{
    HeightMap,
    math::{position::BlockPos, vector3::Vector3},
    random::{RandomGenerator, RandomImpl},
};

use crate::generation::{
    proto_chunk::GenerationCache,
    structure::template::{
        BlockPlacer, StructureProcessor, StructureTemplate, get_template, load_processor_list,
        place_template_palette_with_random, template_entities,
    },
};

/// Vanilla `TemplateFeature`: places a weighted random structure template with a random
/// rotation, centered on the origin in X and Z.
pub struct TemplateFeature {
    pub templates: &'static [TemplateEntry],
    pub processors: TemplateProcessors,
}

/// Vanilla `TemplateFeature.TemplateEntry` and its weight in the weighted list.
pub struct TemplateEntry {
    pub id: &'static str,
    pub rotations: &'static [Rotation],
    pub weight: i32,
}

pub enum TemplateProcessors {
    None,
    /// A processor list of the registry. It resolves at placement, so a data pack can replace it.
    Named(&'static str),
    Inline(&'static [StaticProcessor]),
}

impl TemplateFeature {
    pub fn generate<T: GenerationCache>(
        &self,
        chunk: &mut T,
        random: &mut RandomGenerator,
        origin: BlockPos,
    ) -> bool {
        // Vanilla `WeightedList.getRandomOrThrow`, then `Util.getRandom` for the rotation.
        let Some(entry) = pick_entry(self.templates, random) else {
            return false;
        };
        if entry.rotations.is_empty() {
            return false;
        }
        let rotation =
            entry.rotations[random.next_bounded_i32(entry.rotations.len() as i32) as usize];

        // Vanilla `StructureTemplateManager.getOrCreate` gives an empty template for a missing id,
        // and an empty template places nothing.
        let Some(template) = get_template(entry.id.strip_prefix("minecraft:").unwrap_or(entry.id))
        else {
            return false;
        };
        let processors: Arc<[StructureProcessor]> = match self.processors {
            TemplateProcessors::None => Arc::from([]),
            TemplateProcessors::Named(name) => load_processor_list(name),
            TemplateProcessors::Inline(list) => {
                list.iter().map(StructureProcessor::from_static).collect()
            }
        };
        place(chunk, &template, rotation, &processors, random, origin)
    }
}

/// Vanilla `WeightedList.getRandom`: an entry with weight 0 is never picked. Vanilla
/// `getRandomOrThrow` throws when the total weight is 0; this places nothing.
fn pick_entry<'a>(
    templates: &'a [TemplateEntry],
    random: &mut RandomGenerator,
) -> Option<&'a TemplateEntry> {
    let total_weight: i32 = templates.iter().map(|entry| entry.weight).sum();
    if total_weight <= 0 {
        return None;
    }
    let mut selection = random.next_bounded_i32(total_weight);
    templates.iter().find(|entry| {
        selection -= entry.weight;
        selection < 0
    })
}

/// The rest of vanilla `TemplateFeature.place` and `StructureTemplate.placeInWorld`, after the
/// template and the rotation are chosen.
fn place<T: GenerationCache>(
    chunk: &mut T,
    template: &StructureTemplate,
    rotation: Rotation,
    processors: &[StructureProcessor],
    random: &mut RandomGenerator,
    origin: BlockPos,
) -> bool {
    if template.palettes.is_empty() {
        return false;
    }
    // Vanilla `StructurePlaceSettings.getRandomPalette` takes the feature random, also for a
    // single palette.
    let palette_index = random.next_bounded_i32(template.palettes.len() as i32) as usize;
    if (template.palettes[palette_index].blocks().is_empty() && template.entities.is_empty())
        || template.size.x < 1
        || template.size.y < 1
        || template.size.z < 1
    {
        return false;
    }

    let corner = template_corner(template.size, origin.0, rotation);
    let mut placer = CachePlacer {
        chunk,
        placed: Vec::new(),
    };
    place_template_palette_with_random(
        &mut placer,
        template,
        palette_index,
        corner,
        rotation,
        processors,
        random,
    );
    update_and_mark_shapes(placer.chunk, &placer.placed);

    // Vanilla `addEntitiesToWorld`: `WorldGenRegion.addFreshEntity` stores each entity in the
    // chunk of its block position.
    for (_, nbt) in template_entities(template, corner, rotation) {
        let Some(pos) = entity_block_pos(&nbt) else {
            continue;
        };
        placer.chunk.add_entity(&pos, nbt);
    }
    true
}

/// Vanilla `Entity.blockPosition`: the floor of the `Pos` of the entity.
fn entity_block_pos(nbt: &NbtCompound) -> Option<Vector3<i32>> {
    let pos = nbt.get_list("Pos")?;
    let coord = |i: usize| {
        pos.get(i)
            .and_then(NbtTag::extract_double)
            .map(|v| v.floor() as i32)
    };
    Some(Vector3::new(coord(0)?, coord(1)?, coord(2)?))
}

/// Returns the world position of the minimum corner of the rotated template.
///
/// Vanilla moves the origin by `getRotatedOffset` on the X and Z axis.
const fn template_corner(
    size: Vector3<i32>,
    origin: Vector3<i32>,
    rotation: Rotation,
) -> Vector3<i32> {
    let (offset_x, offset_z) = rotation.rotate_offset(-(size.x / 2), -(size.z / 2));
    rotated_corner(
        size,
        Vector3::new(origin.x + offset_x, origin.y, origin.z + offset_z),
        rotation,
    )
}

/// The minimum corner of a template that vanilla `placeInWorld` places at `position`.
///
/// Vanilla rotates each block around that position (pivot zero). `place_template` rotates inside
/// the template bounds, so the corner is the position minus the shift between the two rotations.
pub(crate) const fn rotated_corner(
    size: Vector3<i32>,
    position: Vector3<i32>,
    rotation: Rotation,
) -> Vector3<i32> {
    let (shift_x, shift_z) = match rotation {
        Rotation::None => (0, 0),
        Rotation::Clockwise90 => (size.z - 1, 0),
        Rotation::Rotate180 => (size.x - 1, size.z - 1),
        Rotation::CounterClockwise90 => (0, size.x - 1),
    };
    Vector3::new(position.x - shift_x, position.y, position.z - shift_z)
}

/// Lets `place_template` write into the decoration cache, and records the placed positions in
/// placement order.
struct CachePlacer<'a, T: GenerationCache> {
    chunk: &'a mut T,
    placed: Vec<Vector3<i32>>,
}

impl<T: GenerationCache> BlockPlacer for CachePlacer<'_, T> {
    fn get_block_state(&self, pos: &Vector3<i32>) -> BlockStateId {
        GenerationCache::get_block_state(self.chunk, pos)
    }

    fn set_block_state(&mut self, pos: &Vector3<i32>, state: &BlockState) {
        GenerationCache::set_block_state(self.chunk, pos, state);
        self.placed.push(*pos);
    }

    fn add_block_entity(&mut self, nbt: NbtCompound) {
        let (Some(x), Some(y), Some(z)) = (nbt.get_int("x"), nbt.get_int("y"), nbt.get_int("z"))
        else {
            return;
        };
        GenerationCache::add_block_entity(self.chunk, &Vector3::new(x, y, z), nbt);
    }

    fn schedule_fluid_tick(&mut self, pos: &Vector3<i32>, fluid: &'static Fluid, delay: u8) {
        GenerationCache::schedule_fluid_tick(self.chunk, pos, fluid, delay);
    }

    fn get_height(&self, heightmap: HeightMap, x: i32, z: i32) -> Option<i32> {
        Some(GenerationCache::get_top_y(self.chunk, &heightmap, x, z))
    }
}

/// The shape update pass at the end of vanilla `StructureTemplate.placeInWorld`, which runs when
/// the placement settings keep `knownShape` false: [`update_shapes`], then [`mark_shape_updates`]
/// for the blocks that wait for the full chunk.
pub(crate) fn update_and_mark_shapes<T: GenerationCache>(chunk: &mut T, placed: &[Vector3<i32>]) {
    update_shapes(chunk, placed);
    mark_shape_updates(chunk, placed);
}

/// Vanilla `WaterFluid.getTickDelay`.
const WATER_TICK_DELAY: u8 = 5;

const UPDATE_SHAPE_ORDER: [BlockDirection; 6] = [
    BlockDirection::West,
    BlockDirection::East,
    BlockDirection::North,
    BlockDirection::South,
    BlockDirection::Down,
    BlockDirection::Up,
];

/// The shape update pass at the end of vanilla `StructureTemplate.placeInWorld`:
/// `updateShapeAtEdge` on every face of the placed volume, then `Block.updateFromNeighbourShapes`
/// on each placed block in placement order.
///
/// Only the blocks of [`update_shape`] change. They are the blocks of the vanilla feature
/// templates whose `updateShape` changes the state.
fn update_shapes<T: GenerationCache>(chunk: &mut T, placed: &[Vector3<i32>]) {
    let Some(min) = placed
        .iter()
        .copied()
        .reduce(|a, b| Vector3::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z)))
    else {
        return;
    };
    let max = placed.iter().copied().fold(min, |a, b| {
        Vector3::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z))
    });
    let size = max.sub(&min).add(&Vector3::new(1, 1, 1));
    let index = |p: Vector3<i32>| ((p.x * size.y + p.y) * size.z + p.z) as usize;
    let mut filled = vec![false; (size.x * size.y * size.z) as usize];
    for pos in placed {
        filled[index(pos.sub(&min))] = true;
    }
    let is_full = |x: i32, y: i32, z: i32| filled[index(Vector3::new(x, y, z))];

    // Vanilla `DiscreteVoxelShape.forAllFaces`: one sweep along Z, then Y, then X.
    let mut faces = Vec::new();
    for (sweep_size, outer, inner, negative, positive) in [
        (
            size.z,
            (size.x, size.y),
            0,
            BlockDirection::North,
            BlockDirection::South,
        ),
        (
            size.y,
            (size.z, size.x),
            1,
            BlockDirection::Down,
            BlockDirection::Up,
        ),
        (
            size.x,
            (size.y, size.z),
            2,
            BlockDirection::West,
            BlockDirection::East,
        ),
    ] {
        let local = |a: i32, b: i32, c: i32| match inner {
            0 => Vector3::new(a, b, c),
            1 => Vector3::new(b, c, a),
            _ => Vector3::new(c, a, b),
        };
        for a in 0..outer.0 {
            for b in 0..outer.1 {
                let mut last_full = false;
                for c in 0..=sweep_size {
                    let full = c != sweep_size && {
                        let p = local(a, b, c);
                        is_full(p.x, p.y, p.z)
                    };
                    if !last_full && full {
                        faces.push((negative, local(a, b, c)));
                    }
                    if last_full && !full {
                        faces.push((positive, local(a, b, c - 1)));
                    }
                    last_full = full;
                }
            }
        }
    }

    for (direction, local) in faces {
        let pos = min.add(&local);
        let neighbor_pos = pos.add(&direction.to_offset());
        let state = GenerationCache::get_block_state(chunk, &pos);
        if let Some(new_state) = update_shape(chunk, state, pos, direction) {
            chunk.set_block_state(&pos, new_state);
        }
        let neighbor = GenerationCache::get_block_state(chunk, &neighbor_pos);
        if let Some(new_neighbor) =
            update_shape(chunk, neighbor, neighbor_pos, direction.opposite())
        {
            chunk.set_block_state(&neighbor_pos, new_neighbor);
        }
    }

    for &pos in placed {
        let old_state = GenerationCache::get_block_state(chunk, &pos);
        let new_state = UPDATE_SHAPE_ORDER
            .iter()
            .fold(old_state, |state, &direction| {
                update_shape(chunk, state, pos, direction).map_or(state, |new| new.id)
            });
        if new_state != old_state {
            chunk.set_block_state(&pos, new_state.to_state());
        }
    }
}

/// Vanilla `BlockState.updateShape` for the blocks of the vanilla feature templates that change
/// state: speleothems (`SpeleothemBlock`) and potent sulfur (`PotentSulfurBlock`). Returns `None`
/// when the state does not change. The block entity changes are not ported.
///
/// Session decision on #208: these blocks update here, at placement, as in vanilla, so a later
/// feature of the same chunk does not change them. The other blocks wait for the post-processing
/// of the full chunk, because their shape code needs the `World`.
fn update_shape<T: GenerationCache>(
    chunk: &mut T,
    state: BlockStateId,
    pos: Vector3<i32>,
    direction: BlockDirection,
) -> Option<&'static BlockState> {
    let block = Block::from_state_id(state);
    let new_state = if block.has_built_in_tag(&tag::Block::MINECRAFT_SPELEOTHEMS) {
        update_speleothem_shape(chunk, block, state, pos, direction)?
    } else if block.id == BlockId::POTENT_SULFUR {
        potent_sulfur_state(chunk, state, pos)
    } else {
        return None;
    };
    (new_state != state).then(|| new_state.to_state())
}

fn speleothem_tip(state: BlockStateId) -> BlockDirection {
    match PointedDripstoneLikeProperties::from_state_id(state).vertical_direction {
        VerticalDirection::Up => BlockDirection::Up,
        VerticalDirection::Down => BlockDirection::Down,
    }
}

/// Vanilla `SpeleothemBlock.isSpeleothemWithDirection`.
fn is_speleothem_with_direction(state: BlockStateId, tip: BlockDirection) -> bool {
    state
        .to_block()
        .has_built_in_tag(&tag::Block::MINECRAFT_SPELEOTHEMS)
        && speleothem_tip(state) == tip
}

/// Vanilla `SpeleothemBlock.updateShape`.
fn update_speleothem_shape<T: GenerationCache>(
    chunk: &mut T,
    block: &'static Block,
    state: BlockStateId,
    pos: Vector3<i32>,
    direction: BlockDirection,
) -> Option<BlockStateId> {
    if state.to_state().is_waterlogged() {
        chunk.schedule_fluid_tick(&pos, &Fluid::WATER, WATER_TICK_DELAY);
    }
    if direction != BlockDirection::Up && direction != BlockDirection::Down {
        return None;
    }
    let tip = speleothem_tip(state);
    if tip == BlockDirection::Down && chunk.has_scheduled_block_tick(&pos, block) {
        return None;
    }
    let base = tip.opposite();
    if direction == base {
        // Vanilla `isValidSpeleothemPlacement`. A speleothem that cannot survive only schedules a
        // tick.
        let behind_state = GenerationCache::get_block_state(chunk, &pos.add(&base.to_offset()));
        let survives = behind_state.to_state().is_side_solid(tip)
            || (is_speleothem_with_direction(behind_state, tip)
                && Block::from_state_id(behind_state) == block);
        if !survives {
            let delay = if tip == BlockDirection::Down { 2 } else { 1 };
            chunk.schedule_block_tick(&pos, block, delay);
            return None;
        }
    }
    let get = |p: Vector3<i32>| GenerationCache::get_block_state(chunk, &p);

    // Vanilla `calculateSpeleothemThickness`.
    let mut properties = PointedDripstoneLikeProperties::from_state_id(state);
    let merge_opposing_tips = properties.thickness == SpeleothemThickness::TipMerge;
    let in_front = get(pos.add(&tip.to_offset()));
    properties.thickness = if is_speleothem_with_direction(in_front, base)
        && Block::from_state_id(in_front) == block
    {
        if !merge_opposing_tips
            && PointedDripstoneLikeProperties::from_state_id(in_front).thickness
                != SpeleothemThickness::TipMerge
        {
            SpeleothemThickness::Tip
        } else {
            SpeleothemThickness::TipMerge
        }
    } else if !is_speleothem_with_direction(in_front, tip) {
        SpeleothemThickness::Tip
    } else {
        let in_front_thickness = PointedDripstoneLikeProperties::from_state_id(in_front).thickness;
        if in_front_thickness == SpeleothemThickness::Tip
            || in_front_thickness == SpeleothemThickness::TipMerge
        {
            SpeleothemThickness::Frustum
        } else if is_speleothem_with_direction(get(pos.add(&base.to_offset())), tip) {
            SpeleothemThickness::Middle
        } else {
            SpeleothemThickness::Base
        }
    };
    Some(properties.to_state_id(block))
}

/// Vanilla `PotentSulfurBlock.validBlockState`, without the countdown reset of the block entity.
fn potent_sulfur_state<T: GenerationCache>(
    chunk: &T,
    state: BlockStateId,
    pos: Vector3<i32>,
) -> BlockStateId {
    let mut properties = PotentSulfurLikeProperties::from_state_id(state);
    let (above_fluid, above_fluid_state) =
        GenerationCache::get_fluid_and_fluid_state(chunk, &pos.add(&Vector3::new(0, 1, 0)));
    let below = pos.add(&Vector3::new(0, -1, 0));
    let below_block = Block::from_state_id(GenerationCache::get_block_state(chunk, &below));
    let (below_fluid, below_fluid_state) =
        GenerationCache::get_fluid_and_fluid_state(chunk, &below);
    let below_is_source_if_fluid = *below_fluid == Fluid::EMPTY || below_fluid_state.is_source;
    properties.potent_sulfur_state =
        if !(*above_fluid == Fluid::WATER && above_fluid_state.is_source) {
            PotentSulfurState::Dry
        } else if below_block
            .id
            .has_tag(tag::Block::MINECRAFT_CAUSES_CONTINUOUS_GEYSER_ERUPTIONS)
            && below_is_source_if_fluid
        {
            PotentSulfurState::Continuous
        } else if below_block
            .id
            .has_tag(tag::Block::MINECRAFT_CAUSES_PERIODIC_GEYSER_ERUPTIONS)
            && below_is_source_if_fluid
        {
            if properties.potent_sulfur_state == PotentSulfurState::Erupting {
                PotentSulfurState::Erupting
            } else {
                PotentSulfurState::Dormant
            }
        } else {
            PotentSulfurState::Wet
        };
    properties.to_state_id(&Block::POTENT_SULFUR)
}

/// Marks the blocks of the shape update pass at the end of vanilla
/// `StructureTemplate.placeInWorld` for post-processing, except the blocks of [`update_shape`].
///
/// Vanilla runs `updateShapeAtEdge` on every face of the placed volume, then
/// `Block.updateFromNeighbourShapes` on each placed block, inside the `WorldGenRegion`. Here the
/// placed blocks and the outside neighbours of the faces get a mark, and the full chunk runs
/// `updateFromNeighbourShapes` and the fluid tick on them. So the update of these blocks also
/// sees the blocks that later features of the same chunks place.
fn mark_shape_updates<T: GenerationCache>(chunk: &mut T, placed: &[Vector3<i32>]) {
    let Some(min) = placed
        .iter()
        .copied()
        .reduce(|a, b| Vector3::new(a.x.min(b.x), a.y.min(b.y), a.z.min(b.z)))
    else {
        return;
    };
    let max = placed.iter().copied().fold(min, |a, b| {
        Vector3::new(a.x.max(b.x), a.y.max(b.y), a.z.max(b.z))
    });
    let size = max.sub(&min).add(&Vector3::new(1, 1, 1));
    let index = |p: Vector3<i32>| ((p.x * size.y + p.y) * size.z + p.z) as usize;
    let mut filled = vec![false; (size.x * size.y * size.z) as usize];
    for pos in placed {
        filled[index(pos.sub(&min))] = true;
    }
    let is_filled = |p: Vector3<i32>| {
        let local = p.sub(&min);
        local.x >= 0
            && local.y >= 0
            && local.z >= 0
            && local.x < size.x
            && local.y < size.y
            && local.z < size.z
            && filled[index(local)]
    };

    // [`update_shapes`] updated these blocks already.
    let updated_at_placement = |chunk: &T, pos: &Vector3<i32>| {
        let block = GenerationCache::get_block_state(chunk, pos).to_block();
        block.has_built_in_tag(&tag::Block::MINECRAFT_SPELEOTHEMS)
            || block.id == BlockId::POTENT_SULFUR
    };
    let mut marked = rustc_hash::FxHashSet::default();
    for &pos in placed {
        if marked.insert(pos) && !updated_at_placement(chunk, &pos) {
            chunk.update_placed_shape(&pos);
        }
    }
    // The faces of vanilla `DiscreteVoxelShape.forAllFaces` are the placed blocks with a
    // neighbour that the template did not place. The placed block is marked above.
    for &pos in placed {
        for direction in BlockDirection::all() {
            let neighbor = pos.add(&direction.to_offset());
            if !is_filled(neighbor)
                && marked.insert(neighbor)
                && !updated_at_placement(chunk, &neighbor)
            {
                chunk.update_placed_shape(&neighbor);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::{Block, BlockId};

    /// The vanilla block position for a template block: `origin + getRotatedOffset` plus the block
    /// rotated around pivot zero (`StructureTemplate.calculateRelativePosition`).
    fn vanilla_pos(
        size: Vector3<i32>,
        origin: Vector3<i32>,
        rotation: Rotation,
        local: Vector3<i32>,
    ) -> Vector3<i32> {
        let (ox, oz) = rotation.rotate_offset(-(size.x / 2), -(size.z / 2));
        let (rx, rz) = rotation.rotate_offset(local.x, local.z);
        Vector3::new(origin.x + ox + rx, origin.y + local.y, origin.z + oz + rz)
    }

    #[test]
    fn corner_matches_vanilla_rotation_around_pivot() {
        let size = Vector3::new(5, 3, 2);
        let origin = Vector3::new(100, 64, -40);
        for rotation in [
            Rotation::None,
            Rotation::Clockwise90,
            Rotation::Rotate180,
            Rotation::CounterClockwise90,
        ] {
            let corner = template_corner(size, origin, rotation);
            for x in 0..size.x {
                for z in 0..size.z {
                    let local = Vector3::new(x, 1, z);
                    let placed = corner + rotation.transform_pos(local, size);
                    assert_eq!(
                        placed,
                        vanilla_pos(size, origin, rotation, local),
                        "{rotation:?} {local:?}"
                    );
                }
            }
        }
    }

    use crate::ProtoChunk;
    use crate::generation::feature::placed_features::tests::empty_chunk;
    use crate::generation::structure::template::processor::{PosRuleTest, ProcessorRule, RuleTest};
    use pumpkin_data::block_properties::WaterLikeProperties;
    use pumpkin_util::random::xoroshiro128::Xoroshiro;
    use pumpkin_util::random::{hash_block_pos, legacy_rand::LegacyRand};

    const ORIGIN: BlockPos = BlockPos(Vector3::new(8, 64, 8));

    fn int_list(values: [i32; 3]) -> NbtTag {
        NbtTag::List(values.into_iter().map(NbtTag::Int).collect())
    }

    fn block_entry(name: &str) -> NbtTag {
        let mut entry = NbtCompound::new();
        entry.put_string("Name", name.to_string());
        NbtTag::Compound(entry)
    }

    /// A template of the given size with one block of state 0 at each position of `blocks`, one
    /// palette per entry of `palettes`, and one entity per entry of `entities` (position and
    /// entity NBT).
    fn template(
        size: [i32; 3],
        palettes: &[&str],
        blocks: &[[i32; 3]],
        entities: &[([f64; 3], NbtCompound)],
    ) -> StructureTemplate {
        let mut nbt = NbtCompound::new();
        nbt.put("size", int_list(size));
        nbt.put(
            "palettes",
            NbtTag::List(
                palettes
                    .iter()
                    .map(|name| NbtTag::List(vec![block_entry(name)]))
                    .collect(),
            ),
        );
        nbt.put(
            "blocks",
            NbtTag::List(
                blocks
                    .iter()
                    .map(|pos| {
                        let mut block = NbtCompound::new();
                        block.put("pos", int_list(*pos));
                        block.put_int("state", 0);
                        NbtTag::Compound(block)
                    })
                    .collect(),
            ),
        );
        nbt.put(
            "entities",
            NbtTag::List(
                entities
                    .iter()
                    .map(|(pos, entity_nbt)| {
                        let mut entity = NbtCompound::new();
                        entity.put(
                            "pos",
                            NbtTag::List(pos.iter().copied().map(NbtTag::Double).collect()),
                        );
                        entity.put("blockPos", int_list(pos.map(|v| v.floor() as i32)));
                        entity.put("nbt", NbtTag::Compound(entity_nbt.clone()));
                        NbtTag::Compound(entity)
                    })
                    .collect(),
            ),
        );
        StructureTemplate::from_nbt_compound(&nbt).unwrap()
    }

    fn xoroshiro(seed: u64) -> RandomGenerator {
        RandomGenerator::Xoroshiro(Xoroshiro::from_seed(seed))
    }

    fn rule_processor(
        input: RuleTest,
        position: PosRuleTest,
        output: &'static Block,
    ) -> StructureProcessor {
        StructureProcessor::Rule(vec![ProcessorRule {
            position_predicate: position,
            input_predicate: input,
            location_predicate: RuleTest::AlwaysTrue,
            output_state: output.default_state,
            block_entity_modifier: None,
        }])
    }

    /// The first two floats of vanilla `RandomSource.create(Mth.getSeed(pos))`.
    fn position_floats(pos: Vector3<i32>) -> (f32, f32) {
        let mut random = LegacyRand::from_seed(hash_block_pos(pos.x, pos.y, pos.z) as u64);
        (random.next_f32(), random.next_f32())
    }

    /// Places a one block stone template at each position of a 16 x 16 layer and compares the
    /// placed block with `expected` of the two position floats.
    fn check_rule_layer(
        processors: &[StructureProcessor],
        expected: impl Fn(f32, f32) -> BlockId,
        distinguishing: impl Fn(f32, f32) -> bool,
    ) {
        let template = template([1, 1, 1], &["minecraft:stone"], &[[0, 0, 0]], &[]);
        let mut chunk = empty_chunk();
        let mut distinguishing_positions = 0;
        for x in 0..16 {
            for z in 0..16 {
                let origin = BlockPos(Vector3::new(x, 64, z));
                let mut random = xoroshiro(0);
                assert!(place(
                    &mut chunk,
                    &template,
                    Rotation::None,
                    processors,
                    &mut random,
                    origin
                ));
                let (first, second) = position_floats(origin.0);
                distinguishing_positions += usize::from(distinguishing(first, second));
                assert_eq!(
                    GenerationCache::get_block_state(&chunk, &origin.0).to_block_id(),
                    expected(first, second),
                    "{origin:?}: floats {first} {second}"
                );
            }
        }
        assert!(
            distinguishing_positions > 0,
            "no position tells the readings apart"
        );
    }

    #[test]
    fn each_rule_processor_draws_from_a_new_position_random() {
        // Vanilla `RuleProcessor.processBlock` makes `RandomSource.create(Mth.getSeed(pos))`
        // for each processor: the second processor draws the first float again.
        let processors = [
            rule_processor(
                RuleTest::RandomBlockMatch {
                    block: BlockId::STONE,
                    probability: 0.0,
                },
                PosRuleTest::AlwaysTrue,
                &Block::GOLD_BLOCK,
            ),
            rule_processor(
                RuleTest::RandomBlockMatch {
                    block: BlockId::STONE,
                    probability: 0.5,
                },
                PosRuleTest::AlwaysTrue,
                &Block::DIAMOND_BLOCK,
            ),
        ];
        check_rule_layer(
            &processors,
            |first, _| {
                if first < 0.5 {
                    BlockId::DIAMOND_BLOCK
                } else {
                    BlockId::STONE
                }
            },
            |first, second| (first < 0.5) != (second < 0.5),
        );
    }

    #[test]
    fn rule_tests_input_then_location_then_position() {
        // Vanilla `ProcessorRule.test`: the input predicate draws the first float and the
        // position predicate the second.
        let processors = [rule_processor(
            RuleTest::RandomBlockMatch {
                block: BlockId::STONE,
                probability: 0.9,
            },
            PosRuleTest::LinearPos {
                min_dist: 0,
                max_dist: 1000,
                min_chance: 0.1,
                max_chance: 0.1,
            },
            &Block::DIAMOND_BLOCK,
        )];
        let vanilla = |first: f32, second: f32| first < 0.9 && second <= 0.1;
        check_rule_layer(
            &processors,
            |first, second| {
                if vanilla(first, second) {
                    BlockId::DIAMOND_BLOCK
                } else {
                    BlockId::STONE
                }
            },
            |first, second| vanilla(first, second) != (first <= 0.1 && second < 0.9),
        );
    }

    #[test]
    fn places_the_drawn_palette() {
        // Vanilla `StructurePlaceSettings.getRandomPalette`: `nextInt(palettes)` of the feature
        // random picks the palette.
        let template = template(
            [1, 1, 1],
            &["minecraft:stone", "minecraft:dirt"],
            &[[0, 0, 0]],
            &[],
        );
        let mut seen = [false; 2];
        for seed in 0..16 {
            let mut expected_random = xoroshiro(seed);
            let palette_index = expected_random.next_bounded_i32(2) as usize;
            seen[palette_index] = true;

            let mut chunk = empty_chunk();
            let mut random = xoroshiro(seed);
            assert!(place(
                &mut chunk,
                &template,
                Rotation::None,
                &[],
                &mut random,
                ORIGIN
            ));
            let placed = GenerationCache::get_block_state(&chunk, &ORIGIN.0).to_block_id();
            let expected = [BlockId::STONE, BlockId::DIRT][palette_index];
            assert_eq!(placed, expected, "seed {seed}");
            assert_eq!(
                random.next_i32(),
                expected_random.next_i32(),
                "seed {seed}: random"
            );
        }
        assert_eq!(seen, [true, true]);
    }

    #[test]
    fn block_rot_draws_from_the_feature_random() {
        // Vanilla `TemplateFeature.place` calls `setRandom(random)`, so `BlockRotProcessor` takes
        // `nextFloat()` of the feature random for each block, in template block order, after the
        // palette draw.
        let blocks: Vec<[i32; 3]> = (0..4)
            .flat_map(|x| (0..4).map(move |z| [x, 0, z]))
            .collect();
        let template = template([4, 1, 4], &["minecraft:stone"], &blocks, &[]);
        let processors = [StructureProcessor::BlockRot {
            integrity: 0.5,
            rottable_blocks: None,
        }];
        let corner = template_corner(template.size, ORIGIN.0, Rotation::None);
        for seed in 0..4 {
            let mut expected_random = xoroshiro(seed);
            expected_random.next_bounded_i32(1);
            let expected: Vec<(Vector3<i32>, bool)> = template.palettes[0]
                .blocks()
                .iter()
                .map(|block| (corner.add(&block.pos), expected_random.next_f32() <= 0.5))
                .collect();
            assert!(expected.iter().any(|(_, kept)| *kept));
            assert!(expected.iter().any(|(_, kept)| !*kept));

            let mut chunk = empty_chunk();
            let mut random = xoroshiro(seed);
            assert!(place(
                &mut chunk,
                &template,
                Rotation::None,
                &processors,
                &mut random,
                ORIGIN
            ));
            for (pos, kept) in expected {
                let placed = GenerationCache::get_block_state(&chunk, &pos).to_block_id();
                let expected = if kept { BlockId::STONE } else { BlockId::AIR };
                assert_eq!(placed, expected, "seed {seed} {pos:?}");
            }
            assert_eq!(
                random.next_i32(),
                expected_random.next_i32(),
                "seed {seed}: random"
            );
        }
    }

    fn placed_entities(chunk: &mut ProtoChunk) -> Vec<NbtCompound> {
        chunk
            .take_pending_structure_entities()
            .into_iter()
            .map(|(nbt, finalize)| {
                // Vanilla `TemplateFeature` leaves `finalizeEntities` false: the entity keeps
                // its saved equipment.
                assert!(!finalize, "template feature entity runs finalizeSpawn");
                nbt
            })
            .collect()
    }

    #[test]
    fn places_template_entities() {
        // Vanilla `addEntitiesToWorld`: `Pos` is the placed position plus
        // `StructureTemplate.transform(Vec3)` around pivot zero, `UUID` is removed, and the yaw
        // turns with the rotation.
        let mut entity = NbtCompound::new();
        entity.put_string("id", "minecraft:armor_stand".to_string());
        entity.put("UUID", NbtTag::IntArray(vec![1, 2, 3, 4]));
        entity.put(
            "Rotation",
            NbtTag::List(vec![NbtTag::Float(10.0), NbtTag::Float(0.0)]),
        );
        let local = [1.25, 0.5, 0.75];
        let template = template(
            [3, 2, 2],
            &["minecraft:stone"],
            &[[0, 0, 0]],
            &[(local, entity)],
        );
        for (rotation, yaw_turn) in [
            (Rotation::None, 0.0),
            (Rotation::Clockwise90, 90.0),
            (Rotation::Rotate180, 180.0),
            (Rotation::CounterClockwise90, 270.0),
        ] {
            let (ox, oz) = rotation.rotate_offset(-(template.size.x / 2), -(template.size.z / 2));
            let base = (f64::from(ORIGIN.0.x + ox), f64::from(ORIGIN.0.z + oz));
            let (x, z) = (local[0], local[2]);
            let (rx, rz) = match rotation {
                Rotation::None => (x, z),
                Rotation::Clockwise90 => (1.0 - z, x),
                Rotation::Rotate180 => (1.0 - x, 1.0 - z),
                Rotation::CounterClockwise90 => (z, 1.0 - x),
            };
            let expected = [base.0 + rx, f64::from(ORIGIN.0.y) + local[1], base.1 + rz];

            let mut chunk = empty_chunk();
            let mut random = xoroshiro(1);
            assert!(place(
                &mut chunk,
                &template,
                rotation,
                &[],
                &mut random,
                ORIGIN
            ));
            let entities = placed_entities(&mut chunk);
            assert_eq!(entities.len(), 1, "{rotation:?}");
            let nbt = &entities[0];
            let pos: Vec<f64> = nbt
                .get_list("Pos")
                .unwrap()
                .iter()
                .map(|v| v.extract_double().unwrap())
                .collect();
            assert_eq!(pos, expected, "{rotation:?}");
            assert!(nbt.get("UUID").is_none(), "{rotation:?}");
            let yaw = nbt.get_list("Rotation").unwrap()[0]
                .extract_float()
                .unwrap();
            assert!(
                (yaw - (10.0 + yaw_turn)).abs() < 1e-4,
                "{rotation:?}: yaw {yaw}"
            );
        }
    }

    /// A one palette template with one block per entry: the block name and its position.
    fn mixed_template(size: [i32; 3], blocks: &[(&str, [i32; 3])]) -> StructureTemplate {
        let mut nbt = NbtCompound::new();
        nbt.put("size", int_list(size));
        nbt.put(
            "palettes",
            NbtTag::List(vec![NbtTag::List(
                blocks.iter().map(|(name, _)| block_entry(name)).collect(),
            )]),
        );
        nbt.put(
            "blocks",
            NbtTag::List(
                blocks
                    .iter()
                    .enumerate()
                    .map(|(state, (_, pos))| {
                        let mut block = NbtCompound::new();
                        block.put("pos", int_list(*pos));
                        block.put_int("state", state as i32);
                        NbtTag::Compound(block)
                    })
                    .collect(),
            ),
        );
        nbt.put("entities", NbtTag::List(Vec::new()));
        StructureTemplate::from_nbt_compound(&nbt).unwrap()
    }

    fn water(level: u8) -> &'static BlockState {
        WaterLikeProperties { level }
            .to_state_id(&Block::WATER)
            .to_state()
    }

    fn set(chunk: &mut ProtoChunk, pos: Vector3<i32>, state: &BlockState) {
        GenerationCache::set_block_state(chunk, &pos, state);
    }

    fn place_at_origin(
        chunk: &mut ProtoChunk,
        template: &StructureTemplate,
        processors: &[StructureProcessor],
    ) {
        assert!(place(
            chunk,
            template,
            Rotation::None,
            processors,
            &mut xoroshiro(0),
            ORIGIN
        ));
    }

    fn has_fluid_tick(chunk: &ProtoChunk, pos: Vector3<i32>, fluid: &Fluid) -> bool {
        chunk
            .fluid_ticks
            .iter()
            .any(|tick| tick.position.0 == pos && tick.value.id == fluid.id)
    }

    #[test]
    fn waterlogs_only_in_a_water_source() {
        // Vanilla `SimpleWaterloggedBlock.placeLiquid` needs `fluidState.is(Fluids.WATER)`, a
        // source. It schedules the water tick.
        let template = template([1, 1, 1], &["minecraft:oak_fence"], &[[0, 0, 0]], &[]);
        for (level, waterlogged) in [(0, true), (3, false), (8, false)] {
            let mut chunk = empty_chunk();
            set(&mut chunk, ORIGIN.0, water(level));
            place_at_origin(&mut chunk, &template, &[]);
            let state = GenerationCache::get_block_state(&chunk, &ORIGIN.0);
            assert_eq!(state.to_block_id(), BlockId::OAK_FENCE, "level {level}");
            assert_eq!(state.is_waterlogged(), waterlogged, "level {level}");
            assert_eq!(
                has_fluid_tick(&chunk, ORIGIN.0, &Fluid::WATER),
                waterlogged,
                "level {level}"
            );
        }
    }

    #[test]
    fn waterlogging_runs_after_the_processors() {
        // Vanilla reads the processed state: a rule processor that turns stone into stairs in a
        // water source gives waterlogged stairs.
        let template = template([1, 1, 1], &["minecraft:stone"], &[[0, 0, 0]], &[]);
        let processors = [rule_processor(
            RuleTest::BlockMatch(BlockId::STONE),
            PosRuleTest::AlwaysTrue,
            &Block::OAK_STAIRS,
        )];
        let mut chunk = empty_chunk();
        set(&mut chunk, ORIGIN.0, water(0));
        place_at_origin(&mut chunk, &template, &processors);
        let state = GenerationCache::get_block_state(&chunk, &ORIGIN.0);
        assert_eq!(state.to_block_id(), BlockId::OAK_STAIRS);
        assert!(state.is_waterlogged());
    }

    #[test]
    fn fills_from_a_neighbor_source_the_template_did_not_place() {
        // Vanilla `toFill`: a waterloggable block placed out of a source takes the source of a
        // neighbor (up, north, east, south, west) unless the template placed that source.
        let fence_only = template([1, 1, 1], &["minecraft:oak_fence"], &[[0, 0, 0]], &[]);
        let mut chunk = empty_chunk();
        let south = ORIGIN.0.add(&Vector3::new(0, 0, 1));
        set(&mut chunk, south, water(0));
        place_at_origin(&mut chunk, &fence_only, &[]);
        assert!(GenerationCache::get_block_state(&chunk, &ORIGIN.0).is_waterlogged());

        let below = ORIGIN.0.add(&Vector3::new(0, -1, 0));
        let mut chunk = empty_chunk();
        set(&mut chunk, below, water(0));
        place_at_origin(&mut chunk, &fence_only, &[]);
        assert!(
            !GenerationCache::get_block_state(&chunk, &ORIGIN.0).is_waterlogged(),
            "toFill does not look down"
        );

        // The template places the fence and the water south of it: the water is locked.
        let fence_and_water = mixed_template(
            [1, 1, 2],
            &[
                ("minecraft:oak_fence", [0, 0, 0]),
                ("minecraft:water", [0, 0, 1]),
            ],
        );
        let corner = template_corner(fence_and_water.size, ORIGIN.0, Rotation::None);
        let mut chunk = empty_chunk();
        place_at_origin(&mut chunk, &fence_and_water, &[]);
        let fence = GenerationCache::get_block_state(&chunk, &corner);
        assert_eq!(fence.to_block_id(), BlockId::OAK_FENCE);
        assert!(!fence.is_waterlogged());
    }

    fn marked(chunk: &ProtoChunk) -> Vec<Vector3<i32>> {
        chunk
            .post_processing
            .positions(chunk.x, chunk.z, i32::from(chunk.bottom_y()) >> 4)
            .map(|pos| pos.0)
            .collect()
    }

    #[test]
    fn marks_the_placed_blocks_and_their_outside_neighbours() {
        // Vanilla `placeInWorld` updates the placed blocks and, in `updateShapeAtEdge`, the
        // neighbours across each face of the placed volume. Each one gets one mark.
        let template = mixed_template(
            [2, 1, 1],
            &[
                ("minecraft:oak_fence", [0, 0, 0]),
                ("minecraft:oak_stairs", [1, 0, 0]),
            ],
        );
        let corner = template_corner(template.size, ORIGIN.0, Rotation::None);
        let mut chunk = empty_chunk();
        place_at_origin(&mut chunk, &template, &[]);
        let marks = marked(&chunk);
        let mut expected = vec![corner, corner.add(&Vector3::new(1, 0, 0))];
        for placed in expected.clone() {
            for direction in BlockDirection::all() {
                let neighbor = placed.add(&direction.to_offset());
                if !expected.contains(&neighbor) {
                    expected.push(neighbor);
                }
            }
        }
        assert_eq!(marks.len(), expected.len(), "{marks:?}");
        for pos in expected {
            assert!(marks.contains(&pos), "{pos:?} is not marked");
        }
        // The fence keeps the template state until the full chunk updates it.
        let fence = GenerationCache::get_block_state(&chunk, &corner);
        assert_eq!(fence, Block::OAK_FENCE.default_state.id);
    }

    #[test]
    fn speleothems_and_potent_sulfur_update_at_placement() {
        // Session decision on #208: the template updates speleothems and potent sulfur at
        // placement, as vanilla `placeInWorld` does, so a later feature does not change them.
        // Two spikes on stone: vanilla `calculateSpeleothemThickness` makes the lower one a
        // frustum. Potent sulfur under a water source is wet.
        use pumpkin_data::block_properties::{
            PointedDripstoneLikeProperties, PotentSulfurLikeProperties, PotentSulfurState,
            SpeleothemThickness,
        };
        let template = mixed_template(
            [2, 3, 1],
            &[
                ("minecraft:stone", [0, 0, 0]),
                ("minecraft:sulfur_spike", [0, 1, 0]),
                ("minecraft:sulfur_spike", [0, 2, 0]),
                ("minecraft:potent_sulfur", [1, 0, 0]),
                ("minecraft:water", [1, 1, 0]),
            ],
        );
        let corner = template_corner(template.size, ORIGIN.0, Rotation::None);
        let mut chunk = empty_chunk();
        place_at_origin(&mut chunk, &template, &[]);
        let at =
            |x, y| GenerationCache::get_block_state(&chunk, &corner.add(&Vector3::new(x, y, 0)));
        let thickness = |y| PointedDripstoneLikeProperties::from_state_id(at(0, y)).thickness;
        assert_eq!(thickness(1), SpeleothemThickness::Frustum);
        assert_eq!(thickness(2), SpeleothemThickness::Tip);
        assert_eq!(
            PotentSulfurLikeProperties::from_state_id(at(1, 0)).potent_sulfur_state,
            PotentSulfurState::Wet
        );
        let marks = marked(&chunk);
        for (x, y) in [(0, 1), (0, 2), (1, 0)] {
            let pos = corner.add(&Vector3::new(x, y, 0));
            assert!(!marks.contains(&pos), "{pos:?} is marked");
        }
        assert!(marks.contains(&corner), "the stone is not marked");
    }

    /// Places one entity at the template origin with `rotation` and returns its placed NBT.
    fn placed_entity(entity: NbtCompound, rotation: Rotation) -> NbtCompound {
        let template = template(
            [1, 1, 1],
            &["minecraft:stone"],
            &[[0, 0, 0]],
            &[([0.5, 0.5, 0.5], entity)],
        );
        let mut chunk = empty_chunk();
        let mut random = xoroshiro(1);
        assert!(place(
            &mut chunk,
            &template,
            rotation,
            &[],
            &mut random,
            ORIGIN
        ));
        let mut entities = placed_entities(&mut chunk);
        assert_eq!(entities.len(), 1, "{rotation:?}");
        entities.remove(0)
    }

    fn yaw(nbt: &NbtCompound) -> f32 {
        nbt.get_list("Rotation").unwrap()[0]
            .extract_float()
            .unwrap()
    }

    #[test]
    fn hanging_entities_turn_their_facing() {
        // Vanilla `HangingEntity.rotate` turns the facing (`getClockWise` for `CLOCKWISE_90`), and
        // `addEntitiesToWorld` stores `rotate + mirror(NONE) - getYRot` with the yaw that
        // `setDirection` gave the facing. Expected values from that algorithm, for a facing of
        // north (`Facing` 2, `facing` 2): east is yaw 270 and the stored yaw is
        // `wrap(270) + 270 + wrap(270) - 270 = -180`; north stays yaw 180 and the stored yaw is
        // `wrap(180) + wrap(180) - 180 = -540`.
        let cases = [
            (Rotation::None, 2, 2, -540.0),
            (Rotation::Clockwise90, 5, 3, -180.0),
            (Rotation::Rotate180, 3, 0, 180.0),
            (Rotation::CounterClockwise90, 4, 1, 180.0),
        ];
        for (rotation, frame_facing, painting_facing, expected_yaw) in cases {
            let mut frame = NbtCompound::new();
            frame.put_string("id", "minecraft:item_frame".to_string());
            frame.put_byte("Facing", 2);
            frame.put(
                "Rotation",
                NbtTag::List(vec![NbtTag::Float(180.0), NbtTag::Float(0.0)]),
            );
            let frame = placed_entity(frame, rotation);
            assert_eq!(frame.get_byte("Facing"), Some(frame_facing), "{rotation:?}");
            assert!((yaw(&frame) - expected_yaw).abs() < 1e-4, "{rotation:?}");

            let mut painting = NbtCompound::new();
            painting.put_string("id", "minecraft:painting".to_string());
            painting.put_byte("facing", 2);
            let painting = placed_entity(painting, rotation);
            assert_eq!(
                painting.get_byte("facing"),
                Some(painting_facing),
                "{rotation:?}"
            );
            assert!((yaw(&painting) - expected_yaw).abs() < 1e-4, "{rotation:?}");
        }

        // A frame on the floor keeps its facing; `setDirection` sets yaw 0 before the turn.
        let mut floor_frame = NbtCompound::new();
        floor_frame.put_string("id", "minecraft:glow_item_frame".to_string());
        floor_frame.put_byte("Facing", 1);
        let floor_frame = placed_entity(floor_frame, Rotation::Clockwise90);
        assert_eq!(floor_frame.get_byte("Facing"), Some(1));
        assert!((yaw(&floor_frame) - 270.0).abs() < 1e-4);
    }

    fn pitch(nbt: &NbtCompound) -> f32 {
        nbt.get_list("Rotation").unwrap()[1]
            .extract_float()
            .unwrap()
    }

    #[test]
    fn hanging_entities_read_the_facing_as_vanilla() {
        // Vanilla reads the facing with `Codec.BYTE`, which takes any number tag as a Java
        // `byte`, then `Direction.from3DDataValue` or `from2DDataValue`, which index with
        // `abs(value % length)`. `ItemFrame.setDirection` sets the pitch from the facing.
        let frame = |facing: NbtTag, rotation| {
            let mut nbt = NbtCompound::new();
            nbt.put_string("id", "minecraft:item_frame".to_string());
            nbt.put("Facing", facing);
            nbt.put(
                "Rotation",
                NbtTag::List(vec![NbtTag::Float(0.0), NbtTag::Float(30.0)]),
            );
            placed_entity(nbt, rotation)
        };
        // Int 8 is north (`abs(8 % 6)` is 2); clockwise it faces east, yaw -180 as above.
        let placed = frame(NbtTag::Int(8), Rotation::Clockwise90);
        assert_eq!(placed.get_byte("Facing"), Some(5));
        assert!((yaw(&placed) - -180.0).abs() < 1e-4, "yaw {}", yaw(&placed));
        assert_eq!(pitch(&placed), 0.0);
        // Byte -4 is west; clockwise it faces north: `2 * wrap(180) + 270 - 180`.
        let placed = frame(NbtTag::Byte(-4), Rotation::Clockwise90);
        assert_eq!(placed.get_byte("Facing"), Some(2));
        assert!((yaw(&placed) - -270.0).abs() < 1e-4, "yaw {}", yaw(&placed));
        // Byte 7 is up: the facing stays, yaw 0 before the turn and pitch -90.
        let placed = frame(NbtTag::Byte(7), Rotation::None);
        assert_eq!(yaw(&placed), 0.0);
        assert_eq!(pitch(&placed), -90.0);
        let placed = frame(NbtTag::Byte(0), Rotation::None);
        assert_eq!(pitch(&placed), 90.0);

        let painting = |facing: NbtTag, rotation| {
            let mut nbt = NbtCompound::new();
            nbt.put_string("id", "minecraft:painting".to_string());
            nbt.put("facing", facing);
            placed_entity(nbt, rotation)
        };
        // Int 6 is north (`abs(6 % 4)` is 2); clockwise it faces east.
        assert_eq!(
            painting(NbtTag::Int(6), Rotation::Clockwise90).get_byte("facing"),
            Some(3)
        );
        // Byte -1 is west (`abs(-1 % 4)` is 1).
        assert_eq!(
            painting(NbtTag::Byte(-1), Rotation::None).get_byte("facing"),
            Some(1)
        );
    }

    #[test]
    fn entity_pitch_is_clamped_as_vanilla() {
        // Vanilla `Entity.setXRot`: `clamp(xRot % 360, -90, 90)`.
        for (stored, expected) in [(100.0, 90.0), (-450.0, -90.0), (400.0, 40.0), (5.0, 5.0)] {
            let mut zombie = NbtCompound::new();
            zombie.put_string("id", "minecraft:zombie".to_string());
            zombie.put(
                "Rotation",
                NbtTag::List(vec![NbtTag::Float(0.0), NbtTag::Float(stored)]),
            );
            let placed = placed_entity(zombie, Rotation::None);
            assert_eq!(pitch(&placed), expected, "pitch {stored}");
        }
    }

    #[test]
    fn entity_yaw_wraps_before_the_turn() {
        // Vanilla `Entity.rotate`: `wrapDegrees(200) + 90 = -70`, and `mirror(NONE) - getYRot`
        // adds `-160 - 200`.
        let mut zombie = NbtCompound::new();
        zombie.put_string("id", "minecraft:zombie".to_string());
        zombie.put(
            "Rotation",
            NbtTag::List(vec![NbtTag::Float(200.0), NbtTag::Float(5.0)]),
        );
        let zombie = placed_entity(zombie, Rotation::Clockwise90);
        assert!((yaw(&zombie) - -430.0).abs() < 1e-4, "yaw {}", yaw(&zombie));
        let pitch = zombie.get_list("Rotation").unwrap()[1].extract_float();
        assert_eq!(pitch, Some(5.0));
    }

    #[test]
    fn zero_weight_template_is_never_picked() {
        const ROTATIONS: &[Rotation] = &[Rotation::None];
        let templates = [
            TemplateEntry {
                id: "never",
                rotations: ROTATIONS,
                weight: 0,
            },
            TemplateEntry {
                id: "always",
                rotations: ROTATIONS,
                weight: 3,
            },
        ];
        for seed in 0..32 {
            assert_eq!(
                pick_entry(&templates, &mut xoroshiro(seed)).unwrap().id,
                "always"
            );
        }
        assert!(pick_entry(&templates[..1], &mut xoroshiro(0)).is_none());
    }
}
