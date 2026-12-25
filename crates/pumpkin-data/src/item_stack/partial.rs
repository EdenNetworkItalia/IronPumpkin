//! What a reader of saved data does with a part that does not load. A saved stack keeps its
//! other parts, as `error.partialValue()` in vanilla `TagValueInput.read`, and the part that is
//! left out is logged. The component keeps its saved form too, so a save loses nothing. An item or
//! a component that does not load at all stays on the stack, see `ItemStack::read_unknown`. A codec
//! that has to decode the whole value, such as the one of a predicate, runs the same readers with
//! [`whole`].

use std::cell::Cell;
use std::thread::LocalKey;

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::text::TextComponent;

use super::ItemStack;
use crate::entity_type::EntityType;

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
    /// Whether the component that the reader is in lost a part.
    static LOST_PART: Cell<bool> = const { Cell::new(false) };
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

/// Runs the reader of a component of a saved item, and tells whether it left out a part. The log
/// lines name both. A component of a nested item that keeps its own saved form is no loss here.
pub(super) fn in_component<T>(
    item: &'static str,
    component: &'static str,
    read: impl FnOnce() -> T,
) -> (T, bool) {
    let _outer = Scope::new(&PLACE, Some((item, component)));
    let _outer = Scope::new(&LOST_PART, false);
    let value = read();
    (value, LOST_PART.get())
}

/// Reports a part that the current reader leaves out.
pub fn left_out(part: impl FnOnce() -> String) {
    if is_whole() {
        MODE.set(Mode::Whole { left_out: true });
        return;
    }
    LOST_PART.set(true);
    // The form for a client reads data that was logged when it was loaded.
    if !super::is_for_client() && !super::nesting::lost_the_next_level() {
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

/// Reads a saved text. One that does not decode in full gives the text that does.
#[must_use]
pub fn text(tag: &NbtTag) -> Option<TextComponent> {
    // `ComponentSerialization.CODEC` takes a string, a compound or a list of components.
    if !matches!(
        tag,
        NbtTag::String(_) | NbtTag::Compound(_) | NbtTag::List(_)
    ) {
        return None;
    }
    let (text, unread) = TextComponent::from_saved_nbt_with(tag, &is_known_event);
    if unread.is_some() {
        left_out(|| "leaving out a part of a text".to_owned());
    }
    Some(text)
}

/// Whether the item or the entity type of a hover event, or the dialog of a click event, loads.
fn is_known_event(event: &NbtCompound) -> bool {
    match event.get_string("action") {
        Some("show_item") => {
            ItemStack::read_whole_item_stack(event).is_some_and(|stack| !stack.is_empty())
        }
        Some("show_entity") => event
            .get_string("id")
            .is_some_and(|id| EntityType::from_name(id).is_some()),
        Some("show_dialog") => event
            .get_string("dialog")
            .is_none_or(crate::dialogs::is_known),
        _ => true,
    }
}

/// The first `max` items of a list. The others are left out.
pub fn at_most<'a, T>(items: &'a [T], max: usize, kind: &str) -> &'a [T] {
    if items.len() > max {
        left_out(|| format!("leaving out {kind} {max} and later, of {}", items.len()));
        return &items[..max];
    }
    items
}
