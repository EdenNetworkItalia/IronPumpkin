//! The Wasm guest call that runs on the current thread.
//!
//! A Wasm plugin store runs its guest calls one at a time across all stores: a guest call holds
//! the root permit. A host import that fires an event with a blocking fire cannot reach a Wasm
//! handler, because that handler waits for the same permit. The host of the Wasm plugins marks the
//! thread with [`enter`] while a store runs guest code, so that the server code can see the guest
//! call and avoid the wait:
//!
//! - The outbound packet path defers the send through [`GuestCall::defer`] when a Wasm handler of
//!   `PacketSentEvent` listens.
//! - A host import that returns a value from an event runs in [`native_handlers_only`], and its
//!   blocking fires skip the Wasm handlers.
//! - A call that waits for the end of a tick gives the root permit away through
//!   [`GuestCall::give_way`]. The tick can fire an event at a Wasm handler meanwhile.

use std::{
    cell::{Cell, RefCell},
    future::Future,
    pin::Pin,
    sync::Arc,
    task::{Context, Poll},
};

/// The guest call of a Wasm plugin store, as [`enter`] marks it on the thread.
pub trait GuestCall: Send + Sync {
    /// Runs `run` after the guest call returns, after the work that the store deferred before it.
    /// `label` names the work in the log.
    fn defer(&self, label: &str, run: Box<dyn FnOnce() + Send>);

    /// The name of the plugin, for the log.
    fn plugin(&self) -> &str;

    /// Gives the root permit away: the call of the current thread waits for something that another
    /// guest call can hold back.
    fn give_way(&self);

    /// The wait of the server that led to the call of the current thread, which
    /// [`waiting_handler`](crate::server::waiting_handler) gave when the call started.
    fn handler(&self) -> Option<u64>;
}

thread_local! {
    static CURRENT: RefCell<Option<Arc<dyn GuestCall>>> = const { RefCell::new(None) };
    static NATIVE_ONLY: Cell<bool> = const { Cell::new(false) };
    static DEFERRED_DEPTH: Cell<Option<usize>> = const { Cell::new(None) };
}

tokio::task_local! {
    static CAUSE_DEPTH: usize;
}

/// Runs `run`, the deferred work of a guest call at chain depth `depth`.
///
/// A Wasm handler that runs on this thread during `run` has the depth `depth + 1`, and so has
/// one that a send made by `run` fires later: see [`cause_depth`].
pub fn run_deferred_work<R>(depth: usize, run: impl FnOnce() -> R) -> R {
    struct Restore(Option<usize>);
    impl Drop for Restore {
        fn drop(&mut self) {
            DEFERRED_DEPTH.set(self.0);
        }
    }
    let _restore = Restore(DEFERRED_DEPTH.replace(Some(depth)));
    run()
}

/// The chain depth of the deferred work that causes the code that runs now.
///
/// That is the work that runs on this thread, or else the work that the task of a
/// [`with_cause_depth`] scope carries.
#[must_use]
pub fn cause_depth() -> Option<usize> {
    DEFERRED_DEPTH
        .get()
        .or_else(|| CAUSE_DEPTH.try_with(|depth| *depth).ok())
}

/// Awaits `future` with `depth` as its [`cause_depth`].
///
/// A packet that deferred work sends is written, and its event fires, later and on another task:
/// the send keeps the depth of the work.
pub async fn with_cause_depth<F: Future>(depth: usize, future: F) -> F::Output {
    CAUSE_DEPTH.scope(depth, future).await
}

/// Restores the mark that the thread had before, also when the marked code panics.
enum Restore {
    /// The guest call and the native-only flag of [`enter`].
    Call {
        previous: Option<Arc<dyn GuestCall>>,
        native_only: bool,
    },
    /// The native-only flag of [`native_handlers_only`].
    NativeOnly(bool),
}

impl Drop for Restore {
    fn drop(&mut self) {
        match self {
            Self::Call {
                previous,
                native_only,
            } => {
                CURRENT.set(previous.take());
                NATIVE_ONLY.set(*native_only);
            }
            Self::NativeOnly(native_only) => NATIVE_ONLY.set(*native_only),
        }
    }
}

/// Runs `run` with the thread marked as inside `call`.
pub fn enter<R>(call: &Arc<dyn GuestCall>, run: impl FnOnce() -> R) -> R {
    let _restore = Restore::Call {
        previous: CURRENT.replace(Some(Arc::clone(call))),
        native_only: NATIVE_ONLY.replace(false),
    };
    run()
}

/// The guest call of the current thread, if a store runs guest code on it.
#[must_use]
pub fn current() -> Option<Arc<dyn GuestCall>> {
    CURRENT.with_borrow(Clone::clone)
}

/// Runs `run`, whose blocking fires inside a guest call reach the native handlers only.
///
/// A Wasm handler would wait for the root permit that the guest call holds. Outside a guest call,
/// `run` fires to every handler.
pub fn native_handlers_only<R>(run: impl FnOnce() -> R) -> R {
    let _restore = Restore::NativeOnly(NATIVE_ONLY.replace(true));
    run()
}

/// Whether a blocking fire on this thread skips the Wasm handlers.
pub(crate) fn skips_wasm_handlers() -> bool {
    NATIVE_ONLY.get() && CURRENT.with_borrow(Option::is_some)
}

/// A future that [`enter`]s its guest call on each poll. `F` is pinned already, as a boxed
/// future is.
pub struct InGuestCall<F> {
    call: Arc<dyn GuestCall>,
    future: F,
}

impl<F: Future + Unpin> InGuestCall<F> {
    pub fn new(call: Arc<dyn GuestCall>, future: F) -> Self {
        Self { call, future }
    }
}

impl<F: Future + Unpin> Future for InGuestCall<F> {
    type Output = F::Output;

    fn poll(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<Self::Output> {
        let this = &mut *self;
        enter(&this.call, || Pin::new(&mut this.future).poll(cx))
    }
}

#[cfg(test)]
mod tests {
    use std::sync::Mutex;

    use super::*;

    #[derive(Default)]
    struct Recorder(Mutex<Vec<String>>);

    impl GuestCall for Recorder {
        fn defer(&self, label: &str, _run: Box<dyn FnOnce() + Send>) {
            self.0.lock().unwrap().push(label.to_owned());
        }

        fn plugin(&self) -> &'static str {
            "recorder"
        }

        fn give_way(&self) {}

        fn handler(&self) -> Option<u64> {
            None
        }
    }

    #[test]
    fn the_mark_lives_only_inside_enter() {
        let call: Arc<dyn GuestCall> = Arc::new(Recorder::default());
        assert!(current().is_none());
        enter(&call, || {
            current().unwrap().defer("inside", Box::new(|| {}));
            assert!(!skips_wasm_handlers());
            native_handlers_only(|| assert!(skips_wasm_handlers()));
            assert!(!skips_wasm_handlers());
        });
        assert!(current().is_none());
        native_handlers_only(|| assert!(!skips_wasm_handlers()));
    }

    #[test]
    fn a_panic_inside_enter_clears_the_mark() {
        let call: Arc<dyn GuestCall> = Arc::new(Recorder::default());
        let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            enter(&call, || native_handlers_only(|| panic!("guest")));
        }));
        assert!(result.is_err());
        assert!(current().is_none());
        assert!(!NATIVE_ONLY.get());
    }
}
