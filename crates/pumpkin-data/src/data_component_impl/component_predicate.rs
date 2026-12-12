//! The value codecs of the 15 `DataComponentPredicate` types: a value that a codec of vanilla
//! decodes comes back as the saved form that the codec writes again, and a value that it rejects
//! is an error. The rules follow `NbtOps` and DataFixerUpper:
//! - a record is a compound, and keys that the record does not know are ignored;
//! - an optional field that is present must decode;
//! - a number is any numeric tag, converted as `Number.intValue` or `doubleValue` does;
//! - a boolean is a number that is not zero;
//! - a list is a list tag or a typed array;
//! - an id is an `Identifier`, and a holder set is a `#tag`, one id or a list of ids.
//!
//! What is not checked: the members of a tag (only that the tag exists), and the exact component
//! values and text components, which use the readers of the fork.

use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::snbt::{parse_snbt, to_snbt};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::text::TextComponent;

use crate::data_component::DataComponent;
use crate::data_component_impl::IDSetContent;
use crate::tag::RegistryKey;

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

/// The value of a predicate of the type with this network id, as its codec writes it again.
pub fn decode_partial(type_id: usize, value: &NbtTag) -> Decoded {
    match type_id {
        0 => damage(value),
        1 | 2 => list(value, enchantment),
        3 => potions(value),
        4 => nbt_predicate(value),
        5 | 6 => record(
            value,
            &[optional("items", &|v| collection(v, &item_predicate))],
        ),
        7 => firework_explosion(value),
        8 => record(
            value,
            &[
                optional("explosions", &|v| collection(v, &firework_explosion)),
                optional_any("flight_duration", &ints),
            ],
        ),
        9 => record(value, &[optional("pages", &|v| collection(v, &string))]),
        10 => record(
            value,
            &[
                optional("pages", &|v| collection(v, &text)),
                optional("author", &string),
                optional("title", &string),
                optional_any("generation", &ints),
                optional("resolved", &boolean),
            ],
        ),
        11 => record(
            value,
            &[optional("modifiers", &|v| collection(v, &attribute_entry))],
        ),
        12 => record(
            value,
            &[
                optional("material", &|v| holder_set(v, Registry::TrimMaterial)),
                optional("pattern", &|v| holder_set(v, Registry::TrimPattern)),
            ],
        ),
        13 => record(
            value,
            &[optional("song", &|v| holder_set(v, Registry::JukeboxSong))],
        ),
        14 => holder_set(value, Registry::VillagerType),
        _ => Err(format!("Unknown predicate type {type_id}")),
    }
}

/// The value of an "any value" check (`MapCodec.unitCodec`): any compound, written as `{}`.
pub fn decode_any_value(value: &NbtTag) -> Decoded {
    map(value).map(|_| NbtTag::Compound(NbtCompound::new()))
}

/// `DataComponentPredicate.Type.CODEC` for a key of a saved `predicates` map: the network id of
/// a predicate type, or else the namespaced id of a component type for an "any value" check.
#[must_use]
pub fn predicate_key(name: &str) -> Option<PredicateKey> {
    let name = parse_identifier(name)?;
    if let Some(id) = DATA_COMPONENT_PREDICATE_TYPES
        .iter()
        .position(|t| *t == name)
    {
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

/// `DataComponentPredicate.CODEC`: a map from a predicate key to its value.
fn partial_map(value: &NbtTag) -> Decoded {
    let entries = map(value)?;
    let mut out = NbtCompound::new();
    for (name, value) in &entries.child_tags {
        let (name, decoded) = match predicate_key(name) {
            Some(PredicateKey::Type(id)) => (
                DATA_COMPONENT_PREDICATE_TYPES[id],
                decode_partial(id, value)?,
            ),
            Some(PredicateKey::AnyValue(component)) => {
                out.put(&component, decode_any_value(value)?);
                continue;
            }
            None => return Err(format!("Unknown registry key: {name}")),
        };
        out.put(name, decoded);
    }
    Ok(NbtTag::Compound(out))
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

/// A field of a record: its name, its codec, and whether the codec writes nothing for the
/// default value.
struct Field<'a> {
    name: &'static str,
    decode: &'a dyn Fn(&NbtTag) -> Decoded,
    required: bool,
    omit_empty: bool,
}

/// `optionalFieldOf(name)`.
const fn optional<'a>(name: &'static str, decode: &'a dyn Fn(&NbtTag) -> Decoded) -> Field<'a> {
    Field {
        name,
        decode,
        required: false,
        omit_empty: false,
    }
}

/// `optionalFieldOf(name, MinMaxBounds.ANY)` and the other defaults that write as `{}`: the
/// field is left out when it holds the default.
const fn optional_any<'a>(name: &'static str, decode: &'a dyn Fn(&NbtTag) -> Decoded) -> Field<'a> {
    Field {
        name,
        decode,
        required: false,
        omit_empty: true,
    }
}

/// `fieldOf(name)`.
const fn required<'a>(name: &'static str, decode: &'a dyn Fn(&NbtTag) -> Decoded) -> Field<'a> {
    Field {
        name,
        decode,
        required: true,
        omit_empty: false,
    }
}

fn is_empty_compound(tag: &NbtTag) -> bool {
    matches!(tag, NbtTag::Compound(compound) if compound.child_tags.is_empty())
}

/// `RecordCodecBuilder`.
fn record(value: &NbtTag, fields: &[Field]) -> Decoded {
    let entries = map(value)?;
    let mut out = NbtCompound::new();
    for field in fields {
        match entries.get(field.name) {
            Some(value) => {
                let decoded = (field.decode)(value)?;
                if !(field.omit_empty && is_empty_compound(&decoded)) {
                    out.put(field.name, decoded);
                }
            }
            None if field.required => {
                return Err(format!("No key {} in MapLike", field.name));
            }
            None => {}
        }
    }
    Ok(NbtTag::Compound(out))
}

fn map(value: &NbtTag) -> Result<&NbtCompound, String> {
    match value {
        NbtTag::Compound(compound) => Ok(compound),
        value => Err(format!("Not a map: {}", to_snbt(value))),
    }
}

/// `NbtOps.getStream`: a list tag or a typed array.
fn elements(value: &NbtTag) -> Result<Vec<NbtTag>, String> {
    match value {
        NbtTag::List(values) => Ok(values.clone()),
        NbtTag::ByteArray(values) => Ok(values.iter().map(|v| NbtTag::Byte(*v as i8)).collect()),
        NbtTag::IntArray(values) => Ok(values.iter().map(|v| NbtTag::Int(*v)).collect()),
        NbtTag::LongArray(values) => Ok(values.iter().map(|v| NbtTag::Long(*v)).collect()),
        value => Err(format!("Not a list: {}", to_snbt(value))),
    }
}

/// `Codec.listOf()`.
fn list(value: &NbtTag, element: impl Fn(&NbtTag) -> Decoded) -> Decoded {
    elements(value)?
        .iter()
        .map(element)
        .collect::<Result<_, _>>()
        .map(NbtTag::List)
}

fn number(value: &NbtTag) -> Result<f64, String> {
    match value {
        NbtTag::Byte(v) => Ok(f64::from(*v)),
        NbtTag::Short(v) => Ok(f64::from(*v)),
        NbtTag::Int(v) => Ok(f64::from(*v)),
        #[expect(
            clippy::cast_precision_loss,
            reason = "Long.doubleValue rounds the same way"
        )]
        NbtTag::Long(v) => Ok(*v as f64),
        NbtTag::Float(v) => Ok(f64::from(*v)),
        NbtTag::Double(v) => Ok(*v),
        _ => Err("Not a number".to_owned()),
    }
}

/// `Codec.INT`: `Number.intValue`, which truncates a long and casts a float toward zero.
fn int(value: &NbtTag) -> Result<i32, String> {
    #[expect(clippy::cast_possible_truncation, reason = "Number.intValue truncates")]
    match value {
        NbtTag::Long(v) => Ok(*v as i32),
        value => number(value).map(|v| v as i32),
    }
}

/// `Codec.BOOL` over `NbtOps`: a number that is not zero.
fn boolean(value: &NbtTag) -> Decoded {
    Ok(NbtTag::Byte(i8::from(number(value)? != 0.0)))
}

/// `Codec.STRING`.
fn string(value: &NbtTag) -> Decoded {
    match value {
        NbtTag::String(_) => Ok(value.clone()),
        _ => Err("Not a string".to_owned()),
    }
}

/// `ComponentSerialization.CODEC`, read by the text reader of the fork and written in the form
/// that the client gets.
fn text(value: &NbtTag) -> Decoded {
    TextComponent::try_from_nbt(value)
        .map(|text| {
            text.to_nbt_tag_for_version(&crate::data_component_impl::hash_ops::TEXT_VERSION)
        })
        .ok_or_else(|| "Not a text component".to_owned())
}

/// `Double.compare`: `-0.0` below `0.0`, and `NaN` above everything.
fn java_compare(a: f64, b: f64) -> std::cmp::Ordering {
    match (a.is_nan(), b.is_nan()) {
        (true, true) => std::cmp::Ordering::Equal,
        (true, false) => std::cmp::Ordering::Greater,
        (false, true) => std::cmp::Ordering::Less,
        (false, false) => a.total_cmp(&b),
    }
}

/// `MinMaxBounds.Bounds.createCodec`: a number, or a compound with an optional `min` and
/// `max`. A range with a bound above the other is an error, and a range with equal bounds is
/// written as the number.
fn bounds(value: &NbtTag, as_tag: impl Fn(&NbtTag) -> Result<(NbtTag, f64), String>) -> Decoded {
    let NbtTag::Compound(range) = value else {
        return as_tag(value)
            .map(|(tag, _)| tag)
            .map_err(|error| format!("Failed to parse either. First: Not a map; Second: {error}"));
    };
    let min = range.get("min").map(&as_tag).transpose()?;
    let max = range.get("max").map(&as_tag).transpose()?;
    if let (Some((low_tag, low)), Some((_, high))) = (&min, &max) {
        if java_compare(*low, *high) == std::cmp::Ordering::Greater {
            return Err(format!(
                "Swapped bounds in range: {low} is higher than {high}"
            ));
        }
        // `Double.equals`: the same bits, and every NaN equal.
        if low.to_bits() == high.to_bits() || (low.is_nan() && high.is_nan()) {
            return Ok(low_tag.clone());
        }
    }
    let mut out = NbtCompound::new();
    for (name, bound) in [("min", min), ("max", max)] {
        if let Some((tag, _)) = bound {
            out.put(name, tag);
        }
    }
    Ok(NbtTag::Compound(out))
}

/// `MinMaxBounds.Ints.CODEC`.
fn ints(value: &NbtTag) -> Decoded {
    bounds(value, |v| int(v).map(|i| (NbtTag::Int(i), f64::from(i))))
}

/// `MinMaxBounds.Doubles.CODEC`.
fn doubles(value: &NbtTag) -> Decoded {
    bounds(value, |v| number(v).map(|d| (NbtTag::Double(d), d)))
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

fn identifier(value: &NbtTag) -> Decoded {
    match value {
        NbtTag::String(text) => parse_identifier(text)
            .map(|id| NbtTag::String(id.into()))
            .ok_or_else(|| format!("Not a valid resource location: {text}")),
        _ => Err("Not a string".to_owned()),
    }
}

/// The registries that a predicate refers to.
#[derive(Clone, Copy)]
enum Registry {
    Item,
    Enchantment,
    Potion,
    MobEffect,
    Attribute,
    TrimMaterial,
    TrimPattern,
    JukeboxSong,
    VillagerType,
}

impl Registry {
    /// Whether the registry holds this namespaced id.
    fn contains(self, id: &str) -> bool {
        let vanilla = id.strip_prefix("minecraft:");
        match self {
            Self::Item => <crate::item::Item as IDSetContent>::from_str(id).is_some(),
            Self::Enchantment => crate::Enchantment::from_name(id).is_some(),
            Self::Potion => {
                vanilla.is_some_and(|name| crate::potion::Potion::from_name(name).is_some())
            }
            Self::MobEffect => {
                vanilla.is_some_and(|name| crate::effect::StatusEffect::from_name(name).is_some())
            }
            Self::Attribute => crate::attributes::Attributes::from_name(id).is_some(),
            Self::TrimMaterial => crate::trim_material::TrimMaterial::from_name(id).is_some(),
            Self::TrimPattern => crate::trim_pattern::TrimPattern::from_name(id).is_some(),
            Self::JukeboxSong => vanilla
                .is_some_and(|name| crate::jukebox_song::JukeboxSong::from_name(name).is_some()),
            Self::VillagerType => crate::villager::VillagerType::from_name(id).is_some(),
        }
    }

    /// Whether the registry has this tag. Vanilla 26.3 has tags only in the registries of
    /// [`RegistryKey`], so a tag of another registry is missing.
    fn has_tag(self, tag: &str) -> bool {
        let key = match self {
            Self::Item => {
                if crate::dynamic::data_pack_item_tag(tag).is_some() {
                    return true;
                }
                RegistryKey::Item
            }
            Self::Enchantment => RegistryKey::Enchantment,
            Self::Potion => RegistryKey::Potion,
            _ => return false,
        };
        crate::dynamic::tag_ids(key, tag).is_some()
    }
}

/// `RegistryCodecs.holderSet`: a `#tag` that the registry has, or a compact list of ids that it
/// holds. A list of one id is written as the id.
fn holder_set(value: &NbtTag, registry: Registry) -> Decoded {
    let element = |value: &NbtTag| -> Decoded {
        let id = identifier(value)?;
        match &id {
            NbtTag::String(name) if registry.contains(name) => Ok(id),
            _ => Err(format!(
                "Failed to get element {} from registry",
                to_snbt(value)
            )),
        }
    };
    if let NbtTag::String(text) = value
        && let Some(tag) = text.strip_prefix('#')
    {
        let tag =
            parse_identifier(tag).ok_or_else(|| format!("Not a valid resource location: {tag}"))?;
        return if registry.has_tag(&tag) {
            Ok(NbtTag::String(format!("#{tag}").into()))
        } else {
            Err(format!("Missing tag: '{tag}'"))
        };
    }
    match value {
        NbtTag::String(_) => element(value),
        value => match list(value, element)? {
            NbtTag::List(mut ids) if ids.len() == 1 => Ok(ids.remove(0)),
            ids => Ok(ids),
        },
    }
}

/// `CollectionPredicate.codec`: `contains` (a list of element predicates), `count` (a list of
/// an element predicate and a count range) and `size`.
fn collection(value: &NbtTag, element: &dyn Fn(&NbtTag) -> Decoded) -> Decoded {
    let count_entry =
        |v: &NbtTag| record(v, &[required("test", element), required("count", &ints)]);
    record(
        value,
        &[
            optional("contains", &|v| list(v, element)),
            optional("count", &|v| list(v, count_entry)),
            optional("size", &ints),
        ],
    )
}

/// `DamagePredicate.CODEC`.
fn damage(value: &NbtTag) -> Decoded {
    record(
        value,
        &[
            optional_any("durability", &ints),
            optional_any("damage", &ints),
        ],
    )
}

/// `EnchantmentPredicate.CODEC`.
fn enchantment(value: &NbtTag) -> Decoded {
    record(
        value,
        &[
            optional("enchantments", &|v| holder_set(v, Registry::Enchantment)),
            optional_any("levels", &ints),
        ],
    )
}

/// `PotionsPredicate.CODEC`: potions, and the effects as `MobEffectsPredicate` maps.
fn potions(value: &NbtTag) -> Decoded {
    let effect = |v: &NbtTag| -> Decoded {
        record(
            v,
            &[
                optional_any("amplifier", &ints),
                optional_any("duration", &ints),
                optional("ambient", &boolean),
                optional("visible", &boolean),
            ],
        )
    };
    let effects = |v: &NbtTag| -> Decoded {
        let entries = map(v)?;
        let mut out = NbtCompound::new();
        for (name, value) in &entries.child_tags {
            let NbtTag::String(id) = identifier(&NbtTag::String(name.clone()))? else {
                unreachable!("an identifier is a string");
            };
            if !Registry::MobEffect.contains(&id) {
                return Err(format!("Unknown registry key: {id}"));
            }
            out.put(&id, effect(value)?);
        }
        Ok(NbtTag::Compound(out))
    };
    record(
        value,
        &[
            optional("potions", &|v| holder_set(v, Registry::Potion)),
            optional("effects", &|v| collection(v, &effects)),
        ],
    )
}

/// `NbtPredicate.CODEC` (`TagParser.LENIENT_CODEC`): the SNBT string of a compound, or a
/// compound, written as the SNBT string.
fn nbt_predicate(value: &NbtTag) -> Decoded {
    let compound = match value {
        NbtTag::String(text) => match parse_snbt(text) {
            Some(compound @ NbtTag::Compound(_)) => compound,
            _ => return Err(format!("Not a compound tag: {}", to_snbt(value))),
        },
        NbtTag::Compound(_) => value.clone(),
        value => return Err(format!("Not a compound tag: {}", to_snbt(value))),
    };
    Ok(NbtTag::String(to_snbt(&compound).into()))
}

/// `FireworkExplosionPredicate.FireworkPredicate.CODEC`.
fn firework_explosion(value: &NbtTag) -> Decoded {
    let shape = |v: &NbtTag| -> Decoded {
        match v {
            NbtTag::String(name)
                if matches!(
                    &**name,
                    "small_ball" | "large_ball" | "star" | "creeper" | "burst"
                ) =>
            {
                Ok(v.clone())
            }
            NbtTag::String(name) => Err(format!("Unknown element name:{name}")),
            _ => Err("Not a string".to_owned()),
        }
    };
    record(
        value,
        &[
            optional("shape", &shape),
            optional("has_twinkle", &boolean),
            optional("has_trail", &boolean),
        ],
    )
}

/// `ItemPredicate.CODEC`: items, count and the component matchers, which leave out empty maps.
fn item_predicate(value: &NbtTag) -> Decoded {
    record(
        value,
        &[
            optional("items", &|v| holder_set(v, Registry::Item)),
            optional_any("count", &ints),
            optional_any("components", &exact_map),
            optional_any("predicates", &partial_map),
        ],
    )
}

/// `AttributeModifiersPredicate.EntryPredicate.CODEC`.
fn attribute_entry(value: &NbtTag) -> Decoded {
    let one_of = |names: &'static [&'static str]| {
        move |v: &NbtTag| -> Decoded {
            match v {
                NbtTag::String(name) if names.contains(&&**name) => Ok(v.clone()),
                NbtTag::String(name) => Err(format!("Unknown element name:{name}")),
                _ => Err("Not a string".to_owned()),
            }
        }
    };
    let operation = one_of(&["add_value", "add_multiplied_base", "add_multiplied_total"]);
    let slot = one_of(&[
        "any", "mainhand", "offhand", "hand", "feet", "legs", "chest", "head", "armor", "body",
        "saddle",
    ]);
    record(
        value,
        &[
            optional("attribute", &|v| holder_set(v, Registry::Attribute)),
            optional("id", &identifier),
            optional_any("amount", &doubles),
            optional("operation", &operation),
            optional("slot", &slot),
        ],
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Each line is a predicate type, the SNBT of a value, and what the codec of the type on the
    /// vanilla 26.3 server classes gives for it: `OK` with the value that it writes back, or
    /// `ERROR`. The cases that need a missing tag are left out: the harness lookup creates
    /// every tag it is asked for, where a server registry has only the tags that it loaded.
    #[test]
    fn decodes_values_as_the_vanilla_codecs_do() {
        let mut failures = Vec::new();
        for line in include_str!("component_predicate_vanilla.txt").lines() {
            let mut fields = line.split('\t');
            let (Some(name), Some(input), Some(expected)) =
                (fields.next(), fields.next(), fields.next())
            else {
                panic!("bad fixture line {line}");
            };
            let Some(PredicateKey::Type(id)) = predicate_key(name) else {
                panic!("not a predicate type: {name}");
            };
            let value = parse_snbt(input).unwrap_or_else(|| panic!("bad SNBT {input}"));
            let actual = match decode_partial(id, &value) {
                Ok(decoded) => format!("OK {}", to_snbt(&decoded)),
                Err(_) => "ERROR".to_owned(),
            };
            if actual != expected {
                failures.push(format!("{name} {input}: {actual}, vanilla {expected}"));
            }
        }
        assert!(failures.is_empty(), "{}", failures.join("\n"));
    }

    /// `HolderSetCodec` fails with "Missing tag" when the registry of the server has no such tag
    /// (`MappedRegistry.get(TagKey)` reads the bound tags only). Vanilla 26.3 has no tags of
    /// trim materials or villager types.
    #[test]
    fn a_missing_tag_is_an_error() {
        let cases = [
            (
                "minecraft:enchantments",
                r##"[{enchantments:"#minecraft:nope"}]"##,
            ),
            ("minecraft:trim", r##"{material:"#minecraft:iron"}"##),
            ("minecraft:villager/variant", r##""#minecraft:plains""##),
        ];
        for (name, input) in cases {
            let Some(PredicateKey::Type(id)) = predicate_key(name) else {
                panic!("not a predicate type: {name}");
            };
            assert!(
                decode_partial(id, &parse_snbt(input).unwrap()).is_err(),
                "{input}"
            );
        }
        let id = DATA_COMPONENT_PREDICATE_TYPES
            .iter()
            .position(|t| *t == "minecraft:enchantments")
            .unwrap();
        let tag = parse_snbt(r##"[{enchantments:"#minecraft:non_treasure"}]"##).unwrap();
        assert!(decode_partial(id, &tag).is_ok());
    }

    #[test]
    fn an_any_value_check_takes_a_compound() {
        assert_eq!(
            decode_any_value(&parse_snbt("{a:1}").unwrap()),
            Ok(NbtTag::Compound(NbtCompound::new()))
        );
        assert!(decode_any_value(&NbtTag::Int(1)).is_err());
        assert!(decode_any_value(&NbtTag::List(vec![])).is_err());
    }
}
