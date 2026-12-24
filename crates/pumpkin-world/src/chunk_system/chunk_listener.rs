use super::ChunkPos;
use crate::level::SyncChunk;
use crossbeam::channel::{Receiver, Sender};
use std::sync::Arc;
use std::sync::{Mutex, Weak};
use tokio::sync::oneshot;

#[expect(clippy::type_complexity)]
pub struct ChunkListener {
    single: Mutex<Vec<(ChunkPos, oneshot::Sender<Result<SyncChunk, String>>)>>,
    global: Mutex<Vec<Sender<(ChunkPos, Weak<crate::chunk::ChunkData>)>>>,
}

impl Default for ChunkListener {
    fn default() -> Self {
        Self::new()
    }
}

impl ChunkListener {
    #[must_use]
    pub const fn new() -> Self {
        Self {
            single: Mutex::new(Vec::new()),
            global: Mutex::new(Vec::new()),
        }
    }

    /// Registers a listener that receives the chunk at `pos` the next time it is published,
    /// or the error of its generation.
    ///
    /// Listeners whose receiver was dropped (a fetch that was cancelled or found the chunk
    /// already loaded) are pruned here, so they live only until the next registration.
    pub fn add_single_chunk_listener(
        &self,
        pos: ChunkPos,
    ) -> oneshot::Receiver<Result<SyncChunk, String>> {
        let (tx, rx) = oneshot::channel();
        let mut single = self
            .single
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        single.retain(|(_, sender)| !sender.is_closed());
        single.push((pos, tx));
        rx
    }

    pub fn fail_single_chunk_listeners(&self, pos: ChunkPos, error: &str) {
        let mut single = self
            .single
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        let mut i = 0;
        let mut len = single.len();
        while i < len {
            if single[i].0 == pos {
                let (_, send) = single.remove(i);
                let _ = send.send(Err(error.to_owned()));
                len -= 1;
                continue;
            }
            i += 1;
        }
    }

    pub fn add_global_chunk_listener(&self) -> Receiver<(ChunkPos, Weak<crate::chunk::ChunkData>)> {
        let (tx, rx) = crossbeam::channel::unbounded();
        self.global
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .push(tx);
        rx
    }

    pub(super) fn has_pending_requests(&self) -> bool {
        !self
            .single
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .is_empty()
    }

    /// The chunks that someone waits for.
    pub(super) fn requested(&self) -> super::HashSetType<ChunkPos> {
        self.single
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .iter()
            .filter(|(_, sender)| !sender.is_closed())
            .map(|(pos, _)| *pos)
            .collect()
    }

    /// Releases the requests for `blocked` positions. `still_blocked` runs under the lock of the
    /// requests: a request that follows the end of a block must stay.
    pub(super) fn cancel_blocked(
        &self,
        blocked: &super::HashSetType<ChunkPos>,
        still_blocked: impl FnOnce() -> bool,
    ) {
        let mut single = self
            .single
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if still_blocked() {
            single.retain(|(pos, _)| !blocked.contains(pos));
        }
    }

    pub fn process_new_chunk(&self, pos: ChunkPos, chunk: &SyncChunk) {
        {
            let mut single = self
                .single
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut i = 0;
            let mut len = single.len();
            while i < len {
                if single[i].0 == pos {
                    let (_, send) = single.remove(i);
                    let _ = send.send(Ok(chunk.clone()));
                    // log::debug!("single listener {i} send {pos:?}");
                    len -= 1;
                    continue;
                }
                i += 1;
            }
        }
        {
            let weak = Arc::downgrade(chunk);
            let mut global = self
                .global
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            let mut i = 0;
            let mut len = global.len();
            while i < len {
                if matches!(global[i].send((pos, weak.clone())), Ok(())) {
                    // log::debug!("global listener {i} send {pos:?}");
                } else {
                    // log::debug!("one global listener dropped");
                    global.remove(i);
                    len -= 1;
                    continue;
                }
                i += 1;
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_release_keeps_the_requests_when_the_block_has_ended() {
        let pos = ChunkPos::new(3, -2);
        let listener = ChunkListener::new();
        let mut request = listener.add_single_chunk_listener(pos);
        let blocked = std::iter::once(pos).collect();

        listener.cancel_blocked(&blocked, || false);
        assert_eq!(
            request.try_recv().err(),
            Some(oneshot::error::TryRecvError::Empty)
        );

        listener.cancel_blocked(&blocked, || true);
        assert_eq!(
            request.try_recv().err(),
            Some(oneshot::error::TryRecvError::Closed)
        );
    }
}
