use std::any::Any;
use std::borrow::Cow;
use std::collections::HashMap;

use pumpkin_nbt::tag::NbtTag;

use crate::data_component::DataComponent;
use crate::data_component_impl::{DataComponentImpl, hash_ops};
use crate::dynamic::namespaced_name;
use crate::item_stack::partial::LostEntry;
use crate::item_stack::{for_save, is_for_client};

/// A component whose saved form did not load in full: the value of the parts that did, and the
/// saved form. The server uses the value and a client gets it. A save writes the saved form back
/// unchanged, so the other parts work again once the server reads them.
///
/// When the game changes the value, the save has the new value and the entries that did not load.
/// They leave the stack only when the game removes or replaces the whole component.
pub(crate) struct PartlyRead {
    value: Box<dyn DataComponentImpl>,
    saved: NbtTag,
    /// The hash of what the value that `saved` belongs to would save. It covers the parts that the
    /// component hash leaves out, such as the kept parts of a stack inside the value.
    written: u32,
    entries: Vec<KeptEntry>,
}

/// A saved entry that did not load in full.
#[derive(Clone)]
enum KeptEntry {
    Key {
        name: Box<str>,
        saved: NbtTag,
    },
    Item {
        field: Option<Box<str>>,
        saved: NbtTag,
        /// The hash of what the loaded part of the entry would save. `None` when nothing loaded.
        written: Option<u32>,
    },
}

/// The list that is the value, or that is its field `field`.
fn list<'a>(value: &'a NbtTag, field: Option<&str>) -> Option<&'a [NbtTag]> {
    match field {
        None => value.extract_list(),
        Some(field) => value.extract_compound()?.get_list(field),
    }
}

/// The list component `value` with saved entries that its reader does not take, so that they stay
/// with the value.
#[must_use]
pub fn with_unread_items(
    value: Box<dyn DataComponentImpl>,
    items: Vec<NbtTag>,
) -> Box<dyn DataComponentImpl> {
    if items.is_empty() {
        return value;
    }
    let mut saved = for_save(|| value.write_data());
    if let NbtTag::List(list) = &mut saved {
        list.extend(items.iter().cloned());
    }
    let entries = items.into_iter().map(|saved| LostEntry::Item {
        field: None,
        saved,
        read_as: None,
    });
    let entries = entries.collect();
    PartlyRead::new(value, saved, entries).to_dyn()
}

impl PartlyRead {
    pub(crate) fn new(
        value: Box<dyn DataComponentImpl>,
        saved: NbtTag,
        entries: Vec<LostEntry>,
    ) -> Self {
        let written = for_save(|| value.write_data());
        let entries = entries
            .into_iter()
            .filter_map(|entry| match entry {
                LostEntry::Key { name, saved } => Some(KeptEntry::Key { name, saved }),
                LostEntry::Item {
                    field,
                    saved,
                    read_as,
                } => Some(KeptEntry::Item {
                    written: match read_as {
                        Some(index) => {
                            Some(hash_ops::nbt(list(&written, field.as_deref())?.get(index)?))
                        }
                        None => None,
                    },
                    field,
                    saved,
                }),
            })
            .collect();
        Self {
            value,
            saved,
            written: hash_ops::nbt(&written),
            entries,
        }
    }

    /// Puts the kept entries into `value`, the saved form of a changed value. An entry that loaded
    /// in part gets its saved form back when the game did not change it.
    fn merge_into(&self, value: &mut NbtTag) {
        type Changed<'a> = HashMap<(Option<&'a str>, u32), Vec<&'a NbtTag>>;
        let mut read_in_part = Changed::new();
        for entry in self.entries.iter().rev() {
            if let KeptEntry::Item {
                field,
                saved,
                written: Some(written),
            } = entry
            {
                let place = (field.as_deref(), *written);
                read_in_part.entry(place).or_default().push(saved);
            }
        }
        let mut fields: Vec<_> = read_in_part.keys().map(|(field, _)| *field).collect();
        fields.sort_unstable();
        fields.dedup();
        for field in fields {
            for item in list_mut(value, field, false).into_iter().flatten() {
                if let Some(saved) = read_in_part
                    .get_mut(&(field, hash_ops::nbt(item)))
                    .and_then(Vec::pop)
                {
                    *item = saved.clone();
                }
            }
        }
        for entry in &self.entries {
            match entry {
                KeptEntry::Key { name, saved } => {
                    // The save can name the same entry without its namespace.
                    if let NbtTag::Compound(value) = value
                        && !value.has(name)
                        && !value.has(&namespaced_name(name))
                    {
                        value.put(name, saved.clone());
                    }
                }
                KeptEntry::Item {
                    field,
                    saved,
                    written: None,
                } => {
                    if let Some(list) = list_mut(value, field.as_deref(), true) {
                        list.push(saved.clone());
                    }
                }
                KeptEntry::Item { .. } => {}
            }
        }
    }
}

/// [`list`] for a change. `create` makes a field that the writer leaves out when it is empty.
fn list_mut<'a>(
    value: &'a mut NbtTag,
    field: Option<&str>,
    create: bool,
) -> Option<&'a mut Vec<NbtTag>> {
    let list = match (field, value) {
        (None, value) => value,
        (Some(field), NbtTag::Compound(value)) => {
            if create && !value.has(field) {
                value.put_list(field, Vec::new());
            }
            value.child_tags.get_mut(field)?
        }
        _ => return None,
    };
    match list {
        NbtTag::List(list) => Some(list),
        _ => None,
    }
}

impl DataComponentImpl for PartlyRead {
    fn write_data(&self) -> NbtTag {
        if is_for_client() {
            return self.value.write_data();
        }
        let mut value = self.value.write_data();
        if hash_ops::nbt(&value) == self.written {
            return self.saved.clone();
        }
        self.merge_into(&mut value);
        value
    }
    fn saved_form(&self) -> Option<Cow<'_, NbtTag>> {
        let mut value = for_save(|| self.value.write_data());
        if hash_ops::nbt(&value) == self.written {
            return Some(Cow::Borrowed(&self.saved));
        }
        if self.entries.is_empty() {
            return None;
        }
        self.merge_into(&mut value);
        Some(Cow::Owned(value))
    }
    fn unread_items(&self) -> Vec<&NbtTag> {
        let unread = |entry| match entry {
            &KeptEntry::Item {
                field: None,
                ref saved,
                written: None,
            } => Some(saved),
            _ => None,
        };
        self.entries.iter().filter_map(unread).collect()
    }
    fn get_hash(&self) -> i32 {
        self.value.get_hash()
    }
    fn equal(&self, other: &dyn DataComponentImpl) -> bool {
        self.value.equal(other)
    }
    #[expect(
        clippy::unreachable,
        reason = "only `get` and `set_data_component` call it, with the type of a value"
    )]
    fn get_enum() -> DataComponent {
        unreachable!("the wrapper has the type of its value")
    }
    fn get_self_enum(&self) -> DataComponent {
        self.value.get_self_enum()
    }
    fn to_dyn(self) -> Box<dyn DataComponentImpl> {
        Box::new(self)
    }
    fn clone_dyn(&self) -> Box<dyn DataComponentImpl> {
        Box::new(Self {
            value: self.value.clone_dyn(),
            saved: self.saved.clone(),
            written: self.written,
            entries: self.entries.clone(),
        })
    }
    /// The typed value, which `get` and `get_mut` cast to.
    fn as_any(&self) -> &dyn Any {
        self.value.as_any()
    }
    fn as_mut_any(&mut self) -> &mut dyn Any {
        self.value.as_mut_any()
    }
}
