//! The parts of a saved stack that the server cannot use. They stay on the stack and the next save
//! writes them back unchanged, so they work again when their mod or data pack returns.
//!
//! An item with an unknown id is a stack of one [`dynamic::unknown_item`] that holds its whole
//! record. A component that does not load stays under its saved name. A part leaves the stack when
//! the game replaces or removes the component. No client and no typed getter gives it out. A
//! plugin can carry it only inside the saved form of a stack.

use std::cell::Cell;
use std::collections::HashSet;
use std::sync::{Mutex, PoisonError};

use super::*;
use crate::dynamic::{self, ContentIds, ContentKind};

#[cfg(target_pointer_width = "64")]
const _: () = assert!(size_of::<ItemStack>() <= 72);

/// The most messages that [`log_once`] remembers. Later ones are not logged.
const MAX_LOGGED: usize = 1024;

thread_local! {
    static FOR_CLIENT: Cell<bool> = const { Cell::new(false) };
}

/// Runs `write` so that the stacks and components that it writes to NBT have the form for a
/// client, at any depth: without the parts that did not load, and with the display item of a
/// placeholder.
pub fn for_client<T>(write: impl FnOnce() -> T) -> T {
    with_form(true, write)
}

/// Runs `write` with the saved form, also inside of [`for_client`].
pub(crate) fn for_save<T>(write: impl FnOnce() -> T) -> T {
    with_form(false, write)
}

fn with_form<T>(for_client: bool, write: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            FOR_CLIENT.set(self.0);
        }
    }
    let _outer = Restore(FOR_CLIENT.replace(for_client));
    write()
}

/// Whether the current NBT goes to a client, see [`for_client`].
#[must_use]
pub fn is_for_client() -> bool {
    FOR_CLIENT.get()
}

/// Logs a message that did not appear before: a chest of one absent mod gives one line and not one
/// per slot and load.
fn log_once(message: String) {
    if partial::is_silent() {
        return;
    }
    static LOGGED: Mutex<Option<HashSet<String>>> = Mutex::new(None);
    let mut logged = LOGGED.lock().unwrap_or_else(PoisonError::into_inner);
    let logged = logged.get_or_insert_default();
    if logged.len() < MAX_LOGGED && !logged.contains(&message) {
        tracing::warn!("{message}");
        logged.insert(message);
    }
}

/// The name of the item that a client has for `item`: the display item of a placeholder, whose
/// name no client knows, and else its own name.
#[must_use]
pub fn client_item_name(item: &Item) -> Cow<'static, str> {
    let is_placeholder =
        item.id >= Item::COUNT && dynamic::is_placeholder(ContentKind::Item, item.registry_key);
    let shown = is_placeholder
        .then(|| Item::from_id(item.to_java_network_id(ContentIds::Display)))
        .flatten();
    namespaced_name(shown.map_or(item.registry_key, |shown| shown.registry_key))
}

impl ItemStack {
    /// Whether the stack stands for a saved item that neither a mod nor the content manifest
    /// knows. It moves and drops as one item, and it takes part in no recipe and no trade.
    #[must_use]
    pub fn is_unknown(&self) -> bool {
        self.item.id >= Item::COUNT && self.item.registry_key == dynamic::UNKNOWN_ITEM
    }

    /// The placeholder that keeps `record`. `None` for a caller that takes no partial result, and
    /// before the content registries freeze.
    pub(super) fn read_unknown(record: &NbtCompound) -> Option<Self> {
        if partial::is_whole() {
            partial::left_out(String::new);
            return None;
        }
        let mut stack = Self::new(1, dynamic::unknown_item()?);
        // `Slot` belongs to the list of the holder, which writes its own.
        for (name, tag) in record
            .child_tags
            .iter()
            .filter(|(name, _)| &***name != "Slot")
        {
            stack.unread.keep(name, tag.clone());
        }
        let id = record.get_string("id").unwrap_or("without an id");
        log_once(format!(
            "A saved item {id} does not load. It stays in the save as it is, and players see a placeholder. Other stacks of it are not logged"
        ));
        Some(stack)
    }

    /// The saved record of an unknown item.
    pub(super) fn unknown_record(&self) -> Option<NbtCompound> {
        if !self.is_unknown() || self.unread.is_empty() || is_for_client() {
            return None;
        }
        let mut record = NbtCompound::new();
        self.unread.write_into(&mut record);
        Some(record)
    }

    /// The stack without the parts that did not load, at any depth: what a copy gets. An unknown
    /// item is its display item.
    #[must_use]
    pub fn without_unread(self) -> Self {
        let shown = for_client(|| self.to_nbt());
        if for_save(|| self.to_nbt()) == shown {
            return self;
        }
        let Some(mut copy) = shown.and_then(|shown| Self::read_item_stack(&shown)) else {
            return Self::EMPTY.clone();
        };
        // The saved form has no transient component.
        let transient = self.patch.into_iter().filter(|(id, _)| !id.is_persistent());
        copy.patch.extend(transient);
        copy
    }

    /// The item id that the stack is written with.
    pub(super) fn written_id(&self) -> String {
        if is_for_client() {
            client_item_name(self.item).into_owned()
        } else {
            namespaced_name(self.item.registry_key).into_owned()
        }
    }

    /// Keeps the saved component `name`, which does not load.
    pub(super) fn keep_unread(&mut self, name: &str, tag: &NbtTag) {
        if partial::is_whole() {
            partial::left_out(String::new);
            return;
        }
        self.unread.keep(name, tag.clone());
        log_once(format!(
            "{name} of a saved {} does not load. It stays in the save as it is and has no effect. Other stacks with it are not logged",
            self.item.registry_key
        ));
    }

    /// Reads the saved value `name` of a mod component. `false` when it does not load.
    pub(super) fn read_custom_component(&mut self, name: &str, data: &NbtTag) -> bool {
        let type_of = crate::dynamic_registries::data_component_type_by_name;
        // A mod component has no default on the item, so there is nothing to remove.
        if name
            .strip_prefix('!')
            .is_some_and(|name| type_of(name).is_some())
        {
            return true;
        }
        let Some(entry) = type_of(name).filter(|entry| entry.persistent && (entry.validate)(data))
        else {
            return false;
        };
        self.set_custom_component(entry.id, data.clone());
        true
    }

    /// The kept components, for a stack of another item that gets all components of this one.
    pub(super) fn unread_components(&self) -> Unread<NbtCompound> {
        if self.is_unknown() {
            return Unread::new();
        }
        self.unread.clone()
    }

    /// Adds the kept components to the saved ones.
    pub(super) fn write_unread_components(&self, components: &mut NbtCompound) {
        if !self.is_unknown() && !is_for_client() {
            self.unread.write_into(components);
        }
    }

    /// Drops the kept component `name`, which the game replaces or removes.
    pub(super) fn forget_unread(&mut self, name: &str) {
        if self.unread.is_empty() || self.is_unknown() {
            return;
        }
        for name in [name, name.strip_prefix("minecraft:").unwrap_or(name)] {
            self.unread.remove(name);
            self.unread.remove(&format!("!{name}"));
        }
    }

    /// Takes the entry of a component out of the patch, so that the stack has the default of its
    /// item again.
    pub fn reset_data_component(&mut self, id: DataComponent) {
        self.forget_unread(id.to_name());
        self.patch.retain(|(entry, _)| *entry != id);
    }
}
