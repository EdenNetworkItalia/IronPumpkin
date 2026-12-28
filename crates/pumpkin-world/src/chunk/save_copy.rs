//! The copy of a chunk that a save writes, as vanilla `SerializableChunkData.copyOf`.

use std::sync::{
    Mutex, MutexGuard, PoisonError, RwLock,
    atomic::{AtomicBool, AtomicU32, AtomicU64, Ordering},
};

use pumpkin_nbt::compound::NbtCompound;

use super::{ChunkData, ChunkSections, RandomTickMask};
use crate::attachments::{ATTACHMENTS_NBT_KEY, Attachments, REPLACED_NBT_KEY, write_chunk};

fn lock<T>(mutex: &Mutex<T>) -> MutexGuard<'_, T> {
    mutex.lock().unwrap_or_else(PoisonError::into_inner)
}

fn copy<T: Clone>(value: &RwLock<T>) -> RwLock<T> {
    RwLock::new(value.read().unwrap_or_else(PoisonError::into_inner).clone())
}

impl ChunkData {
    /// Takes the dirty mark. Take it before the first read of a save: a change after it sets the
    /// mark again.
    pub fn take_dirty(&self) -> bool {
        self.dirty.swap(false, Ordering::Relaxed)
    }

    /// The saved state of this moment. No later change of the chunk reaches the copy. The
    /// attachments are in it as their NBT, because their values are shared with the mods.
    #[must_use]
    pub fn copy_for_save(&self) -> Self {
        let mut saved = NbtCompound::new();
        write_chunk(self, &mut saved);
        let attachments = Attachments::default();
        if let Some(tag) = saved.get(REPLACED_NBT_KEY) {
            attachments.keep_replaced(tag);
        }
        if let Some(tag) = saved.get(ATTACHMENTS_NBT_KEY) {
            attachments.keep_saved(tag);
        }
        let section = &self.section;
        Self {
            section: ChunkSections {
                count: section.count,
                block_sections: copy(&section.block_sections),
                // A save does not read the caches.
                random_tick_sections: RwLock::new(None),
                randomly_ticking_mask: RandomTickMask::default(),
                biome_sections: copy(&section.biome_sections),
                block_biomes: copy(&section.block_biomes),
                keep_block_biomes: AtomicBool::new(
                    section.keep_block_biomes.load(Ordering::Relaxed),
                ),
                unread: section.unread.clone(),
                min_y: section.min_y,
                below: section.below.clone(),
            },
            heightmap: Mutex::new(lock(&self.heightmap).clone()),
            x: self.x,
            z: self.z,
            block_ticks: self.block_ticks.to_vec().into_iter().collect(),
            fluid_ticks: self.fluid_ticks.to_vec().into_iter().collect(),
            block_entity_snapshot_revision: AtomicU64::new(0),
            pending_block_entities: Mutex::new(lock(&self.pending_block_entities).clone()),
            light_engine: Mutex::new(lock(&self.light_engine).clone()),
            light_populated: AtomicBool::new(self.light_populated.load(Ordering::Relaxed)),
            status: self.status,
            blending_data: None,
            dirty: AtomicBool::new(true),
            inhabited_time: AtomicU64::new(self.inhabited_time.load(Ordering::Relaxed)),
            custom_data: Mutex::new(lock(&self.custom_data).clone()),
            structures: self.structures.clone(),
            attachments,
            post_processing: Mutex::new(lock(&self.post_processing).clone()),
            sky_light_height_cache: AtomicU32::new(
                self.sky_light_height_cache.load(Ordering::Relaxed),
            ),
            preserved_tags: Mutex::new(lock(&self.preserved_tags).clone()),
            structure_spawn_bounds: arc_swap::ArcSwapOption::empty(),
        }
    }
}
