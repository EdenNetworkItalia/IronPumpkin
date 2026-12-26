//! The sections of a saved chunk below its dimension.
//!
//! A dimension loses depth when the data pack or the mod that made it deeper goes. The chunk of a
//! level starts at the bottom of its dimension, so every section index counts from there. The lower
//! part of the file stays beside it, inactive, and each save joins both parts again.

use std::iter::repeat_n;
use std::sync::atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard, PoisonError, RwLock, RwLockReadGuard};

use pumpkin_data::{Block, biome::Biome, dimension::Dimension, fluid::Fluid};
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_util::math::{position::BlockPos, vector2::Vector2};

use super::format::{LightContainer, move_waiting_palettes, report_sections_below};
use super::palette::{BiomePalette, BlockPalette, SectionBiomePalette};
use super::post_processing::PostProcessing;
use super::unread::{PaletteLayer, UnreadPalettes};
use super::{ChunkData, ChunkLight, ChunkSections};
use crate::lighting::SkyLightHeightMigration;
use crate::tick::{ScheduledTick, scheduler::ChunkTickScheduler};

/// The parts of a chunk that belong to a range of its sections.
pub struct ChunkPart {
    blocks: Box<[BlockPalette]>,
    biomes: Box<[BiomePalette]>,
    block_biomes: Option<Box<[SectionBiomePalette]>>,
    unread: UnreadPalettes,
    light: ChunkLight,
    block_ticks: Vec<ScheduledTick<&'static Block>>,
    fluid_ticks: Vec<ScheduledTick<&'static Fluid>>,
    block_entities: Vec<(BlockPos, NbtCompound)>,
    post_processing: PostProcessing,
}

/// The numbers of sections that bring a saved chunk to the height of its dimension.
struct Fit {
    /// The lowest saved sections, which are below the dimension.
    cut: usize,
    /// The missing sections at the bottom.
    below: usize,
    /// The missing sections at the top.
    above: usize,
}

impl Fit {
    /// `None` for a chunk that has every section of the dimension and none below it.
    fn new(sections: &ChunkSections, dimension: &Dimension) -> Option<Self> {
        let offset = (dimension.min_y - sections.min_y) >> 4;
        let cut = offset.max(0) as usize;
        let below = offset.min(0).unsigned_abs() as usize;
        let count = below + sections.count.saturating_sub(cut);
        let above = (dimension.height as usize / BlockPalette::SIZE).saturating_sub(count);
        (cut + below + above > 0).then_some(Self { cut, below, above })
    }

    /// The sections below the dimension, and those of the chunk.
    fn split<T: Clone>(
        &self,
        sections: Box<[T]>,
        fill_below: &T,
        fill_above: &T,
    ) -> (Box<[T]>, Box<[T]>) {
        let mut lower = sections.into_vec();
        lower.resize(lower.len().max(self.cut), fill_above.clone());
        let own = lower.split_off(self.cut);
        let below = repeat_n(fill_below, self.below).cloned();
        let above = repeat_n(fill_above, self.above).cloned();
        (lower.into(), below.chain(own).chain(above).collect())
    }
}

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn read<T>(lock: &RwLock<T>) -> RwLockReadGuard<'_, T> {
    lock.read().unwrap_or_else(PoisonError::into_inner)
}

fn join<T: Clone>(lower: &[T], own: Box<[T]>) -> Box<[T]> {
    lower.iter().cloned().chain(own).collect()
}

/// The sky light below the lowest section that has light, as vanilla
/// `SkyLightSectionStorage.getLightValue` reads it.
fn repeat_lowest_layer(light: &LightContainer) -> LightContainer {
    match light {
        LightContainer::Empty(level) => LightContainer::Empty(*level),
        LightContainer::Full(data) => {
            let layer = &data[..LightContainer::ARRAY_SIZE / LightContainer::DIM];
            LightContainer::Full(layer.repeat(LightContainer::DIM).into())
        }
    }
}

impl ChunkPart {
    /// The parts of a chunk, read in the order of a save and under the same locks.
    fn of(chunk: &ChunkData) -> Self {
        let block_entities = lock(&chunk.pending_block_entities)
            .iter()
            .map(|(pos, nbt)| (*pos, nbt.clone()))
            .collect();
        let section = &chunk.section;
        let light = lock(&chunk.light_engine);
        let blocks = read(&section.block_sections);
        let block_biomes = read(&section.block_biomes);
        let biomes = read(&section.biome_sections);
        let layer = |layer: &[LightContainer]| {
            let dark = LightContainer::Empty(0);
            (0..section.count)
                .map(|index| layer.get(index).unwrap_or(&dark).clone())
                .collect()
        };
        Self {
            blocks: blocks.clone(),
            biomes: biomes.clone(),
            block_biomes: block_biomes.clone(),
            unread: section.unread.clone(),
            light: ChunkLight {
                sky_light: layer(&light.sky_light),
                block_light: layer(&light.block_light),
            },
            block_ticks: chunk.block_ticks.to_vec(),
            fluid_ticks: chunk.fluid_ticks.to_vec(),
            block_entities,
            post_processing: lock(&chunk.post_processing).clone(),
        }
    }

    /// Splits this part at the bottom of the dimension. A missing section is empty, as in vanilla
    /// `ChunkAccess.replaceMissingSections`. `sky_above` is the sky light of a missing section at
    /// the top.
    fn split(self, fit: &Fit, bottom: i32, sky_above: &LightContainer) -> (Self, Self) {
        let is_below = |y| fit.cut > 0 && y < bottom;
        let air = BlockPalette::default();
        let plains = BiomePalette::Homogeneous(Biome::PLAINS.id);
        let block_plains = SectionBiomePalette::Homogeneous(Biome::PLAINS.id);
        let dark = LightContainer::Empty(0);
        let sky_below = self
            .light
            .sky_light
            .first()
            .map_or(dark.clone(), repeat_lowest_layer);

        let (lower_blocks, blocks) = fit.split(self.blocks, &air, &air);
        let (lower_biomes, biomes) = fit.split(self.biomes, &plains, &plains);
        let (lower_block_biomes, block_biomes) = self
            .block_biomes
            .map(|sections| fit.split(sections, &block_plains, &block_plains))
            .unzip();
        let (lower_sky, sky_light) = fit.split(self.light.sky_light, &sky_below, sky_above);
        let (lower_block_light, block_light) = fit.split(self.light.block_light, &dark, &dark);
        let (lower_block_ticks, block_ticks) =
            (self.block_ticks.into_iter()).partition(|tick| is_below(tick.position.0.y));
        let (lower_fluid_ticks, fluid_ticks) =
            (self.fluid_ticks.into_iter()).partition(|tick| is_below(tick.position.0.y));
        let (lower_block_entities, block_entities) =
            (self.block_entities.into_iter()).partition(|(pos, _)| is_below(pos.0.y));
        let mut post_processing = self.post_processing;
        let lower_post_processing = post_processing.split_lowest(fit.cut);
        post_processing.put_below(&PostProcessing::default(), fit.below);

        let lower = Self {
            blocks: lower_blocks,
            biomes: lower_biomes,
            block_biomes: lower_block_biomes,
            unread: self.unread.lowest(fit.cut),
            light: ChunkLight {
                sky_light: lower_sky,
                block_light: lower_block_light,
            },
            block_ticks: lower_block_ticks,
            fluid_ticks: lower_fluid_ticks,
            block_entities: lower_block_entities,
            post_processing: lower_post_processing,
        };
        let own = Self {
            blocks,
            biomes,
            block_biomes,
            unread: self.unread.moved(fit.below as i32 - fit.cut as i32),
            light: ChunkLight {
                sky_light,
                block_light,
            },
            block_ticks,
            fluid_ticks,
            block_entities,
            post_processing,
        };
        (lower, own)
    }

    /// The opposite of [`Self::split`].
    fn put_below(self, lower: &Self) -> Self {
        let count = lower.blocks.len();
        let unread = self.unread.moved(count as i32);
        let lower_unread = lower.unread.clone();
        let block_biomes = self.block_biomes.map(|own| {
            let sections = lower.block_biomes.clone();
            let sections = sections.unwrap_or_else(|| lower.spread_biomes(&lower_unread));
            join(&sections, own)
        });
        unread.extend(lower_unread);
        let mut post_processing = self.post_processing;
        post_processing.put_below(&lower.post_processing, count);
        Self {
            blocks: join(&lower.blocks, self.blocks),
            biomes: join(&lower.biomes, self.biomes),
            block_biomes,
            unread,
            light: ChunkLight {
                sky_light: join(&lower.light.sky_light, self.light.sky_light),
                block_light: join(&lower.light.block_light, self.light.block_light),
            },
            block_ticks: [self.block_ticks, lower.block_ticks.clone()].concat(),
            fluid_ticks: [self.fluid_ticks, lower.fluid_ticks.clone()].concat(),
            block_entities: [self.block_entities, lower.block_entities.clone()].concat(),
            post_processing,
        }
    }

    /// The block biomes of a part from a file without them: each block has the biome of its cell.
    /// The exact ones need the neighbours of the chunk, which have no such sections in memory.
    fn spread_biomes(&self, unread: &UnreadPalettes) -> Box<[SectionBiomePalette]> {
        let cell = BlockPalette::SIZE / BiomePalette::SIZE;
        let sections = self.biomes.iter().enumerate().map(|(section, biomes)| {
            let has_unread = unread.has_noise_biome(section);
            SectionBiomePalette::from_fn(|x, y, z| {
                if has_unread {
                    let index = PaletteLayer::NoiseBiomes.index(x / cell, y / cell, z / cell);
                    if let Some(entry) = unread.get(PaletteLayer::NoiseBiomes, section, index) {
                        let index = PaletteLayer::BlockBiomes.index(x, y, z);
                        unread.put(PaletteLayer::BlockBiomes, section, index, entry);
                    }
                }
                biomes.get(x / cell, y / cell, z / cell)
            })
        });
        sections.collect()
    }
}

impl ChunkData {
    /// Whether the save has the block height `y` of this chunk below the dimension.
    #[must_use]
    pub fn is_below_dimension(&self, y: i32) -> bool {
        self.section.below.as_ref().is_some_and(|lower| {
            let depth = (lower.blocks.len() * BlockPalette::SIZE) as i32;
            (self.section.min_y - depth..self.section.min_y).contains(&y)
        })
    }

    /// This chunk with exactly the lower end of `dimension` and at least its height, or `None` if it
    /// has that already. The saved sections below the dimension go to [`ChunkSections::below`].
    pub(crate) fn fitted(&self, dimension: &Dimension) -> Option<Self> {
        let fit = Fit::new(&self.section, dimension)?;
        if let Some(whole) = self.joined() {
            return Some(whole.fitted(dimension).unwrap_or(whole));
        }
        let part = ChunkPart::of(self);
        let is_lit = self.light_populated.load(Ordering::Relaxed);
        let sky_above = match part.light.sky_light.last() {
            _ if dimension.has_skylight && is_lit => LightContainer::Empty(15),
            Some(LightContainer::Empty(level)) => LightContainer::Empty(*level),
            _ => LightContainer::Empty(0),
        };
        let (lower, own) = part.split(&fit, dimension.min_y, &sky_above);
        let below = (fit.cut > 0).then(|| {
            report_sections_below(
                Vector2::new(self.x, self.z),
                dimension.minecraft_name,
                self.section.min_y..dimension.min_y,
            );
            Arc::new(lower)
        });
        let mut chunk = self.with_part(dimension.min_y, own);
        chunk.section.below = below;
        let preserved = chunk.preserved_tags.get_mut();
        move_waiting_palettes(preserved.unwrap_or_else(PoisonError::into_inner), fit.below);
        Some(chunk)
    }

    /// The whole chunk for a save, or `None` for a chunk without sections below its dimension.
    pub(super) fn joined(&self) -> Option<Self> {
        let lower = self.section.below.as_deref()?;
        let depth = lower.blocks.len() * BlockPalette::SIZE;
        let part = ChunkPart::of(self).put_below(lower);
        Some(self.with_part(self.section.min_y - depth as i32, part))
    }

    /// A copy of this chunk with the sections of `part`, from `min_y` on.
    fn with_part(&self, min_y: i32, part: ChunkPart) -> Self {
        let mut section = ChunkSections::from_palettes(part.blocks, part.biomes, min_y);
        section.block_biomes = RwLock::new(part.block_biomes);
        section.keep_block_biomes =
            AtomicBool::new(self.section.keep_block_biomes.load(Ordering::Relaxed));
        section.unread = part.unread;
        let custom_data = {
            let mut custom_data = lock(&self.custom_data);
            SkyLightHeightMigration::persist_locked(self, &mut custom_data);
            custom_data.clone()
        };
        let mut chunk = Self {
            section,
            heightmap: Mutex::default(),
            x: self.x,
            z: self.z,
            block_ticks: ChunkTickScheduler::from_iter(part.block_ticks),
            fluid_ticks: ChunkTickScheduler::from_iter(part.fluid_ticks),
            block_entity_snapshot_revision: AtomicU64::new(
                self.block_entity_snapshot_revision.load(Ordering::Relaxed),
            ),
            pending_block_entities: Mutex::new(part.block_entities.into_iter().collect()),
            light_engine: Mutex::new(part.light),
            light_populated: AtomicBool::new(self.light_populated.load(Ordering::Relaxed)),
            status: self.status,
            blending_data: self.blending_data.clone(),
            dirty: AtomicBool::new(self.dirty.load(Ordering::Relaxed)),
            inhabited_time: AtomicU64::new(self.inhabited_time.load(Ordering::Relaxed)),
            custom_data: Mutex::new(custom_data),
            structures: self.structures.clone(),
            attachments: self.attachments.share(),
            post_processing: Mutex::new(part.post_processing),
            // The cut height counts from the lowest section.
            sky_light_height_cache: AtomicU32::new(0),
            preserved_tags: Mutex::new(lock(&self.preserved_tags).clone()),
            structure_spawn_bounds: arc_swap::ArcSwapOption::empty(),
        };
        chunk.heightmap = Mutex::new(chunk.calculate_heightmap());
        chunk
    }
}

#[cfg(test)]
#[path = "below_tests.rs"]
mod tests;
