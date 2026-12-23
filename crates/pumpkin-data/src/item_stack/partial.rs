//! What a reader of saved data does with a part that does not load. A saved stack keeps its
//! other parts, as `error.partialValue()` in vanilla `TagValueInput.read`, and the part that is
//! left out is logged. A codec that has to decode the whole value, such as the one of a
//! predicate, runs the same readers with [`whole`].

use std::cell::Cell;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Parts can be left out.
    Partial,
    /// The value is an error once a part is left out.
    Whole { left_out: bool },
}

thread_local! {
    static MODE: Cell<Mode> = const { Cell::new(Mode::Partial) };
}

/// Runs `read`, and returns `None` when it leaves out a part of the value.
pub fn whole<T>(read: impl FnOnce() -> Option<T>) -> Option<T> {
    /// Restores the mode of the caller, also after a panic in `read`.
    struct Restore(Mode);
    impl Drop for Restore {
        fn drop(&mut self) {
            MODE.set(self.0);
        }
    }
    let _outer = Restore(MODE.replace(Mode::Whole { left_out: false }));
    read().filter(|_| MODE.get() == Mode::Whole { left_out: false })
}

/// Whether a part that is left out makes the value an error.
#[must_use]
pub fn is_whole() -> bool {
    MODE.get() != Mode::Partial
}

/// Reports a part that the current reader leaves out.
pub fn left_out(part: impl FnOnce() -> String) {
    if is_whole() {
        MODE.set(Mode::Whole { left_out: true });
    } else if !super::nesting::lost_the_next_level() {
        tracing::warn!("{}", part());
    }
}
