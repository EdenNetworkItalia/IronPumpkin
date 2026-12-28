//! Runs host work that fires events for an import that a guest call waits on.

use pumpkin_core::plugin::guest_call;

/// Runs `run` after the guest call returns, in call order with the other work that it deferred.
///
/// A synchronous import holds the root permit of its store, so a blocking fire inside it cannot
/// reach a Wasm handler. Outside a guest call, as for a native plugin, `run` runs at once.
/// `label` names the work in the log.
pub(crate) fn defer(label: &str, run: impl FnOnce() + Send + 'static) {
    match guest_call::current() {
        Some(call) => call.defer(label, Box::new(run)),
        None => run(),
    }
}
