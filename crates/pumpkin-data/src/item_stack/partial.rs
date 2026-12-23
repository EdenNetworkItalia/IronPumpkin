//! What a reader of saved data does with a part that does not load. A saved stack keeps its
//! other parts, as `error.partialValue()` in vanilla `TagValueInput.read`, and the part that is
//! left out is logged. A codec that has to decode the whole value, such as the one of a
//! predicate, runs the same readers with [`whole`].

use std::cell::Cell;
use std::thread::LocalKey;

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;

#[derive(Clone, Copy, PartialEq, Eq)]
enum Mode {
    /// Parts can be left out.
    Partial,
    /// The value is an error once a part is left out.
    Whole { left_out: bool },
}

thread_local! {
    static MODE: Cell<Mode> = const { Cell::new(Mode::Partial) };
    /// The ids of the item and of the component that the reader is in.
    static PLACE: Cell<Option<(&'static str, &'static str)>> = const { Cell::new(None) };
    static MISSING_TAG: Cell<bool> = const { Cell::new(false) };
}

/// Sets a cell and gives it the value of the caller back at the end, also after a panic.
struct Scope<T: Copy + 'static>(&'static LocalKey<Cell<T>>, T);

impl<T: Copy> Scope<T> {
    fn new(cell: &'static LocalKey<Cell<T>>, value: T) -> Self {
        Self(cell, cell.replace(value))
    }
}

impl<T: Copy> Drop for Scope<T> {
    fn drop(&mut self) {
        self.0.set(self.1);
    }
}

/// Runs `read`, and returns `None` when it leaves out a part of the value.
pub fn whole<T>(read: impl FnOnce() -> Option<T>) -> Option<T> {
    let _outer = Scope::new(&MODE, Mode::Whole { left_out: false });
    read().filter(|_| MODE.get() == Mode::Whole { left_out: false })
}

/// Whether a part that is left out makes the value an error.
#[must_use]
pub fn is_whole() -> bool {
    MODE.get() != Mode::Partial
}

/// Runs the reader of a component of a saved item. The log lines name both.
pub(super) fn in_component<T>(
    item: &'static str,
    component: &'static str,
    read: impl FnOnce() -> T,
) -> T {
    let _outer = Scope::new(&PLACE, Some((item, component)));
    read()
}

/// Reports a part that the current reader leaves out.
pub fn left_out(part: impl FnOnce() -> String) {
    if is_whole() {
        MODE.set(Mode::Whole { left_out: true });
    } else if !super::nesting::lost_the_next_level() {
        let part = part();
        match PLACE.get() {
            Some((item, component)) => {
                tracing::warn!("{component} of a saved {item} does not load in full: {part}");
            }
            None => tracing::warn!("Saved data does not load in full: {part}"),
        }
    }
}

/// Reads the optional field `name`. A value that does not load counts as absent, so the caller
/// uses the default.
pub fn field<T>(
    compound: &NbtCompound,
    name: &str,
    read: impl FnOnce(&NbtTag) -> Option<T>,
) -> Option<T> {
    let value = read(compound.get(name)?);
    if value.is_none() {
        left_out(|| format!("leaving out the field {name}"));
    }
    value
}

/// Reads the entries of a list and leaves out the ones that do not load.
pub fn entries<T>(
    list: &[NbtTag],
    kind: &str,
    mut read: impl FnMut(&NbtTag) -> Option<T>,
) -> Vec<T> {
    list.iter()
        .enumerate()
        .filter_map(|(index, tag)| {
            let entry = read(tag);
            if entry.is_none() {
                left_out(|| format!("leaving out {kind} {index}"));
            }
            entry
        })
        .collect()
}

/// Reports a tag that its registry does not have.
pub fn report_missing_tag() {
    MISSING_TAG.set(true);
}

/// Whether the closest [`with_missing_tag`] met a missing tag up to now.
#[must_use]
pub fn met_missing_tag() -> bool {
    MISSING_TAG.get()
}

/// Runs `read`, and tells whether it met a tag that its registry does not have.
pub fn with_missing_tag<T>(read: impl FnOnce() -> T) -> (T, bool) {
    let outer = MISSING_TAG.replace(false);
    let value = read();
    let missing = MISSING_TAG.get();
    MISSING_TAG.set(outer || missing);
    (value, missing)
}
