use std::sync::atomic::{AtomicI32, AtomicU16, Ordering};

#[derive(Debug)]
pub struct ViewerCountTracker {
    pub old: AtomicU16,
    pub current: AtomicU16,
    /// The entity id of the last viewer that closed the container, `NO_CLOSER` for none. The
    /// game event of the last close has this entity as its cause (`ContainerOpenersCounter`).
    last_closer: AtomicI32,
}

impl Default for ViewerCountTracker {
    fn default() -> Self {
        Self::new()
    }
}

impl ViewerCountTracker {
    const NO_CLOSER: i32 = -1;

    #[must_use]
    pub const fn new() -> Self {
        Self {
            old: AtomicU16::new(0),
            current: AtomicU16::new(0),
            last_closer: AtomicI32::new(Self::NO_CLOSER),
        }
    }

    pub fn open_container(&self) {
        self.current.fetch_add(1, Ordering::Relaxed);
    }

    /// Closes the container for a viewer that causes no close event cause.
    pub fn close_container(&self) {
        self.close_container_by(None);
    }

    /// Closes the container for the entity `closer`, which is the cause of the close event. The
    /// last viewer to close names the cause, so a close without one clears an earlier closer.
    pub fn close_container_by(&self, closer: Option<i32>) {
        self.last_closer
            .store(closer.unwrap_or(Self::NO_CLOSER), Ordering::Relaxed);
        self.current.fetch_sub(1, Ordering::Relaxed);
    }

    /// The entity that closed the container last, taken once.
    pub fn take_last_closer(&self) -> Option<i32> {
        let closer = self.last_closer.swap(Self::NO_CLOSER, Ordering::Relaxed);
        (closer != Self::NO_CLOSER).then_some(closer)
    }

    /// Returns the current number of players viewing this container
    pub fn get_viewer_count(&self) -> u16 {
        self.current.load(Ordering::Relaxed)
    }
}
