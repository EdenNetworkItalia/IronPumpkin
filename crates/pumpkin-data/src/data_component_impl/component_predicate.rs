//! The keys of `DataComponentPredicate` and the exact components of `DataComponentMatchers`.

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::snbt::to_snbt;
use pumpkin_nbt::tag::NbtTag;

use crate::data_component::DataComponent;

/// `DataComponentPredicates`: the ids of `DATA_COMPONENT_PREDICATE_TYPE` in registration order,
/// which is the network id.
pub const DATA_COMPONENT_PREDICATE_TYPES: [&str; 15] = [
    "minecraft:damage",
    "minecraft:enchantments",
    "minecraft:stored_enchantments",
    "minecraft:potion_contents",
    "minecraft:custom_data",
    "minecraft:container",
    "minecraft:bundle_contents",
    "minecraft:firework_explosion",
    "minecraft:fireworks",
    "minecraft:writable_book_content",
    "minecraft:written_book_content",
    "minecraft:attribute_modifiers",
    "minecraft:trim",
    "minecraft:jukebox_playable",
    "minecraft:villager/variant",
];

type Decoded = Result<NbtTag, String>;

/// `DataComponentPredicate.Type.CODEC` for a key of a saved `predicates` map: the network id of
/// a predicate type, or else the namespaced id of a component type for an "any value" check.
#[must_use]
pub fn predicate_key(name: &str) -> Option<PredicateKey> {
    let name = parse_identifier(name)?;
    if let Some(id) = DATA_COMPONENT_PREDICATE_TYPES.iter().position(|t| *t == name) {
        return Some(PredicateKey::Type(id));
    }
    if DataComponent::try_from_name(&name).is_some()
        || crate::dynamic_registries::data_component_type_by_name(&name).is_some()
    {
        return Some(PredicateKey::AnyValue(name));
    }
    None
}

/// The two sides of `DataComponentPredicate.Type.CODEC`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PredicateKey {
    /// A predicate type, by network id.
    Type(usize),
    /// An "any value" check of the component type with this id.
    AnyValue(String),
}

/// `DataComponentType.VALUE_MAP_CODEC`: persistent component types with their values. A value
/// is checked by the reader of the fork and written as its saved form.
pub(crate) fn exact_map(value: &NbtTag) -> Decoded {
    let entries = map(value)?;
    let mut out = NbtCompound::new();
    for (name, value) in &entries.child_tags {
        let name = parse_identifier(name)
            .ok_or_else(|| format!("Not a valid resource location: {name}"))?;
        let saved = if let Some(id) = DataComponent::try_from_name(&name) {
            if !id.is_persistent() {
                return Err(format!("Encountered transient component {name}"));
            }
            crate::data_component_impl::read_data(id, value)
                .ok_or_else(|| format!("Invalid value of {name}"))?
                .write_data()
        } else if let Some(entry) = crate::dynamic_registries::data_component_type_by_name(&name) {
            if !entry.persistent {
                return Err(format!("Encountered transient component {name}"));
            }
            if !(entry.validate)(value) {
                return Err(format!("Invalid value of {name}"));
            }
            value.clone()
        } else {
            return Err(format!("Unknown registry key: {name}"));
        };
        out.put(&name, saved);
    }
    Ok(NbtTag::Compound(out))
}

fn map(value: &NbtTag) -> Result<&NbtCompound, String> {
    match value {
        NbtTag::Compound(compound) => Ok(compound),
        value => Err(format!("Not a map: {}", to_snbt(value))),
    }
}

/// `Identifier.CODEC` (`Identifier.read`): a namespace of `[a-z0-9_.-]` other than `..` and a
/// path of `[a-z0-9_.-/]`, split at the first `:`. Returns the namespaced id.
#[must_use]
pub fn parse_identifier(text: &str) -> Option<String> {
    let (namespace, path) = match text.split_once(':') {
        Some(("", path)) => ("minecraft", path),
        Some((namespace, path)) => (namespace, path),
        None => ("minecraft", text),
    };
    let valid_namespace = namespace != ".."
        && namespace
            .bytes()
            .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-'));
    let valid_path = path
        .bytes()
        .all(|b| matches!(b, b'a'..=b'z' | b'0'..=b'9' | b'_' | b'.' | b'-' | b'/'));
    (valid_namespace && valid_path).then(|| format!("{namespace}:{path}"))
}
