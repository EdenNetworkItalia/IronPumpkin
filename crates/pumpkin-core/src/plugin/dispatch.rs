//! The `IronPumpkin` part of the event dispatch: the order of the handlers, the cancelled events,
//! the parent events and the helpers that build an event only when a handler listens.

use std::{borrow::Cow, sync::Arc};

use arc_swap::ArcSwap;
use tokio::sync::RwLock;

use super::{
    BoxFuture, DynEventHandler, EventHandler, EventPriority, EventSlot, HandlerMap, Payload,
    PluginManager, QueuedEvent, QueuedEventInner, TypedEventHandler,
};
use crate::plugin::api::events::living::LivingEventLivingVisibilityEvent;
use crate::server::{PluginWait, Server};

/// Handles a concrete parent event and each event that names it as a parent.
///
/// A subclass names its parents in [`Payload::get_parent_names_static`], as a `NeoForge` listener
/// on a parent class receives the subclasses. The handler gets the subclass struct and downcasts it with
/// `<dyn Payload>::downcast_mut`.
pub trait ParentEventHandler: Send + Sync {
    /// Handles the event without changing it, after the blocking handlers.
    fn handle<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        _event: &'a (dyn Payload + Send + Sync),
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }

    /// Handles the event and can change it, as `EventHandler::handle_blocking` does.
    fn handle_blocking<'a>(
        &'a self,
        _server: &'a Arc<Server>,
        _event: &'a mut (dyn Payload + Send + Sync),
    ) -> BoxFuture<'a, ()> {
        Box::pin(async {})
    }
}

/// A [`ParentEventHandler`] with its registration flags.
pub struct ParentHandler<H: ParentEventHandler> {
    pub handler: Arc<H>,
    pub priority: EventPriority,
    pub blocking: bool,
    pub receive_canceled: bool,
    pub source: Option<String>,
}

impl<H: ParentEventHandler> DynEventHandler for ParentHandler<H> {
    fn handle_dyn<'a>(
        &'a self,
        server: &'a Arc<Server>,
        mut event: QueuedEvent,
    ) -> BoxFuture<'a, ()> {
        Box::pin(async move {
            if self.blocking {
                if let Some(payload) = event.write_dyn() {
                    self.handler.handle_blocking(server, payload).await;
                }
            } else if let Some(payload) = event.read_dyn() {
                self.handler.handle(server, payload).await;
            }
        })
    }

    fn is_blocking(&self) -> bool {
        self.blocking
    }

    fn get_priority(&self) -> &EventPriority {
        &self.priority
    }

    fn source(&self) -> Option<&str> {
        self.source.as_deref()
    }

    fn receive_canceled(&self) -> bool {
        self.receive_canceled
    }
}

/// The dispatch order: blocking handlers before non-blocking ones, then `Highest` to `Lowest`.
fn dispatch_rank(handler: &dyn DynEventHandler) -> (bool, &EventPriority) {
    (!handler.is_blocking(), handler.get_priority())
}

/// Adds `handler` to the handlers of `event_name` after every handler of the same or an earlier
/// rank, so each list stays in dispatch order and a fire never sorts.
pub(crate) fn insert_handler(
    handlers: &ArcSwap<HandlerMap>,
    event_name: &'static str,
    handler: &Arc<dyn DynEventHandler>,
) {
    insert_handler_if(handlers, event_name, handler, || true);
}

/// Like [`insert_handler`], skipped once `accept` returns `false`.
pub(crate) fn insert_handler_if(
    handlers: &ArcSwap<HandlerMap>,
    event_name: &'static str,
    handler: &Arc<dyn DynEventHandler>,
    accept: impl Fn() -> bool,
) {
    super::item_events::note_registration(event_name);
    handlers.rcu(|handlers| {
        // Checked per attempt: an rcu that lost to the unload sweep sees the change on retry
        if !accept() {
            return Arc::clone(handlers);
        }
        let mut new_handlers = (**handlers).clone();
        let list = new_handlers.entry(event_name).or_default();
        let rank = dispatch_rank(handler.as_ref());
        let index = list.partition_point(|other| dispatch_rank(other.as_ref()) <= rank);
        list.insert(index, handler.clone());
        Arc::new(new_handlers)
    });
}

// The guard in front of every fire site: with many fire sites LLVM stops inlining it (and an
// iterator chain inside it), and the out-of-line call costs ~0.7 ns per fire with no handler
// (`event_dispatch` bench).
#[expect(
    clippy::inline_always,
    reason = "the no-handler guard must stay a few instructions at every fire site"
)]
#[inline(always)]
pub(crate) fn has_handlers_in(map: &HandlerMap, event_name: &str, parent_names: &[&str]) -> bool {
    // The visibility query of a target test decides the brain callback that asks it, so it fires
    // in place. A handler of it must not lock the brain of the looking mob.
    debug_assert!(
        !crate::entity::mob::holds_brain_lock()
            || event_name == LivingEventLivingVisibilityEvent::get_name_static(),
        "{event_name} fires under the brain lock of a mob"
    );
    let listens = |name: &str| map.get(name).is_some_and(|handlers| !handlers.is_empty());
    listens(event_name) || parent_names.iter().any(|name| listens(name))
}

/// Whether `matches` holds for a handler of `event_name` or of one of its parents.
pub(crate) fn any_handler_in(
    map: &HandlerMap,
    event_name: &str,
    parent_names: &[&str],
    matches: impl Fn(&dyn DynEventHandler) -> bool,
) -> bool {
    std::iter::once(&event_name)
        .chain(parent_names)
        .filter_map(|name| map.get(*name))
        .flatten()
        .any(|handler| matches(handler.as_ref()))
}

/// The handlers of an event and of its parents in dispatch order. Inside one rank the handlers
/// of the event come first, then those of each parent, nearest first. Only an event whose
/// parents have handlers allocates.
fn dispatch_list<'a>(
    map: &'a HandlerMap,
    event_name: &str,
    parent_names: &[&str],
) -> Cow<'a, [Arc<dyn DynEventHandler>]> {
    let own = map.get(event_name).map_or(&[][..], Vec::as_slice);
    let mut inherited = parent_names
        .iter()
        .filter_map(|name| map.get(name))
        .filter(|handlers| !handlers.is_empty());
    let Some(first) = inherited.next() else {
        return Cow::Borrowed(own);
    };
    let mut merged: Vec<_> = own.iter().chain(first).cloned().collect();
    for handlers in inherited {
        merged.extend(handlers.iter().cloned());
    }
    merged.sort_by(|a, b| dispatch_rank(a.as_ref()).cmp(&dispatch_rank(b.as_ref())));
    Cow::Owned(merged)
}

/// Calls the handlers in dispatch order over the event of `slot`. A handler without
/// receive-canceled does not run once a handler before it cancelled the event. With `skip_wasm`,
/// the Wasm plugin handlers do not run.
///
/// Each handler gets its own guard on the slot, write for a blocking handler and read for a
/// notification, and drops it before the next handler. Each one has its own wait too: a task that it
/// leaves behind must not run inside the handler of another plugin.
pub(super) async fn dispatch_slot(
    slot: &Arc<RwLock<dyn EventSlot>>,
    server: &Arc<Server>,
    map: &HandlerMap,
    event_name: &str,
    parent_names: &[&str],
    skip_wasm: bool,
) {
    for handler in dispatch_list(map, event_name, parent_names).iter() {
        if !handler.receive_canceled() && is_cancelled(slot).await {
            continue;
        }
        if skip_wasm && handler.is_wasm_plugin() {
            continue;
        }
        let _wait = PluginWait::start();
        let guard = Arc::clone(slot);
        let event = if handler.is_blocking() {
            QueuedEvent(QueuedEventInner::ReadWrite(guard.write_owned().await))
        } else {
            QueuedEvent(QueuedEventInner::ReadOnly(guard.read_owned().await))
        };
        handler.handle_dyn(server, event).await;
    }
}

async fn is_cancelled(slot: &Arc<RwLock<dyn EventSlot>>) -> bool {
    slot.read()
        .await
        .payload()
        .is_some_and(super::api::events::Payload::is_cancelled)
}

impl PluginManager {
    /// Register an event handler with the receive-canceled flag of a `NeoForge` listener: without
    /// it, the handler does not run once a handler before it cancelled the event.
    pub fn register_with<E, H>(
        &self,
        handler: Arc<H>,
        priority: EventPriority,
        blocking: bool,
        receive_canceled: bool,
    ) where
        E: Payload + Send + Sync + 'static,
        H: EventHandler<E> + 'static,
    {
        let typed_handler: Arc<dyn DynEventHandler> = Arc::new(TypedEventHandler {
            handler,
            priority,
            blocking,
            receive_canceled,
            source: None,
            _phantom: std::marker::PhantomData,
        });
        insert_handler(&self.handlers, E::get_name_static(), &typed_handler);
    }

    /// Register a handler for the concrete parent event `P` and every event that names `P` as a
    /// parent.
    pub fn register_parent<P, H>(
        &self,
        handler: Arc<H>,
        priority: EventPriority,
        blocking: bool,
        receive_canceled: bool,
    ) where
        P: Payload + 'static,
        H: ParentEventHandler + 'static,
    {
        let parent_handler: Arc<dyn DynEventHandler> = Arc::new(ParentHandler {
            handler,
            priority,
            blocking,
            receive_canceled,
            source: None,
        });
        insert_handler(&self.handlers, P::get_name_static(), &parent_handler);
    }

    /// Builds the event with `make` only when a handler listens, fires it and returns it with the
    /// changes of the handlers. Returns `None` without calling `make` when nobody listens, so a
    /// fire site with no handler allocates nothing.
    pub async fn fire_with<E, F>(&self, server: &Arc<Server>, make: F) -> Option<E>
    where
        E: Payload + Send + Sync + 'static,
        F: FnOnce() -> E,
    {
        if !self.has_handlers::<E>() {
            return None;
        }
        Some(self.fire(server, make()).await)
    }

    /// The synchronous form of [`PluginManager::fire_with`], for fire sites outside async code.
    pub fn fire_blocking_with<E, F>(&self, server: &Arc<Server>, make: F) -> Option<E>
    where
        E: Payload + Send + Sync + 'static,
        F: FnOnce() -> E,
    {
        if !self.has_handlers::<E>() {
            return None;
        }
        Some(self.fire_blocking(server, make()))
    }
}
