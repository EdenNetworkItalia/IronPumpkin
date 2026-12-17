//! An ordered queue of host work that a synchronous import of a Wasm plugin defers until the guest
//! call can release the store.
//!
//! A synchronous v0.2 import runs while the guest call holds the root permit of its store. Work that
//! fires an event can reach a Wasm handler, and that handler needs the permit, so the import cannot
//! run the work itself. The import pushes the work here instead. One blocking task drains the
//! queue in push order, so two sounds, or a sound and a stop of that sound, keep the order of the
//! calls. A store has one queue and at most one drain task.
//!
//! The depth of work counts the chain of causes across all stores. Work that a guest call defers
//! has the depth of that call. A root guest call that deferred work causes, on the drain thread,
//! has the depth of that work plus one: the root admission reads it
//! ([`pumpkin_plugin_runtime::ON_ROOT_ADMITTED`]) from this thread, or from the packet send that
//! the work made, when the connection writer fires the event later. A root call that no deferred work causes
//! has depth 0, and a nested call keeps the depth of its root. Thus two plugins that answer each
//! other's work stop at the limit, and unrelated work does not add depth.

use std::{
    collections::VecDeque,
    panic::{AssertUnwindSafe, catch_unwind},
    sync::{
        Arc, Mutex, PoisonError,
        atomic::{AtomicUsize, Ordering},
    },
};

use pumpkin_core::plugin::guest_call;
use tracing::error;

/// The depth at which the queue drops work: a handler that defers work that fires the same event
/// again would loop forever. It is `MAX_SYNC_REENTRY_DEPTH` of `pumpkin-plugin-runtime`.
pub const MAX_DEFERRED_DEPTH: usize = 64;

struct Task {
    label: String,
    depth: usize,
    run: Box<dyn FnOnce() + Send>,
}

#[derive(Default)]
struct Inner {
    tasks: VecDeque<Task>,
    draining: bool,
}

/// The depth of the root guest call that holds the root admission. Only one root call runs at a
/// time across all stores, and a nested call keeps the depth of its root.
static ROOT_DEPTH: AtomicUsize = AtomicUsize::new(0);

/// The depth of a root guest call that the code admits: one more than the deferred work that
/// causes it, or 0 when no deferred work does. The work runs on this thread, or sent a packet
/// whose event the writer fires: see [`guest_call::cause_depth`].
fn admitted_depth() -> usize {
    guest_call::cause_depth().map_or(0, |depth| depth + 1)
}

/// Records the depth of the root call that this thread admits.
fn on_root_admitted() {
    ROOT_DEPTH.store(admitted_depth(), Ordering::Release);
}

/// Installs the hook that records the depth of each root call. Call it before the first store
/// starts.
pub fn install_depth_hook() {
    let _ = pumpkin_plugin_runtime::ON_ROOT_ADMITTED.set(on_root_admitted);
}

/// See the [module documentation](self).
#[derive(Clone, Default)]
pub struct DeferredQueue {
    inner: Arc<Mutex<Inner>>,
}

impl DeferredQueue {
    /// Queues `run`, which the drain task calls after the earlier work. `label` names the work
    /// in the log when it panics or when the depth limit drops it.
    pub fn push(
        &self,
        runtime: &tokio::runtime::Handle,
        label: impl Into<String>,
        run: impl FnOnce() + Send + 'static,
    ) {
        let label = label.into();
        let depth = ROOT_DEPTH.load(Ordering::Acquire);
        if depth >= MAX_DEFERRED_DEPTH {
            error!(
                "Dropped the deferred host work `{label}`: it exceeds the depth of {MAX_DEFERRED_DEPTH}"
            );
            return;
        }
        let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        inner.tasks.push_back(Task {
            label,
            depth,
            run: Box::new(run),
        });
        if !inner.draining {
            inner.draining = true;
            let queue = self.clone();
            runtime.spawn_blocking(move || queue.drain());
        }
    }

    fn drain(&self) {
        loop {
            let task = {
                let mut inner = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
                let Some(task) = inner.tasks.pop_front() else {
                    inner.draining = false;
                    return;
                };
                task
            };
            // A panic of the work must not stop the drain: the later work still runs.
            let outcome = guest_call::run_deferred_work(task.depth, || {
                catch_unwind(AssertUnwindSafe(task.run))
            });
            if let Err(payload) = outcome {
                let message = payload
                    .downcast_ref::<&str>()
                    .map(|message| (*message).to_owned())
                    .or_else(|| payload.downcast_ref::<String>().cloned())
                    .unwrap_or_default();
                error!(
                    "The deferred host work `{}` panicked: {message}",
                    task.label
                );
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_root_call_has_the_depth_of_the_work_that_causes_it_plus_one() {
        assert_eq!(admitted_depth(), 0);
        guest_call::run_deferred_work(3, || assert_eq!(admitted_depth(), 4));
        assert_eq!(admitted_depth(), 0);
    }

    #[tokio::test]
    async fn a_root_call_of_a_later_task_keeps_the_depth_of_its_cause() {
        guest_call::with_cause_depth(5, async { assert_eq!(admitted_depth(), 6) }).await;
        assert_eq!(admitted_depth(), 0);
    }
}
