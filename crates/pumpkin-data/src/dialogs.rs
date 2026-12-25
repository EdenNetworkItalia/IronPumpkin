//! The dialogs that a text can open. A client does not decode a text that names another one.

use std::collections::HashSet;
use std::sync::{PoisonError, RwLock};

use crate::dynamic::namespaced_name;

/// The dialogs of the data packs, besides the generated ones.
static LOADED: RwLock<Option<HashSet<String>>> = RwLock::new(None);

/// Replaces the dialogs of the data packs. The names have their namespace.
pub fn set_loaded(names: HashSet<String>) {
    *LOADED.write().unwrap_or_else(PoisonError::into_inner) = Some(names);
}

/// Adds a dialog that a plugin registers.
pub fn add_loaded(name: String) {
    let mut names = LOADED.write().unwrap_or_else(PoisonError::into_inner);
    names.get_or_insert_default().insert(name);
}

/// Whether the clients of this server have the dialog `name`.
#[must_use]
pub fn is_known(name: &str) -> bool {
    let name = namespaced_name(name);
    let is_generated = crate::registry::REGISTRY_V_26_4
        .iter()
        .filter(|registry| registry.registry_id == "dialog")
        .flat_map(|registry| registry.entries)
        .any(|entry| namespaced_name(entry.name) == name);
    is_generated
        || LOADED
            .read()
            .unwrap_or_else(PoisonError::into_inner)
            .as_ref()
            .is_some_and(|names| names.contains(&*name))
}
