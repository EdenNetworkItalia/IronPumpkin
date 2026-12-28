//! The mark of a guest call for tests that call an import without a guest.

use std::sync::Arc;

use pumpkin_core::plugin::guest_call::GuestCall;
use pumpkin_wasm_host::{deferred::DeferredQueue, state::PluginHostState};

/// A guest call whose deferred work goes to the queue of the store, as in the host. Without this
/// mark an import runs that work at once, and a write that waits would look immediate.
struct QueuedCall {
    queue: DeferredQueue,
    runtime: tokio::runtime::Handle,
}

impl GuestCall for QueuedCall {
    fn defer(&self, label: &str, run: Box<dyn FnOnce() + Send>) {
        self.queue.push(&self.runtime, label, run);
    }

    fn plugin(&self) -> &'static str {
        "test"
    }

    fn give_way(&self) {}

    fn handler(&self) -> Option<u64> {
        pumpkin_plugin_runtime::current_handler()
    }
}

pub fn of(state: &PluginHostState, runtime: &tokio::runtime::Handle) -> Arc<dyn GuestCall> {
    Arc::new(QueuedCall {
        queue: state.deferred.clone(),
        runtime: runtime.clone(),
    })
}
