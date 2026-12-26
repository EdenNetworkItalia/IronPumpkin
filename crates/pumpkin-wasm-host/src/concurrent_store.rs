use std::sync::Arc;

use pumpkin_core::plugin::guest_call::{GuestCall, InGuestCall};
use pumpkin_plugin_runtime::{RuntimeSpawner, SpawnError, SpawnFuture, StoreExecutor};
use wasmtime::Store;

use super::{deferred::DeferredQueue, state::PluginHostState};

pub use pumpkin_plugin_runtime::{LegacyGuestScope, LegacySyncReentry};

pub type LegacyStore = StoreExecutor<PluginHostState, LegacySyncReentry>;

pub struct TokioSpawner {
    runtime: tokio::runtime::Handle,
}

impl TokioSpawner {
    #[must_use]
    pub const fn new(runtime: tokio::runtime::Handle) -> Self {
        Self { runtime }
    }
}

impl RuntimeSpawner for TokioSpawner {
    fn spawn(&self, task: SpawnFuture) -> Result<(), SpawnError> {
        drop(self.runtime.spawn(task));
        Ok(())
    }

    fn spawn_blocking(&self, task: Box<dyn FnOnce() + Send + 'static>) -> Result<(), SpawnError> {
        drop(self.runtime.spawn_blocking(task));
        Ok(())
    }
}

/// The guest calls of one store: the work that they defer goes to the queue of the store.
struct StoreGuestCall {
    plugin: String,
    policy: LegacySyncReentry,
    queue: DeferredQueue,
    runtime: tokio::runtime::Handle,
}

impl GuestCall for StoreGuestCall {
    fn defer(&self, label: &str, run: Box<dyn FnOnce() + Send>) {
        self.queue.push(&self.runtime, label, run);
    }

    fn plugin(&self) -> &str {
        &self.plugin
    }

    fn give_way(&self) {
        self.policy.give_way();
    }

    fn handler(&self) -> Option<u64> {
        pumpkin_plugin_runtime::current_handler()
    }
}

/// Spawns the store driver so that each poll marks the thread with the guest call of the store.
/// The driver runs the guest code and the synchronous imports, while the guest call holds the
/// root permit.
struct GuestCallSpawner {
    inner: Arc<dyn RuntimeSpawner>,
    call: Arc<dyn GuestCall>,
}

impl RuntimeSpawner for GuestCallSpawner {
    fn spawn(&self, task: SpawnFuture) -> Result<(), SpawnError> {
        self.inner
            .spawn(Box::pin(InGuestCall::new(Arc::clone(&self.call), task)))
    }

    fn spawn_blocking(&self, task: Box<dyn FnOnce() + Send + 'static>) -> Result<(), SpawnError> {
        self.inner.spawn_blocking(task)
    }
}

/// Starts the driver of `store` and marks its driver thread with
/// [`pumpkin_core::plugin::guest_call`]. `plugin` names the plugin in the log.
pub async fn start_legacy_store(
    plugin: String,
    store: Store<PluginHostState>,
    policy: LegacySyncReentry,
    spawner: Arc<dyn RuntimeSpawner>,
) -> wasmtime::Result<LegacyStore> {
    super::deferred::install_depth_hook();
    let _ = pumpkin_plugin_runtime::WAITING_HANDLER.set(pumpkin_core::server::waiting_handler);
    let spawner: Arc<dyn RuntimeSpawner> = Arc::new(GuestCallSpawner {
        inner: spawner,
        call: Arc::new(StoreGuestCall {
            plugin,
            policy: policy.clone(),
            queue: store.data().deferred.clone(),
            runtime: tokio::runtime::Handle::current(),
        }),
    });
    StoreExecutor::start(store, policy, spawner).await
}
