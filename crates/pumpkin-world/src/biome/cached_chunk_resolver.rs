use std::cell::RefCell;
use std::sync::PoisonError;

use dashmap::DashMap;
use pumpkin_data::chunk::ChunkStatus;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::math::{square_f64, vector2::Vector2};
use rustc_hash::{FxBuildHasher, FxHashMap};

use crate::chunk::ChunkData;
use crate::chunk::palette::SectionBiomePalette;
use crate::chunk::unread::PaletteLayer;
use crate::chunk_system::generation_cache::SurfaceBiomeNeighborhood;
use crate::generation::biome::corner_offset;
use crate::level::SyncChunk;

const QUART_PER_SECTION: usize = 4;
const MARGIN: i32 = 1;
const SIZE: usize = 6;
const CELLS: usize = 5;

pub struct CachedChunkBiomeResolver {
    noise_biomes: Box<[u8]>,
    fiddle: Box<[[f64; 3]]>,
    y_size: usize,
    min_quart_x: i32,
    min_quart_y: i32,
    min_quart_z: i32,
}

impl ChunkData {
    /// The biome of every block: the stored ones, or the ones that the noise biomes give.
    #[must_use]
    pub fn block_biomes(
        &self,
        loaded_chunks: &DashMap<Vector2<i32>, SyncChunk, FxBuildHasher>,
        biome_zoom_seed: i64,
    ) -> Box<[SectionBiomePalette]> {
        let stored = self
            .section
            .block_biomes
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .clone();
        stored.unwrap_or_else(|| {
            let neighbour =
                |pos: Vector2<i32>| loaded_chunks.get(&pos).map(|entry| entry.value().clone());
            CachedChunkBiomeResolver::new(self, neighbour, biome_zoom_seed).fill_sections()
        })
    }

    /// Stores the biome of every block, as vanilla does at the `biomes` status, unless the chunk
    /// holds them already. The edge of the chunk replaces a neighbour that is missing, so near it
    /// the result can differ from vanilla. A save uses [`Self::ensure_exact_block_biomes`].
    pub fn ensure_block_biomes(
        &self,
        neighbour: impl Fn(Vector2<i32>) -> Option<SyncChunk>,
        biome_zoom_seed: i64,
    ) {
        self.compute_block_biomes(neighbour, biome_zoom_seed, false);
    }

    /// [`Self::ensure_block_biomes`], but only when all 8 neighbours have their noise biomes.
    pub fn ensure_exact_block_biomes(
        &self,
        neighbour: impl Fn(Vector2<i32>) -> Option<SyncChunk>,
        biome_zoom_seed: i64,
    ) {
        self.compute_block_biomes(neighbour, biome_zoom_seed, true);
    }

    fn compute_block_biomes(
        &self,
        neighbour: impl Fn(Vector2<i32>) -> Option<SyncChunk>,
        biome_zoom_seed: i64,
        exact: bool,
    ) {
        let block_biomes = &self.section.block_biomes;
        if block_biomes
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .is_some()
        {
            return;
        }
        // `neighbour` may wait for the chunk map, and a holder of the map may wait for the biomes
        // of this chunk. So it runs before the lock.
        let neighbours: FxHashMap<Vector2<i32>, SyncChunk> = (-1..=1)
            .flat_map(|x| (-1..=1).map(move |z| (x, z)))
            .filter(|offset| *offset != (0, 0))
            .filter_map(|(x, z)| {
                let pos = Vector2::new(self.x + x, self.z + z);
                Some((pos, neighbour(pos)?))
            })
            .filter(|(_, chunk)| {
                !matches!(
                    chunk.status,
                    ChunkStatus::Empty
                        | ChunkStatus::StructureStarts
                        | ChunkStatus::StructureReferences
                )
            })
            .collect();
        if exact && neighbours.len() < 8 {
            return;
        }
        block_biomes
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(|| {
                let neighbour = |pos| neighbours.get(&pos).cloned();
                self.spread_unread_biomes(biome_zoom_seed, |pos| {
                    Some(neighbours.get(&pos).map_or(self, |chunk| &**chunk))
                });
                CachedChunkBiomeResolver::new(self, neighbour, biome_zoom_seed).fill_sections()
            });
    }

    /// Keeps the raw noise biomes also at the blocks that get their biome from them: an Anvil save
    /// writes the block biomes only. `source` gives the chunk that stands for a position around
    /// this one, as in [`CachedChunkBiomeResolver::new`].
    fn spread_unread_biomes<'a>(
        &'a self,
        biome_zoom_seed: i64,
        source: impl Fn(Vector2<i32>) -> Option<&'a Self>,
    ) {
        let own_pos = Vector2::new(self.x, self.z);
        let has_unread = |chunk: &Self| chunk.section.unread.has_layer(PaletteLayer::NoiseBiomes);
        let any_unread = (-1..=1)
            .flat_map(|x| (-1..=1).map(move |z| own_pos.add_raw(x, z)))
            .filter_map(&source)
            .any(has_unread);
        if !any_unread {
            return;
        }
        let (min_quart_x, min_quart_z) = (self.x << 2, self.z << 2);
        // The resolver spreads the numbers of the entries, from 1, in place of the biomes.
        let entries = RefCell::new(Vec::<(usize, NbtTag)>::new());
        let numbers = CachedChunkBiomeResolver::from_columns(
            own_pos,
            self.section.min_y,
            self.section.count,
            biome_zoom_seed,
            |quart_x, quart_z, lowest_quart_y, column| {
                let Some(source) = source(Vector2::new(quart_x >> 2, quart_z >> 2)) else {
                    return;
                };
                // The edge of this chunk replaces a chunk that is missing.
                let (quart_x, quart_z) = if std::ptr::eq(source, self) {
                    (
                        quart_x.clamp(min_quart_x, min_quart_x + 3),
                        quart_z.clamp(min_quart_z, min_quart_z + 3),
                    )
                } else {
                    (quart_x, quart_z)
                };
                let unread = &source.section.unread;
                let min_quart_y = source.section.min_y >> 2;
                let max_rel_y = (source.section.count * QUART_PER_SECTION).max(1) as i32 - 1;
                let mut entries = entries.borrow_mut();
                for (quart_y, number) in (lowest_quart_y..).zip(column) {
                    let rel_y = (quart_y - min_quart_y).clamp(0, max_rel_y) as usize;
                    let (x, z) = ((quart_x & 3) as usize, (quart_z & 3) as usize);
                    let cell = PaletteLayer::NoiseBiomes.index(x, rel_y & 3, z);
                    let Some(tag) = unread.get(PaletteLayer::NoiseBiomes, rel_y >> 2, cell) else {
                        continue;
                    };
                    let known = entries.iter().position(|(_, entry)| *entry == tag);
                    let entry = known.unwrap_or_else(|| {
                        let number = entries.len() + 1;
                        entries.push((number, tag));
                        entries.len() - 1
                    });
                    *number = u8::try_from(entry + 1).unwrap_or(0);
                }
            },
        )
        .fill_sections();
        let entries = entries.into_inner();
        for (section, numbers) in numbers.iter().enumerate() {
            self.section.unread.keep_section(
                PaletteLayer::BlockBiomes,
                section,
                &entries,
                numbers.iter().map(u16::from),
            );
        }
    }

    /// [`Self::ensure_block_biomes`] for a chunk that generation completes: `biomes` has the noise
    /// biomes of the chunk and its 8 neighbours.
    pub(crate) fn ensure_generated_block_biomes(
        &self,
        biomes: &SurfaceBiomeNeighborhood,
        biome_zoom_seed: i64,
    ) {
        self.section
            .block_biomes
            .write()
            .unwrap_or_else(PoisonError::into_inner)
            .get_or_insert_with(|| {
                self.spread_unread_biomes(biome_zoom_seed, |pos| {
                    (pos == Vector2::new(self.x, self.z)).then_some(self)
                });
                CachedChunkBiomeResolver::from_columns(
                    Vector2::new(self.x, self.z),
                    self.section.min_y,
                    self.section.count,
                    biome_zoom_seed,
                    |quart_x, quart_z, min_quart_y, column| {
                        biomes.copy_column(quart_x, quart_z, min_quart_y, column);
                    },
                )
                .fill_sections()
            });
    }
}

impl CachedChunkBiomeResolver {
    // Vanilla reads the margin from neighbours that are at least at the noise biome status. A
    // chunk that `neighbour` doesn't have is replaced by the chunk's own edge.
    #[must_use]
    pub fn new(
        chunk: &ChunkData,
        neighbour: impl Fn(Vector2<i32>) -> Option<SyncChunk>,
        biome_zoom_seed: i64,
    ) -> Self {
        let chunk_min_quart_x = chunk.x << 2;
        let chunk_min_quart_z = chunk.z << 2;
        let own_pos = Vector2::new(chunk.x, chunk.z);

        Self::from_columns(
            own_pos,
            chunk.section.min_y,
            chunk.section.count,
            biome_zoom_seed,
            |quart_x, quart_z, min_quart_y, column| {
                let pos = Vector2::new(quart_x >> 2, quart_z >> 2);
                let source = if pos == own_pos { None } else { neighbour(pos) };
                let (source, source_x, source_z) = source.as_deref().map_or_else(
                    || {
                        (
                            chunk,
                            quart_x.clamp(chunk_min_quart_x, chunk_min_quart_x + 3),
                            quart_z.clamp(chunk_min_quart_z, chunk_min_quart_z + 3),
                        )
                    },
                    |neighbour| (neighbour, quart_x, quart_z),
                );

                let sections = source
                    .section
                    .biome_sections
                    .read()
                    .unwrap_or_else(PoisonError::into_inner);
                let source_min_quart_y = source.section.min_y >> 2;
                let source_max_rel_y = (sections.len() * QUART_PER_SECTION).max(1) as i32 - 1;
                for (quart_y, biome) in (min_quart_y..).zip(column) {
                    let rel_y = (quart_y - source_min_quart_y).clamp(0, source_max_rel_y);
                    *biome = sections.get((rel_y >> 2) as usize).map_or(0, |section| {
                        section.get(
                            (source_x & 3) as usize,
                            (rel_y & 3) as usize,
                            (source_z & 3) as usize,
                        )
                    });
                }
            },
        )
    }

    /// `read_column` gets a quart x, a quart z, the lowest quart y and the column to fill upwards.
    fn from_columns(
        chunk_pos: Vector2<i32>,
        min_y: i32,
        section_count: usize,
        biome_zoom_seed: i64,
        read_column: impl Fn(i32, i32, i32, &mut [u8]),
    ) -> Self {
        let min_quart_x = (chunk_pos.x << 2) - MARGIN;
        let min_quart_y = (min_y >> 2) - MARGIN;
        let min_quart_z = (chunk_pos.y << 2) - MARGIN;
        let y_size = section_count * QUART_PER_SECTION + 2 * MARGIN as usize;
        let len = SIZE * y_size * SIZE;
        let mut noise_biomes = vec![0u8; len].into_boxed_slice();
        let mut fiddle = vec![[0.0; 3]; len].into_boxed_slice();

        for x in 0..SIZE {
            for z in 0..SIZE {
                let quart_x = min_quart_x + x as i32;
                let quart_z = min_quart_z + z as i32;
                let start = Self::index(x, 0, z, y_size);
                let column = start..start + y_size;
                read_column(
                    quart_x,
                    quart_z,
                    min_quart_y,
                    &mut noise_biomes[column.clone()],
                );
                for (quart_y, offset) in (min_quart_y..).zip(&mut fiddle[column]) {
                    *offset = corner_offset(biome_zoom_seed, quart_x, quart_y, quart_z);
                }
            }
        }

        Self {
            noise_biomes,
            fiddle,
            y_size,
            min_quart_x,
            min_quart_y,
            min_quart_z,
        }
    }

    #[must_use]
    pub fn fill_sections(&self) -> Box<[SectionBiomePalette]> {
        let sections = (self.y_size - 2 * MARGIN as usize) / QUART_PER_SECTION;
        (0..sections)
            .map(|index| self.fill_section(index))
            .collect()
    }

    #[must_use]
    pub fn fill_section(&self, section_index: usize) -> SectionBiomePalette {
        let min_quart_y_in_section = section_index * QUART_PER_SECTION + MARGIN as usize;
        let noise_biome = self.noise_biome(1, min_quart_y_in_section, 1);
        if !self.has_several_possible_biomes(min_quart_y_in_section, noise_biome) {
            return SectionBiomePalette::Homogeneous(noise_biome);
        }

        let min_quart_y_below_section = min_quart_y_in_section - 1;
        let mut uniform_cells = [None; CELLS * CELLS * CELLS];
        for quart_x in 0..CELLS {
            for quart_y in 0..CELLS {
                for quart_z in 0..CELLS {
                    uniform_cells[(quart_x * CELLS + quart_y) * CELLS + quart_z] =
                        self.uniform_cell(quart_x, min_quart_y_below_section + quart_y, quart_z);
                }
            }
        }

        let min_x = (self.min_quart_x + MARGIN) << 2;
        let min_y = ((self.min_quart_y + MARGIN) << 2) + (section_index as i32) * 16;
        let min_z = (self.min_quart_z + MARGIN) << 2;
        // Block b of an axis lies in interpolation cell (b + 2) / 4, see
        // getInterpolationCellStart/End.
        SectionBiomePalette::from_fn(|x, y, z| {
            let cell = (((x + 2) >> 2) * CELLS + ((y + 2) >> 2)) * CELLS + ((z + 2) >> 2);
            uniform_cells[cell].unwrap_or_else(|| {
                self.get_biome(min_x + x as i32, min_y + y as i32, min_z + z as i32)
            })
        })
    }

    fn has_several_possible_biomes(&self, min_quart_y_in_section: usize, first: u8) -> bool {
        (0..SIZE).any(|x| {
            (0..SIZE).any(|z| {
                (0..SIZE).any(|y| self.noise_biome(x, min_quart_y_in_section + y - 1, z) != first)
            })
        })
    }

    fn uniform_cell(&self, quart_x: usize, quart_y: usize, quart_z: usize) -> Option<u8> {
        let first = self.noise_biome(quart_x, quart_y, quart_z);
        let uniform = (0..8).all(|corner| {
            self.noise_biome(
                quart_x + ((corner >> 2) & 1),
                quart_y + ((corner >> 1) & 1),
                quart_z + (corner & 1),
            ) == first
        });
        uniform.then_some(first)
    }

    fn get_biome(&self, x: i32, y: i32, z: i32) -> u8 {
        let abs_x = x - 2;
        let abs_y = y - 2;
        let abs_z = z - 2;
        let parent_x = ((abs_x >> 2) - self.min_quart_x) as usize;
        let parent_y = ((abs_y >> 2) - self.min_quart_y) as usize;
        let parent_z = ((abs_z >> 2) - self.min_quart_z) as usize;
        let fract_x = f64::from(abs_x & 3) / 4.0;
        let fract_y = f64::from(abs_y & 3) / 4.0;
        let fract_z = f64::from(abs_z & 3) / 4.0;

        let mut min_i = 0;
        let mut min_fiddled_distance = f64::INFINITY;
        for i in 0..8 {
            let x_even = (i & 4) == 0;
            let y_even = (i & 2) == 0;
            let z_even = (i & 1) == 0;
            let corner = Self::index(
                if x_even { parent_x } else { parent_x + 1 },
                if y_even { parent_y } else { parent_y + 1 },
                if z_even { parent_z } else { parent_z + 1 },
                self.y_size,
            );
            let fiddle = self.fiddle[corner];
            // Summed x, y, z here, unlike BiomeManager's z, y, x.
            let next = square_f64(if x_even { fract_x } else { fract_x - 1.0 } + fiddle[0])
                + square_f64(if y_even { fract_y } else { fract_y - 1.0 } + fiddle[1])
                + square_f64(if z_even { fract_z } else { fract_z - 1.0 } + fiddle[2]);
            if min_fiddled_distance > next {
                min_i = i;
                min_fiddled_distance = next;
            }
        }

        self.noise_biome(
            if (min_i & 4) == 0 {
                parent_x
            } else {
                parent_x + 1
            },
            if (min_i & 2) == 0 {
                parent_y
            } else {
                parent_y + 1
            },
            if (min_i & 1) == 0 {
                parent_z
            } else {
                parent_z + 1
            },
        )
    }

    fn noise_biome(&self, quart_x: usize, quart_y: usize, quart_z: usize) -> u8 {
        self.noise_biomes[Self::index(quart_x, quart_y, quart_z, self.y_size)]
    }

    const fn index(quart_x: usize, quart_y: usize, quart_z: usize, y_size: usize) -> usize {
        (quart_x * SIZE + quart_z) * y_size + quart_y
    }
}
