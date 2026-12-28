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
type Reads = HashMap<(Uuid, BlockPos), NbtCompound>;

/// The last data that each call chain of a store read or wrote, by world and position.
#[derive(Default)]
pub struct BlockDataReads(Mutex<HashMap<Chain, Reads>>);

impl pumpkin_plugin_host::world::BlockDataReads for BlockDataReads {
    /// Keeps `data` until the call chain ends.
    fn remember(&self, world: Uuid, pos: BlockPos, data: NbtCompound) {
        let Some(chain) = ReentryContext::current() else {
            return;
        };
        let key = (chain.admission_id, chain.chain_id);
        let mut reads = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if !reads.contains_key(&key) {
            reads.retain(|&(admission, chain), _| ReentryContext::is_running(admission, chain));
        }
        reads.entry(key).or_default().insert((world, pos), data);
    }

    /// What this call chain read last at `pos`.
    fn get(&self, world: Uuid, pos: BlockPos) -> Option<NbtCompound> {
        let chain = ReentryContext::current()?;
        self.0
            .lock()
            .unwrap_or_else(PoisonError::into_inner)
            .get(&(chain.admission_id, chain.chain_id))?
            .get(&(world, pos))
            .cloned()
    }

    fn forget(&self, world: Uuid, pos: BlockPos) {
        let Some(chain) = ReentryContext::current() else {
            return;
        };
        let mut reads = self.0.lock().unwrap_or_else(PoisonError::into_inner);
        if let Some(reads) = reads.get_mut(&(chain.admission_id, chain.chain_id)) {
            reads.remove(&(world, pos));
        }
    }
}
