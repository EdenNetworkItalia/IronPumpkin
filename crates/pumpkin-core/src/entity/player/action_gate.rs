//! Keeps the leave of a player out of the middle of its actions.
//!
//! The connection task removes and saves a player that leaves, beside the tick. An action (a packet
//! or the player tick) changes the world and the inventory in several steps, and plugin events run
//! between them, so a save in between holds an item that the world has too. The leave marks the
//! player first, then waits here until the action ends. A marked player starts no other action.

use std::{
    cell::RefCell,
    sync::atomic::{AtomicBool, AtomicU32, Ordering},
    time::Duration,
};

use tokio::sync::Notify;
use tracing::warn;

/// The longest wait of a leave. An action that takes longer is stuck, or a plugin handler inside it
/// waits for the leave. As for a save beside a stuck tick.
const STUCK_ACTION: Duration = Duration::from_secs(3);

thread_local! {
    /// The gates of the actions that run on this thread, by address.
    static ENTERED: RefCell<Vec<usize>> = const { RefCell::new(Vec::new()) };
}

#[derive(Default)]
pub struct ActionGate {
    running: AtomicU32,
    idle: Notify,
    /// The leave went on: the saved data of the player can be written already.
    has_left: AtomicBool,
}

/// An action that runs. Its end lets the leave go on.
pub struct RunningAction<'a>(&'a ActionGate);

impl ActionGate {
    fn address(&self) -> usize {
        std::ptr::from_ref(self) as usize
    }

    /// Starts an action. Check that the player does not leave after this call: then the leave waits
    /// for the end of the action.
    #[must_use]
    pub(crate) fn enter(&self) -> RunningAction<'_> {
        self.running.fetch_add(1, Ordering::SeqCst);
        ENTERED.with_borrow_mut(|entered| entered.push(self.address()));
        RunningAction(self)
    }

    pub(crate) fn is_running(&self) -> bool {
        self.running.load(Ordering::SeqCst) != 0
    }

    /// Waits until no action runs. Call it after the player is marked as leaving. Returns `false`
    /// when an action still runs: it is stuck, or this call is a part of it.
    pub(crate) async fn wait_until_idle(&self) -> bool {
        let is_idle = self.wait().await;
        self.has_left.store(true, Ordering::SeqCst);
        is_idle
    }

    /// Whether the leave went on, so that a change of the inventory is not saved any more.
    pub(crate) fn has_left(&self) -> bool {
        self.has_left.load(Ordering::SeqCst)
    }

    async fn wait(&self) -> bool {
        if self.running.load(Ordering::SeqCst) == 0 {
            return true;
        }
        if ENTERED.with_borrow(|entered| entered.contains(&self.address())) {
            return false;
        }
        let idle = async {
            loop {
                let mut ended = std::pin::pin!(self.idle.notified());
                ended.as_mut().enable();
                if self.running.load(Ordering::SeqCst) == 0 {
                    return;
                }
                ended.await;
            }
        };
        if tokio::time::timeout(STUCK_ACTION, idle).await.is_err() {
            warn!(
                "An action of a player runs longer than {STUCK_ACTION:?}, the player leaves beside it"
            );
            return false;
        }
        true
    }
}

impl Drop for RunningAction<'_> {
    fn drop(&mut self) {
        ENTERED.with_borrow_mut(|entered| {
            if let Some(index) = entered.iter().rposition(|&gate| gate == self.0.address()) {
                entered.remove(index);
            }
        });
        if self.0.running.fetch_sub(1, Ordering::SeqCst) == 1 {
            self.0.idle.notify_waiters();
        }
    }
}

#[cfg(test)]
mod tests {
    use std::sync::{Arc, mpsc};

    use super::*;

    /// The action finds the mark of the leave, or the leave finds the action.
    #[test]
    fn a_leave_waits_for_the_action_that_runs() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let gate = Arc::new(ActionGate::default());
        assert!(runtime.block_on(gate.wait_until_idle()), "no action runs");

        let is_done = Arc::new(AtomicBool::new(false));
        let (started, has_started) = mpsc::channel();
        let action = std::thread::spawn({
            let (gate, is_done) = (gate.clone(), is_done.clone());
            move || {
                let _action = gate.enter();
                started.send(()).unwrap();
                std::thread::sleep(Duration::from_millis(50));
                is_done.store(true, Ordering::SeqCst);
            }
        });
        has_started.recv().unwrap();
        assert!(runtime.block_on(gate.wait_until_idle()));
        assert!(is_done.load(Ordering::SeqCst), "the action ended first");
        action.join().unwrap();
    }

    #[test]
    fn an_action_does_not_wait_for_itself() {
        let runtime = tokio::runtime::Builder::new_current_thread()
            .enable_time()
            .build()
            .unwrap();
        let (gate, other) = (ActionGate::default(), ActionGate::default());
        let action = gate.enter();
        let _other = other.enter();
        assert!(!runtime.block_on(gate.wait_until_idle()));
        drop(action);
        assert!(runtime.block_on(gate.wait_until_idle()));
    }
}
