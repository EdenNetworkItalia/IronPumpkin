//! The reads and writes of NBT values that several saved files share.

use crate::saved_name::read_saved_text;
use pumpkin_data::packet::CURRENT_MC_VERSION;
use pumpkin_nbt::{compound::NbtCompound, tag::NbtTag};
use pumpkin_util::text::TextComponent;
use pumpkin_util::version::JavaMinecraftVersion;

pub(super) const CURRENT: JavaMinecraftVersion = CURRENT_MC_VERSION;

/// The form that a client decodes. The writers lay only changed keys over the file, so the file
/// keeps the saved form.
pub(super) fn component(tag: &NbtTag) -> TextComponent {
    read_saved_text("saved name", tag).0
}

pub(super) fn component_tag(text: &TextComponent) -> NbtTag {
    text.to_nbt_tag_for_version(&CURRENT)
}

/// A number of any width, as vanilla `Codec.INT` and `Codec.LONG` read it.
pub(super) fn number(tag: &NbtTag) -> Option<i64> {
    match tag {
        NbtTag::Byte(value) => Some(i64::from(*value)),
        NbtTag::Short(value) => Some(i64::from(*value)),
        NbtTag::Int(value) => Some(i64::from(*value)),
        NbtTag::Long(value) => Some(*value),
        _ => None,
    }
}

/// A number of any kind, as vanilla `Codec.FLOAT` and `Codec.DOUBLE` read it.
pub(super) fn decimal(tag: &NbtTag) -> Option<f64> {
    match tag {
        NbtTag::Float(value) => Some(f64::from(*value)),
        NbtTag::Double(value) => Some(*value),
        _ => number(tag).map(|value| value as f64),
    }
}

/// `None`: the value of `key` is not a boolean.
pub(super) fn flag(entry: &NbtCompound, key: &str, absent: bool) -> Option<bool> {
    entry
        .get(key)
        .map_or(Some(absent), |tag| number(tag).map(|value| value != 0))
}

/// The entries of a list, empty for an absent key. `None`: the value is not a list.
pub(super) fn list_of(tag: Option<&NbtTag>) -> Option<&[NbtTag]> {
    match tag {
        None => Some(&[]),
        Some(NbtTag::List(entries)) => Some(entries),
        Some(_) => None,
    }
}

/// Vanilla leaves an empty collection out of a file.
pub(super) fn put_nonempty(entry: &mut NbtCompound, key: &str, list: Vec<NbtTag>) {
    if list.is_empty() {
        entry.child_tags.remove(key);
    } else {
        entry.put_list(key, list);
    }
}
