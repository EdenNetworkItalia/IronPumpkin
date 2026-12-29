//! What a reader of saved data does with a part that does not load. A saved stack keeps its
//! other parts, as `error.partialValue()` in vanilla `TagValueInput.read`, and the part that is
//! left out is logged. The component keeps its saved form too, so a save loses nothing. An item or
//! a component that does not load at all stays on the stack, see `ItemStack::read_unknown`. A codec
//! that has to decode the whole value, such as the one of a predicate, runs the same readers with
//! [`whole`].
//!
//! The readers also note the entries of a list or a map component that they leave out, so that a
//! change of the other entries keeps them, see `PartlyRead`.

use std::cell::{Cell, RefCell};
use std::thread::LocalKey;

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::text::TextComponent;

use super::ItemStack;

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
    /// Whether the reads run for the form of a client, which logs nothing.
    static SILENT: Cell<bool> = const { Cell::new(false) };
    /// The number of items in hover events that the reader is in.
    static HOVER_ITEMS: Cell<u32> = const { Cell::new(0) };
    static LEVEL: Cell<Level> = const { Cell::new(Level::Deeper) };
    /// The lost entries of the component that the reader is in.
    static ENTRIES: RefCell<Vec<LostEntry>> = const { RefCell::new(Vec::new()) };
}

/// Where in a component the reader is.
#[derive(Clone, Copy, PartialEq, Eq)]
enum Level {
    /// At the value itself.
    Component,
    /// In a field of the value.
    Field,
    /// In an entry, or in no component.
    Deeper,
}

/// An entry of a component that did not load in full.
#[derive(Clone)]
pub(crate) enum LostEntry {
    /// The entry of a map, or a field of the value.
    Key { name: Box<str>, saved: NbtTag },
    /// The entry of the list that is the value, or that is its field `field`.
    Item {
        field: Option<Box<str>>,
        saved: NbtTag,
        /// The index of the entry in the list that loaded, when a part of the entry did load.
        read_as: Option<usize>,
    },
}

fn note(entry: LostEntry) {
    if !is_whole() && !SILENT.get() {
        ENTRIES.with_borrow_mut(|entries| entries.push(entry));
    }
}

/// Notes the entry `name` of a map component, which the reader leaves out.
pub fn note_key(name: &str, saved: &NbtTag) {
    if LEVEL.get() == Level::Component {
        note(LostEntry::Key {
            name: name.into(),
            saved: saved.clone(),
        });
    }
}

fn note_item(saved: &NbtTag, read_as: Option<usize>) {
    note(LostEntry::Item {
        field: None,
        saved: saved.clone(),
        read_as,
    });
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

/// The entries of the outer component, which get their place back at the end of the inner one.
struct OuterEntries(Vec<LostEntry>);

impl Drop for OuterEntries {
    fn drop(&mut self) {
        ENTRIES.set(std::mem::take(&mut self.0));
    }
}

/// Runs the reader of a component of a saved item. Gives the value, whether the reader left out a
/// part, and the entries among these parts. The log lines name the item and the component. A
/// component of a nested item that keeps its own saved form is no loss here.
pub(super) fn in_component<T>(
    item: &'static str,
    component: &'static str,
    read: impl FnOnce() -> T,
) -> (T, bool, Vec<LostEntry>) {
    let _outer = Scope::new(&PLACE, Some((item, component)));
    let _outer = Scope::new(&LOST_PART, false);
    let _outer = Scope::new(&LEVEL, Level::Component);
    let _outer = OuterEntries(ENTRIES.take());
    let value = read();
    (value, LOST_PART.get(), ENTRIES.take())
}

/// Runs a reader for the form of a client: it logs nothing, because the load did. Tells whether
/// the reader left out a part.
pub(crate) fn silent<T>(read: impl FnOnce() -> T) -> (T, bool) {
    let _outer = Scope::new(&MODE, Mode::Partial);
    let _outer = Scope::new(&SILENT, true);
    let _outer = Scope::new(&LOST_PART, false);
    let value = read();
    (value, LOST_PART.get())
}

/// Whether the reads run for the form of a client.
pub(super) fn is_silent() -> bool {
    SILENT.get()
}

/// Reports a part that the current reader leaves out.
pub fn left_out(part: impl FnOnce() -> String) {
    if is_whole() {
        MODE.set(Mode::Whole { left_out: true });
        return;
    }
    LOST_PART.set(true);
    if !is_silent() && !super::nesting::lost_the_next_level() {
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
    let tag = compound.get(name)?;
    let level = LEVEL.get();
    let inner = if level == Level::Component {
        Level::Field
    } else {
        Level::Deeper
    };
    let noted = ENTRIES.with_borrow(Vec::len);
    let value = {
        let _outer = Scope::new(&LEVEL, inner);
        read(tag)
    };
    if inner == Level::Field {
        ENTRIES.with_borrow_mut(|entries| {
            if value.is_none() {
                entries.truncate(noted);
            }
            for entry in entries.iter_mut().skip(noted) {
                if let LostEntry::Item { field, .. } = entry {
                    *field = Some(name.into());
                }
            }
        });
    }
    if value.is_none() {
        note_key(name, tag);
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
    let is_noted = LEVEL.get() != Level::Deeper;
    let mut read_entries = Vec::with_capacity(list.len());
    for (index, tag) in list.iter().enumerate() {
        let (entry, lost_a_part) = {
            let _outer = Scope::new(&LEVEL, Level::Deeper);
            let _outer = Scope::new(&LOST_PART, false);
            (read(tag), LOST_PART.get())
        };
        if lost_a_part {
            LOST_PART.set(true);
        }
        if is_noted && (entry.is_none() || lost_a_part) {
            note_item(tag, entry.is_some().then_some(read_entries.len()));
        }
        if entry.is_none() {
            left_out(|| format!("leaving out {kind} {index}"));
        }
        read_entries.extend(entry);
    }
    read_entries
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

/// The saved text `tag` as a client decodes it, when that differs from `tag`.
#[must_use]
pub fn text_for_client(tag: &NbtTag) -> Option<NbtTag> {
    TextComponent::without_bad_style(tag, &is_known_event)
}

/// The most items inside each other, through the hover events of texts in the data of a holder, that
/// a client gets. The check of each one reads all that is in it again.
const MAX_HOVER_ITEMS: u32 = 4;

/// Whether the item or the entity type of a hover event, or the dialog of a click event, loads.
fn is_known_event(event: &NbtCompound) -> bool {
    match event.get_string("action") {
        Some("show_item") => {
            let level = HOVER_ITEMS.get();
            if is_silent() && level >= MAX_HOVER_ITEMS {
                return false;
            }
            let _outer = Scope::new(&HOVER_ITEMS, level + 1);
            ItemStack::read_whole_item_stack(event).is_some_and(|stack| !stack.is_empty())
        }
        Some("show_entity") => event
            .get_string("id")
            .is_some_and(crate::data_component_impl::is_known_entity),
        Some("show_dialog") => event
            .get_string("dialog")
            .is_none_or(crate::dialogs::is_known),
        _ => true,
    }
}

/// The first `max` items of a list. The others are left out.
pub fn at_most<'a>(items: &'a [NbtTag], max: usize, kind: &str) -> &'a [NbtTag] {
    if items.len() > max {
        if LEVEL.get() != Level::Deeper {
            for item in &items[max..] {
                note_item(item, None);
            }
        }
        left_out(|| format!("leaving out {kind} {max} and later, of {}", items.len()));
        return &items[..max];
    }
    items
}
