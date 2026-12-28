//! The block entity data that the running guest calls have read.
//!
//! A guest reads the data, changes a key and writes them back. Another world ticks beside it, so a
//! hopper can move an item between the two calls, and the write would copy or delete that item.

use std::{
    collections::HashMap,
    sync::{Mutex, PoisonError},
};

use pumpkin_nbt::NbtCompound;
use pumpkin_plugin_runtime::ReentryContext;
use pumpkin_util::math::position::BlockPos;
use uuid::Uuid;

type Chain = (u64, u64);

/// The last data that each call chain of a store read or wrote, by world and position.
#[derive(Default)]
pub struct BlockDataReads(HashMap<Chain, HashMap<(Uuid, BlockPos), NbtCompound>>);

impl BlockDataReads {
    /// Keeps `data` until the call chain ends.
    pub fn remember(&mut self, world: Uuid, pos: BlockPos, data: NbtCompound) {
        let Some(chain) = ReentryContext::current() else {
            return;
        };
        let key = (chain.admission_id, chain.chain_id);
        if !self.0.contains_key(&key) {
            self.0
                .retain(|&(admission, chain), _| ReentryContext::is_running(admission, chain));
        }
        self.0.entry(key).or_default().insert((world, pos), data);
    }

    /// What this call chain read last at `pos`.
    #[must_use]
    pub fn get(&self, world: Uuid, pos: BlockPos) -> Option<&NbtCompound> {
        let chain = ReentryContext::current()?;
        self.0
            .get(&(chain.admission_id, chain.chain_id))?
            .get(&(world, pos))
    }

    pub fn forget(&mut self, world: Uuid, pos: BlockPos) {
        if let Some(chain) = ReentryContext::current()
            && let Some(reads) = self.0.get_mut(&(chain.admission_id, chain.chain_id))
        {
            reads.remove(&(world, pos));
        }
    }
}

impl pumpkin_plugin_host::world::BlockDataReads for Mutex<BlockDataReads> {
    fn remember(&self, world: Uuid, pos: BlockPos, data: NbtCompound) {
        self.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .remember(world, pos, data);
    }

    fn get(&self, world: Uuid, pos: BlockPos) -> Option<NbtCompound> {
        self.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(world, pos)
            .cloned()
    }

    fn forget(&self, world: Uuid, pos: BlockPos) {
        self.lock()
            .unwrap_or_else(PoisonError::into_inner)
            .forget(world, pos);
    }
}
