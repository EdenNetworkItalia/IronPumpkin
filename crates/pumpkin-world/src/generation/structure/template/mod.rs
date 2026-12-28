//! NBT Structure Template System
//!
//! This module provides functionality for loading and placing Minecraft structure
//! templates from `.nbt` files. This enables exact vanilla structure matching and
//! dramatically simplifies implementing structures like igloos, shipwrecks, villages, etc.
//!
//! # Architecture
//!
//! - [`StructureTemplate`]: Represents a loaded NBT template with size, palette, and blocks
//! - [`TemplatePiece`]: A structure piece that places blocks from a template
//! - [`Rotation`] and [`Mirror`]: Transform positions and block properties
//! - [`TemplateCache`]: Lazy-loading cache for embedded template files
//!
//! # Example Usage
//!
//! ```ignore
//! use pumpkin_world::generation::structure::template::{TemplateCache, TemplatePiece};
//! use pumpkin_data::Rotation;
//!
//! // Load a template from the cache
//! let template = TemplateCache::get("igloo/top").expect("Template not found");
//!
//! // Create a piece to place the template
//! let piece = TemplatePiece::new(template, rotation, mirror, position);
//! ```

mod block_state_resolver;
mod cache;
pub mod processor;
mod structure_template;
mod template_piece;

use pumpkin_data::BlockStateId;
use pumpkin_data::Mirror;
use pumpkin_data::Rotation;
use pumpkin_data::block_properties::{
    CampfireLikeProperties, CandleLikeProperties, SlabType, WhiteWoolSlabLikeProperties,
};
use pumpkin_data::fluid::Fluid;
use pumpkin_data::{BlockDirection, BlockId};
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::HeightMap;
use pumpkin_util::math::vector3::Vector3;
use pumpkin_util::random::{
    RandomDeriverImpl, RandomGenerator, RandomImpl, hash_block_pos, legacy_rand::LegacyRand,
};

pub use block_state_resolver::BlockStateResolver;
pub use cache::{
    TemplateCache, all_embedded_datapack_names, all_pool_names, all_structure_names,
    all_template_names, get_template, global_cache,
};
pub use processor::{
    StructureProcessor, clear_dynamic_processors, load_processor_list,
    register_dynamic_processor_list,
};
pub use pumpkin_data::{BlockState, Mirror as BlockMirror, Rotation as BlockRotation};
pub use structure_template::{
    JigsawBlockInfo, Palette, PaletteEntry, SimplePalette, StructureBlockInfo, StructureEntityInfo,
    StructurePlaceSettings, StructureTemplate, TemplateBlock, TemplateEntity,
};
pub use template_piece::{TemplatePiece, add_template_save_data};

/// Abstraction over block placement, implemented by both [`ProtoChunk`] (worldgen) and
/// [`WorldBlockPlacer`] (live `/place template` command).
pub trait BlockPlacer {
    fn get_block_state(&self, pos: &Vector3<i32>) -> BlockStateId;
    fn set_block_state(&mut self, pos: &Vector3<i32>, state: &BlockState);
    fn add_block_entity(&mut self, nbt: NbtCompound);
    /// Vanilla `LevelAccessor.scheduleTick` for a fluid. The default drops the tick.
    fn schedule_fluid_tick(
        &mut self,
        _pos: &Vector3<i32>,
        _fluid: &'static pumpkin_data::fluid::Fluid,
        _delay: u8,
    ) {
    }
    fn add_template_entity(&mut self, _nbt: NbtCompound, _finalize: bool) {}
    /// The first free y above the heightmap column, like vanilla `LevelReader.getHeight`, or
    /// `None` if this placer has no such heightmap.
    fn get_height(&self, heightmap: HeightMap, x: i32, z: i32) -> Option<i32>;
}

/// What vanilla `CappedProcessor.finalizeProcessing` makes its random from: the seed of the
/// level (`ServerLevel.getSeed`) and the `position` that `StructureTemplate.placeInWorld` gets.
#[derive(Clone, Copy, Debug)]
pub struct CappedRandom {
    pub world_seed: i64,
    pub position: Vector3<i32>,
}

/// Places a template at a world origin with an un-rotated XZ offset.
///
/// All rotation is handled internally:
/// - The offset is rotated to position the template correctly
/// - Block positions within the template are rotated
/// - Directional block properties (facing, axis, etc.) are rotated
/// - Block entities are created from template NBT data
///
/// `origin` is the base world position (x, y, z).
/// `offset` is the un-rotated XZ offset from origin (`x_offset`, `z_offset`) - rotation is applied automatically.
#[allow(clippy::too_many_arguments)]
pub fn place_template(
    placer: &mut impl BlockPlacer,
    template: &StructureTemplate,
    origin: Vector3<i32>,
    offset: (i32, i32),
    rotation: Rotation,
    skip_air: bool,
    apply_waterlogging: bool,
    processors: &[StructureProcessor],
    chunk_box: Option<&pumpkin_util::math::block_box::BlockBox>,
    capped_random: CappedRandom,
    random: &mut RandomGenerator,
) {
    place_template_with_options(
        placer,
        template,
        origin,
        offset,
        rotation,
        skip_air,
        apply_waterlogging,
        processors,
        chunk_box,
        false,
        capped_random,
        random,
    );
}

#[allow(clippy::too_many_arguments, clippy::too_many_lines)]
pub fn place_template_with_options(
    placer: &mut impl BlockPlacer,
    template: &StructureTemplate,
    origin: Vector3<i32>,
    offset: (i32, i32),
    rotation: Rotation,
    skip_air: bool,
    apply_waterlogging: bool,
    processors: &[StructureProcessor],
    chunk_box: Option<&pumpkin_util::math::block_box::BlockBox>,
    keep_jigsaws: bool,
    capped_random: CappedRandom,
    random: &mut RandomGenerator,
) {
    let blocks = template.blocks.iter().map(|block| {
        (
            block.pos,
            &template.palette[block.state as usize],
            block.nbt.as_ref(),
        )
    });
    place_blocks(
        placer,
        blocks,
        template.size,
        origin,
        offset,
        rotation,
        BlockFlags {
            skip_air,
            apply_waterlogging,
            keep_jigsaws,
            settings_random: false,
        },
        processors,
        chunk_box,
        random,
        Some(capped_random),
    );
}

/// Places one palette of a template with a placement random, as vanilla `placeInWorld` does.
///
/// Vanilla `StructurePlaceSettings.setRandom` is set: the processors `block_rot` and `block_age`
/// and the loot seeds of the containers draw from `random`. Air is placed, waterlogging applies,
/// and no bounding box clips the template.
pub fn place_template_palette_with_random(
    placer: &mut impl BlockPlacer,
    template: &StructureTemplate,
    palette_index: usize,
    origin: Vector3<i32>,
    rotation: Rotation,
    processors: &[StructureProcessor],
    random: &mut RandomGenerator,
) {
    let blocks = template.palettes[palette_index]
        .blocks()
        .iter()
        .map(|block| (block.pos, &block.state, block.nbt.as_ref()));
    place_blocks(
        placer,
        blocks,
        template.size,
        origin,
        (0, 0),
        rotation,
        BlockFlags {
            skip_air: false,
            apply_waterlogging: true,
            keep_jigsaws: false,
            settings_random: true,
        },
        processors,
        None,
        random,
        None,
    );
}

#[derive(Clone, Copy)]
struct BlockFlags {
    skip_air: bool,
    apply_waterlogging: bool,
    keep_jigsaws: bool,
    /// Vanilla `StructurePlaceSettings.setRandom`: the processors draw from the placement random.
    settings_random: bool,
}

/// A template block after the processors ran, ready to place.
struct ProcessedBlock {
    pos: Vector3<i32>,
    state: &'static BlockState,
    nbt: Option<NbtCompound>,
}

/// Vanilla `RandomizableContainer` block entities: their template NBT gets a new
/// `LootTableSeed` from the placement random.
pub(crate) fn is_randomizable_container(block: &pumpkin_data::Block) -> bool {
    use pumpkin_data::BlockId;
    matches!(
        block.id,
        BlockId::CHEST
            | BlockId::TRAPPED_CHEST
            | BlockId::BARREL
            | BlockId::DECORATED_POT
            | BlockId::CRAFTER
            | BlockId::HOPPER
            | BlockId::DISPENSER
            | BlockId::DROPPER
    ) || block
        .id
        .has_tag(pumpkin_data::tag::Block::MINECRAFT_COPPER_CHESTS)
        || block
            .id
            .has_tag(pumpkin_data::tag::Block::MINECRAFT_SHULKER_BOXES)
}

#[expect(clippy::too_many_arguments)]
fn place_blocks<'a>(
    placer: &mut impl BlockPlacer,
    blocks: impl Iterator<Item = (Vector3<i32>, &'a PaletteEntry, Option<&'a NbtCompound>)>,
    size: Vector3<i32>,
    origin: Vector3<i32>,
    offset: (i32, i32),
    rotation: Rotation,
    flags: BlockFlags,
    processors: &[StructureProcessor],
    chunk_box: Option<&pumpkin_util::math::block_box::BlockBox>,
    random: &mut RandomGenerator,
    capped_random: Option<CappedRandom>,
) {
    let (rotated_ox, rotated_oz) = rotation.rotate_offset(offset.0, offset.1);
    let world_x = origin.x + rotated_ox;
    let world_z = origin.z + rotated_oz;

    let mut context = processor::ProcessorContext::new(origin);
    context.settings_random = flags.settings_random.then_some(&mut *random);
    // Vanilla `StructureProcessor.evaluatesEntirePieceState`: with a `capped` processor every
    // block of the template runs through the processors, also outside the chunk.
    let entire_piece = processors
        .iter()
        .any(|processor| matches!(processor, StructureProcessor::Capped { .. }));
    let block_box = chunk_box;
    let chunk_box = chunk_box.filter(|_| !entire_piece);

    // Vanilla `StructureTemplate.processBlockInfos`: every block runs through the processors
    // before the first block is placed.
    let mut processed = Vec::new();
    for (pos, palette_entry, nbt) in blocks {
        // Rotate block position within template bounds
        let local_pos = rotation.transform_pos(pos, size);

        let wx = world_x + local_pos.x;
        let wy = origin.y + local_pos.y;
        let wz = world_z + local_pos.z;

        // The y is checked after the processors, since gravity can move the block.
        if let Some(bbox) = chunk_box
            && (wx < bbox.min.x || wx > bbox.max.x || wz < bbox.min.z || wz > bbox.max.z)
        {
            continue;
        }

        // Structure blocks are data markers.
        if palette_entry.name == "minecraft:structure_block" {
            continue;
        }

        let mut block_entity_nbt = nbt.cloned();
        let jigsaw_entry: PaletteEntry;
        let placed_entry = if !flags.keep_jigsaws && palette_entry.name == "minecraft:jigsaw" {
            // Jigsaw blocks are replaced during template processing, before block entities are
            // collected. Keeping this in the placement pipeline avoids stale jigsaw entities.
            let final_state = block_entity_nbt
                .as_ref()
                .and_then(|nbt| nbt.get_string("final_state"))
                .unwrap_or("minecraft:air");
            jigsaw_entry = PaletteEntry::from_string(final_state);
            block_entity_nbt = None;
            &jigsaw_entry
        } else {
            palette_entry
        };

        // Structure void preserves the existing block, both from the palette itself and from a
        // jigsaw final state.
        if placed_entry.name == "minecraft:structure_void" {
            continue;
        }

        // Resolve block state with rotation applied to directional properties
        let Some(mut state) =
            BlockStateResolver::resolve(placed_entry, rotation, Mirror::default())
        else {
            continue;
        };

        let mut world_pos = Vector3::new(wx, wy, wz);

        // Apply processors
        let mut should_place = true;
        for processor in processors {
            // Mirrors `GravityProcessor`: the block keeps its template y on top of the column.
            if let StructureProcessor::Gravity { heightmap, offset } = processor {
                if let Some(height) = placer.get_height(*heightmap, world_pos.x, world_pos.z) {
                    world_pos.y = height + offset + pos.y;
                }
                continue;
            }
            // Vanilla `RuleProcessor` and `StructurePlaceSettings.getRandom(pos)` make a new
            // random from the block position for each processor.
            let mut rng =
                LegacyRand::from_seed(hash_block_pos(world_pos.x, world_pos.y, world_pos.z) as u64);
            let Some(processed_state) = processor.process_with_context(
                placer,
                world_pos,
                state,
                &mut block_entity_nbt,
                &mut context,
                &mut rng,
            ) else {
                should_place = false;
                break;
            };
            state = processed_state;
        }
        if !should_place
            || chunk_box.is_some_and(|bbox| world_pos.y < bbox.min.y || world_pos.y > bbox.max.y)
        {
            continue;
        }
        // Legacy pool elements ignore air after jigsaw replacement and custom processors.
        if flags.skip_air && state.id.to_block_id() == pumpkin_data::Block::AIR.id {
            continue;
        }
        processed.push(ProcessedBlock {
            pos: world_pos,
            state,
            nbt: block_entity_nbt,
        });
    }

    if entire_piece {
        if let Some(capped_random) = capped_random {
            finalize_capped(
                &*placer,
                processors,
                &mut processed,
                &mut context,
                capped_random,
            );
        }
        // Vanilla `placeInWorld` places only the blocks inside its bounding box.
        if let Some(bbox) = block_box {
            processed.retain(|block| bbox.contains(block.pos.x, block.pos.y, block.pos.z));
        }
    }

    place_processed(placer, processed, random, flags.apply_waterlogging);
}

/// Vanilla `CappedProcessor.finalizeProcessing`, for each `capped` processor in order: its
/// delegate changes at most `limit` blocks, picked in a shuffled order of the whole piece. The
/// random comes from the world seed and the position of the piece, so every chunk of the piece
/// picks the same blocks.
fn finalize_capped(
    placer: &impl BlockPlacer,
    processors: &[StructureProcessor],
    processed: &mut [ProcessedBlock],
    context: &mut processor::ProcessorContext<'_>,
    capped_random: CappedRandom,
) {
    for processor in processors {
        let StructureProcessor::Capped { limit, delegate } = processor else {
            continue;
        };
        if limit.get_max() == 0 || processed.is_empty() {
            continue;
        }
        // `RandomSource.createThreadLocalInstance(seed).forkPositional().at(position)`.
        let position = capped_random.position;
        let mut random = LegacyRand::from_seed(capped_random.world_seed as u64)
            .next_splitter()
            .split_pos(position.x, position.y, position.z);
        let max_to_replace = limit.get(&mut random).min(processed.len() as i32);
        if max_to_replace < 1 {
            continue;
        }
        // `Util.toShuffledList`.
        let mut indices: Vec<usize> = (0..processed.len()).collect();
        for i in (2..=indices.len()).rev() {
            let swap_to = random.next_bounded_i32(i as i32) as usize;
            indices.swap(i - 1, swap_to);
        }
        let mut replaced = 0;
        for index in indices {
            if replaced >= max_to_replace {
                break;
            }
            let block = &mut processed[index];
            let mut nbt = block.nbt.clone();
            let mut rng =
                LegacyRand::from_seed(hash_block_pos(block.pos.x, block.pos.y, block.pos.z) as u64);
            if let Some(state) = delegate.process_with_context(
                placer,
                block.pos,
                block.state,
                &mut nbt,
                context,
                &mut rng,
            ) && (state.id != block.state.id || nbt != block.nbt)
            {
                replaced += 1;
                block.state = state;
                block.nbt = nbt;
            }
        }
    }
}

/// The placement loop of vanilla `placeInWorld`: blocks, block entities and loot seeds.
fn place_processed(
    placer: &mut impl BlockPlacer,
    processed: Vec<ProcessedBlock>,
    random: &mut RandomGenerator,
    apply_waterlogging: bool,
) {
    let mut to_fill = Vec::new();
    let mut locked_fluids = rustc_hash::FxHashSet::default();
    for block in processed {
        let (wx, wy, wz) = (block.pos.x, block.pos.y, block.pos.z);
        let previous_fluid =
            apply_waterlogging.then(|| Fluid::fluid_state_of(placer.get_block_state(&block.pos)));
        placer.set_block_state(&block.pos, block.state);

        if let Some((previous_fluid, previous_fluid_state)) = previous_fluid {
            if Fluid::fluid_state_of(block.state.id).1.is_source {
                locked_fluids.insert(block.pos);
            } else if is_liquid_block_container(block.state.id) {
                place_liquid(
                    placer,
                    &block.pos,
                    block.state.id,
                    previous_fluid,
                    previous_fluid_state.is_source,
                );
                if !previous_fluid_state.is_source {
                    to_fill.push(block.pos);
                }
            }
        }

        // Create block entities for interactive blocks (furnaces, chests, etc.)
        let final_block = pumpkin_data::Block::from_id(block.state.id.to_block_id());
        let block_entity_id = get_block_entity_id(final_block.name);
        if block.nbt.is_some() || block_entity_id.is_some() {
            let fallback_id = block_entity_id.unwrap_or(final_block.name);
            let mut placed_nbt = NbtCompound::new();

            placed_nbt.put_string("id", fallback_id.to_string());
            placed_nbt.put_int("x", wx);
            placed_nbt.put_int("y", wy);
            placed_nbt.put_int("z", wz);

            if let Some(template_nbt) = &block.nbt {
                for (key, value) in &template_nbt.child_tags {
                    if key.as_ref() != "x" && key.as_ref() != "y" && key.as_ref() != "z" {
                        placed_nbt.child_tags.insert(key.clone(), value.clone());
                    }
                }
            }

            if block.nbt.is_some() && is_randomizable_container(final_block) {
                placed_nbt.put_long("LootTableSeed", random.next_i64());
            }

            placer.add_block_entity(placed_nbt);
        }
    }
    fill_from_neighbor_sources(placer, to_fill, &locked_fluids);
}

/// The `toFill` pass of vanilla `placeInWorld`: a liquid container that was not placed in a
/// source takes the source of a neighbor (up, north, east, south, west) that the template did not
/// place, until a pass fills nothing.
fn fill_from_neighbor_sources(
    placer: &mut impl BlockPlacer,
    mut to_fill: Vec<Vector3<i32>>,
    locked_fluids: &rustc_hash::FxHashSet<Vector3<i32>>,
) {
    const DIRECTIONS: [BlockDirection; 5] = [
        BlockDirection::Up,
        BlockDirection::North,
        BlockDirection::East,
        BlockDirection::South,
        BlockDirection::West,
    ];
    let mut filled = true;
    while filled && !to_fill.is_empty() {
        filled = false;
        to_fill.retain(|pos| {
            let (mut fluid, mut fluid_state) = Fluid::fluid_state_of(placer.get_block_state(pos));
            for direction in DIRECTIONS {
                if fluid_state.is_source {
                    break;
                }
                let neighbor_pos = pos.add(&direction.to_offset());
                let (neighbor, neighbor_state) =
                    Fluid::fluid_state_of(placer.get_block_state(&neighbor_pos));
                if neighbor_state.is_source && !locked_fluids.contains(&neighbor_pos) {
                    (fluid, fluid_state) = (neighbor, neighbor_state);
                }
            }
            if !fluid_state.is_source {
                return true;
            }
            let state = placer.get_block_state(pos);
            if !is_liquid_block_container(state) {
                return true;
            }
            place_liquid(placer, pos, state, fluid, true);
            filled = true;
            false
        });
    }
}

/// Vanilla `LiquidBlockContainer`: the waterloggable blocks (`SimpleWaterloggedBlock`), kelp and
/// seagrass.
fn is_liquid_block_container(state: BlockStateId) -> bool {
    state.to_block().is_waterloggable()
        || matches!(
            state.to_block_id(),
            BlockId::KELP | BlockId::KELP_PLANT | BlockId::SEAGRASS | BlockId::TALL_SEAGRASS
        )
}

/// Vanilla `LiquidBlockContainer.placeLiquid` in world generation. A waterloggable block takes a
/// water source and schedules its fluid tick. A lit candle or campfire goes out, and a double slab
/// stays dry. Kelp and seagrass ignore the liquid.
fn place_liquid(
    placer: &mut impl BlockPlacer,
    pos: &Vector3<i32>,
    state: BlockStateId,
    fluid: &Fluid,
    is_source: bool,
) {
    let block = state.to_block();
    if !is_source || fluid.id != Fluid::WATER.id || state.is_waterlogged() {
        return;
    }
    if block.id.has_tag(pumpkin_data::tag::Block::MINECRAFT_SLABS)
        && WhiteWoolSlabLikeProperties::from_state_id(state).r#type == SlabType::Double
    {
        return;
    }
    let Some(mut waterlogged) = block.set_waterlogged(state, true) else {
        return;
    };
    if block
        .id
        .has_tag(pumpkin_data::tag::Block::MINECRAFT_CANDLES)
    {
        let mut properties = CandleLikeProperties::from_state_id(waterlogged);
        properties.lit = false;
        waterlogged = properties.to_state_id(block);
    } else if block
        .id
        .has_tag(pumpkin_data::tag::Block::MINECRAFT_CAMPFIRES)
    {
        let mut properties = CampfireLikeProperties::from_state_id(waterlogged);
        properties.lit = false;
        waterlogged = properties.to_state_id(block);
    }
    placer.set_block_state(pos, waterlogged.to_state());
    placer.schedule_fluid_tick(pos, &Fluid::WATER, 5);
}

pub(crate) fn place_template_entities(
    placer: &mut impl BlockPlacer,
    template: &StructureTemplate,
    origin: Vector3<i32>,
    rotation: Rotation,
    chunk_box: Option<&pumpkin_util::math::block_box::BlockBox>,
    finalize: bool,
) {
    for (block_pos, nbt) in template_entities(template, origin, rotation) {
        if chunk_box.is_none_or(|chunk_box| chunk_box.contains_pos(&block_pos)) {
            placer.add_template_entity(nbt, finalize);
        }
    }
}

/// The entities of a template placed at `origin`.
///
/// Vanilla `StructureTemplate.addEntitiesToWorld` builds them: the block position of each entity
/// and its NBT with the placed `Pos` and rotation and without `UUID`.
pub fn template_entities(
    template: &StructureTemplate,
    origin: Vector3<i32>,
    rotation: Rotation,
) -> impl Iterator<Item = (Vector3<i32>, NbtCompound)> + '_ {
    template.entities.iter().map(move |entity| {
        let block_pos = rotation.transform_pos(entity.block_pos, template.size);
        let world_block_pos = Vector3::new(
            origin.x + block_pos.x,
            origin.y + block_pos.y,
            origin.z + block_pos.z,
        );

        let pos = match rotation {
            Rotation::None => entity.pos,
            Rotation::Clockwise90 => Vector3::new(
                f64::from(template.size.z) - entity.pos.z,
                entity.pos.y,
                entity.pos.x,
            ),
            Rotation::Rotate180 => Vector3::new(
                f64::from(template.size.x) - entity.pos.x,
                entity.pos.y,
                f64::from(template.size.z) - entity.pos.z,
            ),
            Rotation::CounterClockwise90 => Vector3::new(
                entity.pos.z,
                entity.pos.y,
                f64::from(template.size.x) - entity.pos.x,
            ),
        };
        let mut nbt = entity.nbt.clone();
        nbt.put(
            "Pos",
            NbtTag::List(vec![
                (f64::from(origin.x) + pos.x).into(),
                (f64::from(origin.y) + pos.y).into(),
                (f64::from(origin.z) + pos.z).into(),
            ]),
        );
        nbt.child_tags.remove("UUID");
        if nbt.child_tags.contains_key("block_pos") {
            nbt.put(
                "block_pos",
                NbtTag::IntArray(vec![
                    world_block_pos.x,
                    world_block_pos.y,
                    world_block_pos.z,
                ]),
            );
        }

        let (yaw, pitch) = nbt
            .get_list("Rotation")
            .filter(|list| list.len() == 2)
            .map_or((0.0, 0.0), |list| {
                (
                    list[0].extract_float().unwrap_or_default(),
                    list[1].extract_float().unwrap_or_default(),
                )
            });
        let (yaw, pitch) = rotate_entity(&mut nbt, yaw, pitch, rotation);
        nbt.put("Rotation", NbtTag::List(vec![yaw.into(), pitch.into()]));

        (world_block_pos, nbt)
    })
}

/// Vanilla `Mth.wrapDegrees`.
fn wrap_degrees(degrees: f32) -> f32 {
    let mut wrapped = degrees % 360.0;
    if wrapped >= 180.0 {
        wrapped -= 360.0;
    }
    if wrapped < -180.0 {
        wrapped += 360.0;
    }
    wrapped
}

/// Vanilla `Entity.setXRot`: a pitch that is not finite is dropped.
fn clamp_pitch(pitch: f32) -> f32 {
    if pitch.is_finite() {
        (pitch % 360.0).clamp(-90.0, 90.0)
    } else {
        0.0
    }
}

/// A number tag as vanilla `Codec.BYTE` reads it: Java `Number.byteValue`.
const fn number_as_byte(tag: &NbtTag) -> Option<i8> {
    Some(match tag {
        NbtTag::Byte(value) => *value,
        NbtTag::Short(value) => *value as i8,
        NbtTag::Int(value) => *value as i8,
        NbtTag::Long(value) => *value as i8,
        NbtTag::Float(value) => *value as i32 as i8,
        NbtTag::Double(value) => *value as i32 as i8,
        _ => return None,
    })
}

/// The yaw and pitch of vanilla `addEntitiesToWorld` with `Mirror.NONE`: the yaw is
/// `entity.rotate(rotation) + entity.mirror(NONE) - entity.getYRot()`, and `snapTo` clamps the
/// pitch.
///
/// `HangingEntity.rotate` (item frames and paintings) also turns the saved facing, and its load
/// sets the yaw from the facing first. `ItemFrame.setDirection` sets the pitch too.
fn rotate_entity(nbt: &mut NbtCompound, yaw: f32, pitch: f32, rotation: Rotation) -> (f32, f32) {
    let id = nbt.get_string("id").unwrap_or_default();
    let id = id.strip_prefix("minecraft:").unwrap_or(id);
    // The facing key, and whether it holds a 3D (`Direction.LEGACY_ID_CODEC`) or a 2D
    // (`LEGACY_ID_CODEC_2D`) value. The vanilla load defaults to down and to south, 0 in both.
    let facing = match id {
        "item_frame" | "glow_item_frame" => Some(("Facing", true)),
        "painting" => Some(("facing", false)),
        _ => None,
    };
    let Some((key, three_d)) = facing else {
        let angle = wrap_degrees(yaw);
        let rotated = angle
            + match rotation {
                Rotation::None => 0.0,
                Rotation::Clockwise90 => 90.0,
                Rotation::Rotate180 => 180.0,
                Rotation::CounterClockwise90 => 270.0,
            };
        return (rotated + angle - yaw, clamp_pitch(pitch));
    };

    // `Direction.from3DDataValue` and `from2DDataValue` index with `abs(value % length)`.
    let value = i32::from(nbt.get(key).and_then(number_as_byte).unwrap_or(0));
    let hanging_delta = match rotation {
        Rotation::None => 0.0,
        Rotation::Clockwise90 => 270.0,
        Rotation::Rotate180 => 180.0,
        Rotation::CounterClockwise90 => 90.0,
    };
    // `Direction.get2DDataValue`: south 0, west 1, north 2, east 3.
    let horizontal = if three_d {
        // `Direction.BY_3D_DATA`: down, up, north, south, west, east.
        let direction = (value % 6).abs();
        match direction {
            2 => 2,
            3 => 0,
            4 => 1,
            5 => 3,
            _ => {
                // `ItemFrame.setDirection` sets yaw 0 for a frame on a floor or a ceiling, and
                // the pitch `-90 * step`; the rotation keeps the facing.
                nbt.put_byte(key, direction as i8);
                let frame_pitch = if direction == 0 { 90.0 } else { -90.0 };
                return (hanging_delta, frame_pitch);
            }
        }
    } else {
        (value % 4).abs()
    };
    let turned = match rotation {
        Rotation::None => horizontal,
        Rotation::Clockwise90 => (horizontal + 1) % 4,
        Rotation::Rotate180 => (horizontal + 2) % 4,
        Rotation::CounterClockwise90 => (horizontal + 3) % 4,
    };
    let stored = if three_d {
        [3, 4, 2, 5][turned as usize]
    } else {
        turned as i8
    };
    nbt.put_byte(key, stored);
    let set_yaw = turned as f32 * 90.0;
    let angle = wrap_degrees(set_yaw);
    let pitch = if three_d { 0.0 } else { clamp_pitch(pitch) };
    (angle + hanging_delta + angle - set_yaw, pitch)
}

/// Returns the block entity ID for blocks that require one, or None if not needed.
pub(crate) fn get_block_entity_id(block_name: &str) -> Option<&'static str> {
    let name = block_name.strip_prefix("minecraft:").unwrap_or(block_name);
    match name {
        "furnace" => Some("minecraft:furnace"),
        "chest" => Some("minecraft:chest"),
        "trapped_chest" => Some("minecraft:trapped_chest"),
        "barrel" => Some("minecraft:barrel"),
        "hopper" => Some("minecraft:hopper"),
        "dropper" => Some("minecraft:dropper"),
        "dispenser" => Some("minecraft:dispenser"),
        "brewing_stand" => Some("minecraft:brewing_stand"),
        "blast_furnace" => Some("minecraft:blast_furnace"),
        "smoker" => Some("minecraft:smoker"),
        "shulker_box" => Some("minecraft:shulker_box"),
        "bed" => Some("minecraft:bed"),
        "suspicious_sand" | "suspicious_gravel" => Some("minecraft:brushable_block"),
        "decorated_pot" => Some("minecraft:decorated_pot"),
        "potent_sulfur" => Some("minecraft:potent_sulfur"),
        "spawner" => Some("minecraft:mob_spawner"),
        "trial_spawner" => Some("minecraft:trial_spawner"),
        "vault" => Some("minecraft:vault"),
        "crafter" => Some("minecraft:crafter"),
        "creaking_heart" => Some("minecraft:creaking_heart"),
        "chiseled_bookshelf" => Some("minecraft:chiseled_bookshelf"),
        "beehive" | "bee_nest" => Some("minecraft:beehive"),
        "campfire" | "soul_campfire" => Some("minecraft:campfire"),
        "sculk_sensor" | "calibrated_sculk_sensor" => Some("minecraft:sculk_sensor"),
        "sculk_catalyst" => Some("minecraft:sculk_catalyst"),
        "sculk_shrieker" => Some("minecraft:sculk_shrieker"),
        "dragon_head"
        | "dragon_wall_head"
        | "skeleton_skull"
        | "skeleton_wall_skull"
        | "wither_skeleton_skull"
        | "wither_skeleton_wall_skull"
        | "zombie_head"
        | "zombie_wall_head"
        | "player_head"
        | "player_wall_head"
        | "creeper_head"
        | "creeper_wall_head"
        | "piglin_head"
        | "piglin_wall_head" => Some("minecraft:skull"),
        "sign" | "oak_sign" | "spruce_sign" | "birch_sign" | "jungle_sign" | "acacia_sign"
        | "dark_oak_sign" | "mangrove_sign" | "cherry_sign" | "bamboo_sign" | "crimson_sign"
        | "warped_sign" | "pale_oak_sign" => Some("minecraft:sign"),
        "hanging_sign"
        | "oak_hanging_sign"
        | "spruce_hanging_sign"
        | "birch_hanging_sign"
        | "jungle_hanging_sign"
        | "acacia_hanging_sign"
        | "dark_oak_hanging_sign"
        | "mangrove_hanging_sign"
        | "cherry_hanging_sign"
        | "bamboo_hanging_sign"
        | "crimson_hanging_sign"
        | "warped_hanging_sign"
        | "pale_oak_hanging_sign" => Some("minecraft:hanging_sign"),
        _ => None,
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::Block;

    struct CollectingPlacer(Vec<BlockStateId>);

    impl BlockPlacer for CollectingPlacer {
        fn get_block_state(&self, _pos: &Vector3<i32>) -> BlockStateId {
            Block::AIR.default_state.id
        }

        fn set_block_state(&mut self, _pos: &Vector3<i32>, state: &BlockState) {
            self.0.push(state.id);
        }

        fn add_block_entity(&mut self, _nbt: NbtCompound) {}

        fn get_height(&self, _heightmap: HeightMap, _x: i32, _z: i32) -> Option<i32> {
            None
        }
    }

    #[test]
    fn structure_void_is_never_placed() {
        let mut placed_templates = 0;

        for name in all_template_names() {
            let Some(template) = get_template(name) else {
                continue;
            };

            let mut placer = CollectingPlacer(Vec::new());
            place_template(
                &mut placer,
                &template,
                Vector3::new(0, 0, 0),
                (0, 0),
                Rotation::None,
                false,
                false,
                &[],
                None,
                CappedRandom {
                    world_seed: 0,
                    position: Vector3::new(0, 0, 0),
                },
                &mut RandomGenerator::Legacy(LegacyRand::from_seed(0)),
            );

            for state_id in &placer.0 {
                assert_ne!(
                    state_id.to_block_id(),
                    Block::STRUCTURE_VOID.id,
                    "{name} placed a structure void"
                );
            }

            placed_templates += 1;
        }

        assert!(placed_templates > 0);
    }

    /// A placer of air that records every placed block.
    #[derive(Default)]
    struct RecordingPlacer(Vec<(Vector3<i32>, BlockStateId)>);

    impl BlockPlacer for RecordingPlacer {
        fn get_block_state(&self, _pos: &Vector3<i32>) -> BlockStateId {
            Block::AIR.default_state.id
        }

        fn set_block_state(&mut self, pos: &Vector3<i32>, state: &BlockState) {
            self.0.push((*pos, state.id));
        }

        fn add_block_entity(&mut self, _nbt: NbtCompound) {}

        fn get_height(&self, _heightmap: HeightMap, _x: i32, _z: i32) -> Option<i32> {
            None
        }
    }

    fn json_position(value: &serde_json::Value) -> Vector3<i32> {
        let coordinate = |i: usize| value[i].as_i64().unwrap() as i32;
        Vector3::new(coordinate(0), coordinate(1), coordinate(2))
    }

    /// `testdata/capped_oracle/capped_oracle.jsonl` is the pick of vanilla 26.3
    /// `CappedProcessor.finalizeProcessing` (random, limit and `Util.toShuffledList`) for a
    /// delegate that changes the block at index `i` when `i % 3 != 1`.
    #[test]
    fn capped_picks_the_vanilla_indices() {
        let processors = processor::register_dynamic_processor_list(
            "ironpumpkin_test:capped_gravel",
            r#"{"processors": [{"processor_type": "minecraft:rule", "rules": [{
                "input_predicate": {"predicate_type": "minecraft:block_match", "block": "minecraft:gravel"},
                "location_predicate": {"predicate_type": "minecraft:always_true"},
                "output_state": {"Name": "minecraft:suspicious_gravel"}}]}]}"#,
        )
        .unwrap();
        let delegate = Box::new(processors[0].clone());
        let data = include_str!("testdata/capped_oracle/capped_oracle.jsonl");
        let mut cases = 0;
        for line in data.lines() {
            let case: serde_json::Value = serde_json::from_str(line).unwrap();
            let limit = &case["limit"];
            let limit = limit["constant"].as_i64().map_or_else(
                || {
                    serde_json::from_value(serde_json::json!({
                        "type": "minecraft:uniform",
                        "min_inclusive": limit["uniform"][0],
                        "max_inclusive": limit["uniform"][1],
                    }))
                    .unwrap()
                },
                |constant| pumpkin_util::math::int_provider::IntProvider::Constant(constant as i32),
            );
            let capped = [StructureProcessor::Capped {
                limit,
                delegate: delegate.clone(),
            }];
            let size = case["size"].as_u64().unwrap() as usize;
            let mut processed: Vec<ProcessedBlock> = (0..size)
                .map(|i| ProcessedBlock {
                    pos: Vector3::new(i as i32, 0, 0),
                    state: if i % 3 == 1 {
                        Block::STONE.default_state
                    } else {
                        Block::GRAVEL.default_state
                    },
                    nbt: None,
                })
                .collect();
            let placer = RecordingPlacer::default();
            let mut context = processor::ProcessorContext::new(Vector3::new(0, 0, 0));
            finalize_capped(
                &placer,
                &capped,
                &mut processed,
                &mut context,
                CappedRandom {
                    world_seed: case["seed"].as_i64().unwrap(),
                    position: json_position(&case["pos"]),
                },
            );
            let mut replaced: Vec<u64> = processed
                .iter()
                .enumerate()
                .filter(|(_, block)| block.state.id == Block::SUSPICIOUS_GRAVEL.default_state.id)
                .map(|(i, _)| i as u64)
                .collect();
            let mut expected: Vec<u64> = case["replaced"]
                .as_array()
                .unwrap()
                .iter()
                .map(|i| i.as_u64().unwrap())
                .collect();
            replaced.sort_unstable();
            expected.sort_unstable();
            assert_eq!(replaced, expected, "{line}");
            cases += 1;
        }
        assert_eq!(cases, 180);
    }

    /// Places a trail ruins template as a vanilla `SinglePoolElement` in a world of air.
    fn place_trail_ruins(
        name: &str,
        processor_list: &str,
        seed: i64,
        position: Vector3<i32>,
        chunk_box: Option<&pumpkin_util::math::block_box::BlockBox>,
    ) -> Vec<(Vector3<i32>, BlockStateId)> {
        let template = get_template(name).unwrap();
        let processors = load_processor_list(processor_list);
        let mut placer = RecordingPlacer::default();
        place_template_with_options(
            &mut placer,
            &template,
            position,
            (0, 0),
            Rotation::None,
            false,
            false,
            &processors,
            chunk_box,
            false,
            CappedRandom {
                world_seed: seed,
                position,
            },
            &mut RandomGenerator::Legacy(LegacyRand::from_seed(0)),
        );
        placer.0
    }

    fn suspicious(placed: &[(Vector3<i32>, BlockStateId)]) -> Vec<(i32, i32, i32)> {
        let mut found: Vec<_> = placed
            .iter()
            .filter(|(_, state)| {
                let block = state.to_block_id();
                block == Block::SUSPICIOUS_GRAVEL.id || block == Block::SUSPICIOUS_SAND.id
            })
            .map(|(pos, _)| (pos.x, pos.y, pos.z))
            .collect();
        found.sort_unstable();
        found
    }

    /// `testdata/capped_oracle/trail_ruins_oracle.jsonl` is vanilla 26.3
    /// `StructureTemplate.processBlockInfos` for trail ruins templates with their processor
    /// lists: the `rule` processors, then the `capped` processors that turn gravel into
    /// suspicious gravel over the whole piece.
    #[test]
    fn trail_ruins_get_the_vanilla_suspicious_gravel() {
        let data = include_str!("testdata/capped_oracle/trail_ruins_oracle.jsonl");
        for line in data.lines() {
            let case: serde_json::Value = serde_json::from_str(line).unwrap();
            let name = case["template"].as_str().unwrap();
            let list = case["processors"].as_str().unwrap();
            let seed = case["seed"].as_i64().unwrap();
            let position = json_position(&case["pos"]);
            let placed = place_trail_ruins(name, list, seed, position, None);

            assert_eq!(
                placed.len() as u64,
                case["processed"].as_u64().unwrap(),
                "{name}"
            );
            let rule_outputs = placed
                .iter()
                .filter(|(_, state)| {
                    let block = state.to_block_id();
                    block == Block::DIRT.id
                        || block == Block::COARSE_DIRT.id
                        || block == Block::PACKED_MUD.id
                })
                .count();
            assert_eq!(
                rule_outputs as u64,
                case["rule_outputs"].as_u64().unwrap(),
                "{name}"
            );
            let mut expected: Vec<_> = case["suspicious"]
                .as_array()
                .unwrap()
                .iter()
                .map(|block| {
                    let pos = json_position(block);
                    (pos.x, pos.y, pos.z)
                })
                .collect();
            expected.sort_unstable();
            assert_eq!(suspicious(&placed), expected, "{name} seed {seed}");
        }
    }

    /// Vanilla `evaluatesEntirePieceState`: each chunk of a piece processes the whole template,
    /// so the chunks together place the suspicious gravel of the whole piece.
    #[test]
    fn capped_picks_the_same_blocks_in_every_chunk() {
        use pumpkin_util::math::block_box::BlockBox;

        let name = "trail_ruins/buildings/group_hall_1";
        let list = "trail_ruins_houses_archaeology";
        let position = Vector3::new(100, 20, -300);
        let whole = place_trail_ruins(name, list, 42, position, None);
        let mut by_chunk = Vec::new();
        for chunk_x in (position.x >> 4) - 1..=(position.x >> 4) + 3 {
            for chunk_z in (position.z >> 4) - 1..=(position.z >> 4) + 3 {
                let chunk_box = BlockBox::new(
                    chunk_x << 4,
                    -64,
                    chunk_z << 4,
                    (chunk_x << 4) + 15,
                    319,
                    (chunk_z << 4) + 15,
                );
                by_chunk.extend(place_trail_ruins(
                    name,
                    list,
                    42,
                    position,
                    Some(&chunk_box),
                ));
            }
        }
        assert_eq!(by_chunk.len(), whole.len());
        assert!(!suspicious(&whole).is_empty());
        assert_eq!(suspicious(&by_chunk), suspicious(&whole));
    }
}
