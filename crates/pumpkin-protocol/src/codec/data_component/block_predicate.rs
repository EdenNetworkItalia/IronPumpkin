//! The network form of `AdventureModePredicate`, the value of `can_place_on` and `can_break`.
//!
//! The decoder builds the typed predicate of `pumpkin_data`, which checks each partial predicate
//! value with the codec of its type, and the encoder writes it back. The map fields are written
//! in id order, where vanilla writes them in the order of its hash maps.

use std::borrow::Cow;

use pumpkin_data::Block;
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::adventure_predicate::{
    MAX_ADVENTURE_PREDICATES, MAX_STATE_PROPERTIES,
};
use pumpkin_data::data_component_impl::component_predicate::{
    DATA_COMPONENT_PREDICATE_TYPES, ExactComponent, PredicateKey,
};
use pumpkin_data::data_component_impl::{
    AdventureModePredicate, BlockPredicate, IDSet, PartialPredicate, ValueMatcher,
};
use pumpkin_data::dynamic::{self, ContentIds};
use pumpkin_data::dynamic_registries;
use pumpkin_data::tag::RegistryKey;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::version::JavaMinecraftVersion;

use super::{deserialize, deserialize_idset, serialize, serialize_idset};
use crate::codec::item_stack_seralizer::{
    component_id, custom_component_bytes, custom_component_type, enter_item_nesting,
    read_custom_component,
};
use crate::codec::var_int::VarInt;
use crate::ser::{NetworkReadExt, NetworkWriteExt, ReadingError, WritingError};

/// `ByteBufCodecs.list(64)` of `DataComponentPredicate.STREAM_CODEC`.
const MAX_PARTIAL_PREDICATES: usize = 64;

fn write_error(message: impl Into<String>) -> WritingError {
    WritingError::Message(message.into())
}

fn read_error(message: impl Into<String>) -> ReadingError {
    ReadingError::Message(message.into())
}

fn count(len: usize) -> Result<VarInt, WritingError> {
    i32::try_from(len)
        .map(VarInt)
        .map_err(|_| write_error("Adventure mode predicate is too large"))
}

pub(super) fn serialize_adventure_predicate(
    predicate: &AdventureModePredicate,
    seq: &mut impl NetworkWriteExt,
    ids: ContentIds,
) -> Result<(), WritingError> {
    seq.write_var_int(&count(predicate.predicates.len())?)?;
    for predicate in &predicate.predicates {
        serialize_block_predicate(predicate, seq, ids)?;
    }
    Ok(())
}

/// Whether a client in this mode has the tags that a predicate in its NBT form names. The packet
/// of a client that lacks one does not decode. Every string that starts with `#` counts as a tag.
pub(super) fn knows_tags(value: &NbtTag, ids: ContentIds) -> bool {
    match value {
        NbtTag::String(text) => text.strip_prefix('#').is_none_or(|tag| {
            [
                RegistryKey::Block,
                RegistryKey::Item,
                RegistryKey::Enchantment,
                RegistryKey::Potion,
            ]
            .into_iter()
            .any(|key| dynamic::is_network_tag(key, tag, ids))
        }),
        NbtTag::List(values) => values.iter().all(|value| knows_tags(value, ids)),
        NbtTag::Compound(fields) => fields
            .child_tags
            .values()
            .all(|value| knows_tags(value, ids)),
        _ => true,
    }
}

/// `BlockPredicate.STREAM_CODEC`.
fn serialize_block_predicate(
    predicate: &BlockPredicate,
    seq: &mut impl NetworkWriteExt,
    ids: ContentIds,
) -> Result<(), WritingError> {
    let mut tags_known = predicate
        .predicates
        .iter()
        .map(|partial| knows_tags(partial.value(), ids));
    if predicate.missing_tag.is_some() || !tags_known.all(|known| known) {
        // An empty set of blocks, which matches nothing, and no other field.
        let nothing = BlockPredicate {
            blocks: Some(IDSet::IDs(Cow::Borrowed(&[]))),
            ..BlockPredicate::default()
        };
        return serialize_block_predicate(&nothing, seq, ids);
    }
    match &predicate.blocks {
        Some(blocks) => {
            seq.write_bool(true)?;
            serialize_idset(blocks, seq, ids)?;
        }
        None => seq.write_bool(false)?,
    }
    match &predicate.state {
        Some(state) => {
            seq.write_bool(true)?;
            serialize_state(state, seq)?;
        }
        None => seq.write_bool(false)?,
    }
    match &predicate.nbt {
        Some(nbt) => {
            seq.write_bool(true)?;
            seq.write_nbt(NbtTag::Compound(nbt.clone()))?;
        }
        None => seq.write_bool(false)?,
    }
    serialize_exact(&predicate.components, seq, ids)?;
    serialize_partial(&predicate.predicates, seq, ids)
}

/// `StatePropertiesPredicate.STREAM_CODEC`.
fn serialize_state(
    state: &[(String, ValueMatcher)],
    seq: &mut impl NetworkWriteExt,
) -> Result<(), WritingError> {
    seq.write_var_int(&count(state.len())?)?;
    for (name, matcher) in state {
        seq.write_string(name)?;
        match matcher {
            ValueMatcher::Exact(value) => {
                seq.write_bool(true)?;
                seq.write_string(value)?;
            }
            ValueMatcher::Range { min, max } => {
                seq.write_bool(false)?;
                for bound in [min, max] {
                    match bound {
                        Some(value) => {
                            seq.write_bool(true)?;
                            seq.write_string(value)?;
                        }
                        None => seq.write_bool(false)?,
                    }
                }
            }
        }
    }
    Ok(())
}

/// Whether a client in this mode knows the component type. A client that did not sync the
/// registries has no mod component type.
fn is_known(component: &ExactComponent, ids: ContentIds) -> bool {
    ids == ContentIds::Real || matches!(component, ExactComponent::Vanilla(_))
}

/// `DataComponentExactPredicate.STREAM_CODEC`: the id and the value of each component.
fn serialize_exact(
    components: &[ExactComponent],
    seq: &mut impl NetworkWriteExt,
    ids: ContentIds,
) -> Result<(), WritingError> {
    let known = || {
        components
            .iter()
            .filter(|component| is_known(component, ids))
    };
    seq.write_var_int(&count(known().count())?)?;
    for component in known() {
        match component {
            ExactComponent::Vanilla(value) => {
                let id = value.get_self_enum();
                seq.write_var_int(&VarInt(i32::from(id.to_id())))?;
                serialize(id, value.as_ref(), seq, ids)?;
            }
            ExactComponent::Custom(entry, value) => {
                seq.write_var_int(&VarInt(i32::from(entry.id)))?;
                seq.write_slice(&custom_component_bytes(entry.id, value)?)?;
            }
        }
    }
    Ok(())
}

/// `DataComponentPredicate.STREAM_CODEC`: the side of `DataComponentPredicate.Type` with its
/// id, then the value as a network NBT tag.
fn serialize_partial(
    predicates: &[PartialPredicate],
    seq: &mut impl NetworkWriteExt,
    ids: ContentIds,
) -> Result<(), WritingError> {
    let mut entries = Vec::with_capacity(predicates.len());
    for predicate in predicates {
        let (is_type, id) = match predicate.key() {
            PredicateKey::Type(id) => (true, count(*id)?),
            PredicateKey::AnyValue(name) => {
                if let Some(id) = DataComponent::try_from_name(name) {
                    (false, VarInt(i32::from(id.to_id())))
                } else if let Some(entry) = dynamic_registries::data_component_type_by_name(name) {
                    if ids == ContentIds::Display {
                        continue;
                    }
                    (false, VarInt(i32::from(entry.id)))
                } else {
                    return Err(write_error(format!("Unknown component {name}")));
                }
            }
        };
        entries.push((is_type, id, predicate.value()));
    }
    if entries.len() > MAX_PARTIAL_PREDICATES {
        return Err(write_error(format!(
            "{} predicates exceeded max size of {MAX_PARTIAL_PREDICATES}",
            entries.len()
        )));
    }
    seq.write_var_int(&count(entries.len())?)?;
    for (is_type, id, value) in entries {
        seq.write_bool(is_type)?;
        seq.write_var_int(&id)?;
        seq.write_nbt(value.clone())?;
    }
    Ok(())
}

pub(super) fn deserialize_adventure_predicate(
    seq: &mut impl NetworkReadExt,
) -> Result<AdventureModePredicate, ReadingError> {
    let len = bounded_list_len(seq, MAX_ADVENTURE_PREDICATES)?;
    // The stream codec takes an empty list, and `ItemStack.validatedStreamCodec` refuses it.
    if len == 0 {
        return Err(read_error("List must have contents"));
    }
    let mut predicates = Vec::with_capacity(len);
    for _ in 0..len {
        // The exact components of a predicate can hold another predicate, so each predicate is
        // one level of the item stack nesting limit.
        let _nesting = enter_item_nesting()?;
        predicates.push(deserialize_block_predicate(seq)?);
    }
    Ok(AdventureModePredicate { predicates })
}

/// `BlockPredicate.STREAM_CODEC`.
fn deserialize_block_predicate(
    seq: &mut impl NetworkReadExt,
) -> Result<BlockPredicate, ReadingError> {
    let mut predicate = BlockPredicate::default();
    if seq.get_bool()? {
        predicate.blocks = Some(deserialize_idset::<Block>(seq)?);
    }
    if seq.get_bool()? {
        predicate.state = Some(deserialize_state(seq)?);
    }
    if seq.get_bool()? {
        // `NbtPredicate.STREAM_CODEC` is `COMPOUND_TAG`.
        match seq.get_nbt_with_version(&JavaMinecraftVersion::V_26_4)? {
            Some(NbtTag::Compound(nbt)) => predicate.nbt = Some(nbt),
            Some(_) => return Err(read_error("Not a compound tag")),
            None => return Err(read_error("Expected non-null compound tag")),
        }
    }
    predicate.components = deserialize_exact(seq)?;
    predicate
        .set_predicates(deserialize_partial(seq)?)
        .map_err(read_error)?;
    Ok(predicate)
}

/// A list length of vanilla `ByteBufCodecs.list()`. A negative length is an error: vanilla makes
/// an `ArrayList` with it.
fn list_len(seq: &mut impl NetworkReadExt) -> Result<usize, ReadingError> {
    let len = seq.get_var_int()?.0;
    usize::try_from(len).map_err(|_| read_error(format!("Illegal capacity: {len}")))
}

fn bounded_list_len(seq: &mut impl NetworkReadExt, max: usize) -> Result<usize, ReadingError> {
    let len = list_len(seq)?;
    if len > max {
        return Err(ReadingError::TooLarge(format!(
            "{len} elements exceeded max size of {max}"
        )));
    }
    Ok(len)
}

/// `StatePropertiesPredicate.STREAM_CODEC`. A property named twice is a decode error: the map
/// collector of the saved form throws on it.
fn deserialize_state(
    seq: &mut impl NetworkReadExt,
) -> Result<Vec<(String, ValueMatcher)>, ReadingError> {
    let mut state: Vec<(String, ValueMatcher)> = Vec::new();
    for _ in 0..bounded_list_len(seq, MAX_STATE_PROPERTIES)? {
        let name = String::from(seq.get_str()?);
        let matcher = if seq.get_bool()? {
            ValueMatcher::Exact(seq.get_str()?.into())
        } else {
            let min = if seq.get_bool()? {
                Some(seq.get_str()?.into())
            } else {
                None
            };
            let max = if seq.get_bool()? {
                Some(seq.get_str()?.into())
            } else {
                None
            };
            ValueMatcher::Range { min, max }
        };
        if state.iter().any(|(known, _)| *known == name) {
            return Err(read_error(format!("Duplicate property {name}")));
        }
        state.push((name, matcher));
    }
    state.sort_by(|a, b| a.0.cmp(&b.0));
    Ok(state)
}

/// `DataComponentExactPredicate.STREAM_CODEC`. A component that has no saved form is read and
/// left out, as the codec of vanilla does.
fn deserialize_exact(seq: &mut impl NetworkReadExt) -> Result<Vec<ExactComponent>, ReadingError> {
    let mut exact = Vec::new();
    let mut read_ids = Vec::new();
    for _ in 0..list_len(seq)? {
        let id = seq.get_var_int()?.0;
        if read_ids.contains(&id) {
            return Err(read_error(format!("Duplicate component {id}")));
        }
        read_ids.push(id);
        if let Some(entry) = custom_component_type(id) {
            let value = read_custom_component(entry, seq)?;
            if entry.persistent {
                exact.push(ExactComponent::custom(entry, value).map_err(read_error)?);
            }
            continue;
        }
        let component = component_id(id)?;
        let value = deserialize(component, seq)?;
        if component.is_persistent() {
            exact.push(ExactComponent::from_network(value).map_err(read_error)?);
        }
    }
    exact.sort_by_key(ExactComponent::name);
    Ok(exact)
}

/// `DataComponentPredicate.STREAM_CODEC`: each value is decoded with the codec of its type.
fn deserialize_partial(
    seq: &mut impl NetworkReadExt,
) -> Result<Vec<PartialPredicate>, ReadingError> {
    let len = bounded_list_len(seq, MAX_PARTIAL_PREDICATES)?;
    let mut partial = Vec::with_capacity(len);
    for _ in 0..len {
        let key = if seq.get_bool()? {
            let id = seq.get_var_int()?.0;
            usize::try_from(id)
                .ok()
                .filter(|id| *id < DATA_COMPONENT_PREDICATE_TYPES.len())
                .map(PredicateKey::Type)
                .ok_or_else(|| read_error(format!("Unknown predicate type {id}")))?
        } else {
            let id = seq.get_var_int()?.0;
            PredicateKey::AnyValue(match custom_component_type(id) {
                Some(entry) => entry.name.to_owned(),
                None => component_id(id)?.to_name().to_owned(),
            })
        };
        let value = seq
            .get_nbt_with_version(&JavaMinecraftVersion::V_26_4)?
            .ok_or_else(|| read_error("Expected non-null compound tag"))?;
        partial.push(PartialPredicate::new(key, &value).map_err(read_error)?);
    }
    Ok(partial)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::data_component::{deserialize, serialize};
    use pumpkin_data::data_component_impl::{CanPlaceOnImpl, DataComponentImpl};
    use pumpkin_nbt::compound::NbtCompound;
    use pumpkin_nbt::snbt::parse_snbt;

    /// A predicate that the vanilla 26.4.1 server code encoded: its saved form (`AdventureModePredicate.CODEC`
    /// over `NbtOps`, printed), the bytes of `AdventureModePredicate.STREAM_CODEC` and the hash
    /// of `TypedDataComponent.encodeValue` over `HashOps.CRC32C_INSTANCE`. Each value comes
    /// from a run of the vanilla server jar (sha1 20079a472e74225dc17f924ae69eb7710b372f58)
    /// with bootstrapped built-in registries, on a predicate parsed from its saved form (or built
    /// with `DataComponentMatchers.Builder` for `any_value`).
    struct Vanilla {
        name: &'static str,
        saved: &'static str,
        wire: &'static str,
        hash: i32,
    }

    const VANILLA: &[Vanilla] = &[
        Vanilla {
            name: "headline",
            saved: r#"{blocks:"minecraft:stone",components:{"minecraft:damage":5},nbt:"{foo:1b}",predicates:{"minecraft:damage":{durability:{min:1}}},state:{facing:"north"}}"#,
            wire: "01010201010106666163696e6701056e6f727468010a010003666f6f01000103050101000a0a000a6475726162696c6974790300036d696e000000010000",
            hash: -1838823506,
        },
        Vanilla {
            name: "kitchen_sink",
            saved: r#"{blocks:"minecraft:stone",components:{"minecraft:damage":5,"minecraft:max_stack_size":16},nbt:'{ba:[B;1B],bar:[1,2],c:{a:2,z:1},d:1.0d,f:2.5f,foo:1b,ia:[I;1,2],l:5L,la:[L;3L],s:"x",sh:3s}',predicates:{"minecraft:custom_data":"{a:1}","minecraft:damage":{durability:{min:1}}},state:{age:{max:"3",min:"1"},facing:"north",lit:{max:"true"},waterlogged:{}}}"#,
            wire: "0101020101040b77617465726c6f67676564000000036c6974000001047472756506666163696e6701056e6f7274680361676500010131010133010a09000362617203000000020000000100000002080001730001780a00016303000161000000020300017a0000000100060001643ff0000000000000020002736800030c00026c610000000100000000000000030500016640200000010003666f6f010b000269610000000200000001000000020400016c0000000000000005070002626100000001010002011003050201000a0a000a6475726162696c6974790300036d696e00000001000001040800057b613a317d",
            hash: 1968213995,
        },
        Vanilla {
            name: "two_predicates",
            saved: r#"[{blocks:"minecraft:stone"},{blocks:["minecraft:dirt","minecraft:grass_block"]}]"#,
            wire: "02010201000000000103090800000000",
            hash: 205748552,
        },
        Vanilla {
            name: "empty_state",
            saved: r"{state:{}}",
            wire: "01000100000000",
            hash: 281125914,
        },
        Vanilla {
            name: "nbt_escapes",
            saved: r#"{nbt:'{a:"it\'s",b:\'q"\',c:"line\\nbreak",d:1.0E10d,e:1.0E-5f,"minecraft:k":0b,x:"both \' and \\" here"}'}"#,
            wire: "010000010a08000161000469742773080001620002712208000163000a6c696e650a627265616b060001644202a05f20000000050001653727c5ac01000b6d696e6563726166743a6b00080001780011626f7468202720616e6420222068657265000000",
            hash: 260567847,
        },
        Vanilla {
            name: "nbt_only",
            saved: r#"{nbt:"{}"}"#,
            wire: "010000010a000000",
            hash: 1136666145,
        },
        Vanilla {
            name: "exact_two",
            saved: r#"{components:{"minecraft:damage":7,"minecraft:max_stack_size":1}}"#,
            wire: "01000000020101030700",
            hash: -1373455495,
        },
        Vanilla {
            name: "partials",
            saved: r#"{predicates:{"minecraft:custom_data":"{a:1}","minecraft:fireworks":{flight_duration:{min:1}}}}"#,
            wire: "01000000000201080a0a000f666c696768745f6475726174696f6e0300036d696e00000001000001040800057b613a317d",
            hash: 700882456,
        },
        Vanilla {
            name: "range",
            saved: r#"{blocks:"minecraft:oak_stairs",state:{half:{min:"bottom"},shape:"straight"}}"#,
            wire: "010102f40101020468616c66000106626f74746f6d0005736861706501087374726169676874000000",
            hash: -1223450917,
        },
        Vanilla {
            name: "empty",
            saved: r"{}",
            wire: "010000000000",
            hash: -982207288,
        },
        Vanilla {
            name: "any_value",
            saved: r#"{predicates:{"minecraft:enchantments":{},"minecraft:food":{}}}"#,
            wire: "010000000002000d0a0000170a00",
            hash: -164434159,
        },
    ];

    /// `any_value` with an "any value" check on each of the 15 components that share their
    /// name with a predicate type, built with `DataComponentMatchers.Builder.any`.
    const ANY_15_WIRE: &str = "01000000000f00030a00000d0a00002e0a0000360a0000000a00004e0a0000350a0000470a0000480a0000390a00003a0a0000100a00003b0a0000430a0000590a00";
    const ANY_15_HASH: i32 = 1_505_073_925;

    /// The bytes that the fork writes for `ANY_15_WIRE`: the same entries in name order. The
    /// vanilla decoder reads them to the saved form and the hash of `ANY_15_WIRE`.
    const ANY_15_FORK_WIRE: &str = "01000000000f00100a0000350a00004e0a0000000a0000030a00000d0a0000470a0000480a0000430a0000360a00002e0a00003b0a0000590a0000390a00003a0a00";

    fn unhex(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    fn read(bytes: &[u8]) -> Result<Box<dyn DataComponentImpl>, ReadingError> {
        deserialize(DataComponent::CanPlaceOn, &mut { bytes })
    }

    fn write_component(component: &dyn DataComponentImpl, ids: ContentIds) -> Vec<u8> {
        let mut bytes = Vec::new();
        serialize(DataComponent::CanPlaceOn, component, &mut bytes, ids).unwrap();
        bytes
    }

    /// Reads a saved form as an item load does, then writes it.
    fn write_saved(saved: &NbtTag, ids: ContentIds) -> Vec<u8> {
        let component = CanPlaceOnImpl::read_data(saved).expect("a valid saved form");
        write_component(&component, ids)
    }

    fn saved(vanilla: &Vanilla) -> NbtTag {
        parse_snbt(vanilla.saved).unwrap()
    }

    fn compound(entries: &[(&str, NbtTag)]) -> NbtCompound {
        let mut compound = NbtCompound::new();
        for (name, tag) in entries {
            compound.put(name, tag.clone());
        }
        compound
    }

    /// Bytes of one predicate with the given fields after the empty `blocks`, `state` and `nbt`.
    fn predicate_bytes(fields: &[i32]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for value in [&[1, 0, 0, 0][..], fields].concat() {
            bytes.write_var_int(&VarInt(value)).unwrap();
        }
        bytes
    }

    /// Bytes of one predicate with one partial predicate: the side of the type, its id and
    /// its value.
    fn partial_bytes(predicate_type: bool, id: i32, value: NbtTag) -> Vec<u8> {
        let mut bytes = predicate_bytes(&[0, 1, i32::from(predicate_type), id]);
        bytes.write_nbt(value).unwrap();
        bytes
    }

    const END_TAG: [u8; 2] = [0x0a, 0];

    /// The saved form of a vanilla predicate is the vanilla saved form, one predicate as the
    /// compound (`ExtraCodecs.compactListCodec`), and the hash is the vanilla hash.
    #[test]
    fn vanilla_bytes_decode_to_the_vanilla_saved_form_and_hash() {
        for vanilla in VANILLA {
            let decoded = read(&unhex(vanilla.wire)).unwrap();
            assert_eq!(decoded.write_data(), saved(vanilla), "{}", vanilla.name);
            assert_eq!(decoded.get_hash(), vanilla.hash, "{}", vanilla.name);
        }
    }

    /// Both forms of `compactListCodec` load, and the predicates written as a list stay a list.
    #[test]
    fn one_predicate_saves_as_the_compound_and_loads_from_both_forms() {
        let headline = VANILLA.iter().find(|v| v.name == "headline").unwrap();
        let NbtTag::Compound(predicate) = saved(headline) else {
            panic!("one predicate saves as a compound");
        };
        let as_list = NbtTag::List(vec![NbtTag::Compound(predicate.clone())]);
        for form in [NbtTag::Compound(predicate.clone()), as_list] {
            let loaded = CanPlaceOnImpl::read_data(&form).unwrap();
            assert_eq!(loaded.write_data(), NbtTag::Compound(predicate.clone()));
            assert_eq!(loaded.get_hash(), headline.hash);
        }
        let two = VANILLA.iter().find(|v| v.name == "two_predicates").unwrap();
        assert!(matches!(saved(two), NbtTag::List(ref list) if list.len() == 2));
        assert_eq!(
            CanPlaceOnImpl::read_data(&saved(two)).unwrap().write_data(),
            saved(two)
        );
        // `ExtraCodecs.nonEmptyList`.
        assert!(CanPlaceOnImpl::read_data(&NbtTag::List(Vec::new())).is_none());
    }

    /// Where each map of the predicate has one entry, the order of the fields is fixed, so the
    /// bytes equal the bytes of vanilla.
    #[test]
    fn the_saved_form_writes_the_vanilla_bytes() {
        let fixed = [
            "headline",
            "two_predicates",
            "empty_state",
            "nbt_only",
            "empty",
        ];
        for vanilla in VANILLA.iter().filter(|v| fixed.contains(&v.name)) {
            assert_eq!(
                write_saved(&saved(vanilla), ContentIds::Display),
                unhex(vanilla.wire),
                "{}",
                vanilla.name
            );
        }
    }

    /// The value that `AdventureModePredicate.CODEC` reads without an error.
    fn read_whole(saved: &NbtTag) -> Option<CanPlaceOnImpl> {
        pumpkin_data::item_stack::partial::whole(|| CanPlaceOnImpl::read_data(saved))
    }

    /// A predicate with every field survives a write and a read: the same saved form, the same
    /// hash as vanilla. The saved form of `any_value` does not load, in vanilla too: its key
    /// `enchantments` reads back as the predicate type, whose value is a list.
    #[test]
    fn every_field_survives_a_write_and_a_read() {
        for vanilla in VANILLA.iter().filter(|v| v.name != "any_value") {
            for ids in [ContentIds::Display, ContentIds::Real] {
                let bytes = write_saved(&saved(vanilla), ids);
                let decoded = read(&bytes).unwrap();
                assert_eq!(decoded.write_data(), saved(vanilla), "{}", vanilla.name);
                assert_eq!(decoded.get_hash(), vanilla.hash, "{}", vanilla.name);
            }
        }
        let any = VANILLA.iter().find(|v| v.name == "any_value").unwrap();
        assert!(read_whole(&saved(any)).is_none());
    }

    /// `DataComponentPredicate.Type.STREAM_CODEC` keeps the side of an "any value" check: it is
    /// written back as the component type, never as the predicate type of the same name.
    #[test]
    fn an_any_value_check_keeps_its_side() {
        let any = VANILLA.iter().find(|v| v.name == "any_value").unwrap();
        let decoded = read(&unhex(any.wire)).unwrap();
        assert_eq!(decoded.get_hash(), any.hash);
        for ids in [ContentIds::Display, ContentIds::Real] {
            assert_eq!(write_component(decoded.as_ref(), ids), unhex(any.wire));
        }
        let decoded = read(&unhex(ANY_15_WIRE)).unwrap();
        assert_eq!(decoded.get_hash(), ANY_15_HASH);
        let written = write_component(decoded.as_ref(), ContentIds::Display);
        assert_eq!(written, unhex(ANY_15_FORK_WIRE));
        let again = read(&written).unwrap();
        assert_eq!(again.get_hash(), ANY_15_HASH);
        assert_eq!(
            write_component(again.as_ref(), ContentIds::Display),
            written
        );
    }

    /// `DataComponentPredicate.SINGLE_STREAM_CODEC` decodes each value with the codec of its
    /// type, so a value that the codec rejects is a decode error. Each rejected value fails in
    /// the vanilla decoder; each accepted one is written back as the codec writes it.
    #[test]
    fn a_partial_predicate_value_is_checked_by_its_codec() {
        let damage = 0;
        let enchantments = 1;
        let text = |value: &str| parse_snbt(value).unwrap();
        for (id, value) in [
            (damage, text(r#""x""#)),
            (damage, text(r#"{damage:"x"}"#)),
            (damage, text("{durability:{min:5,max:1}}")),
            (enchantments, text("{}")),
            (enchantments, text(r#"[{enchantments:"minecraft:nope"}]"#)),
            (4, text("1")),
            (14, text(r#""nope""#)),
        ] {
            assert!(
                read(&partial_bytes(true, id, value.clone())).is_err(),
                "{value:?}"
            );
        }
        let decoded = read(&partial_bytes(
            true,
            damage,
            text("{durability:{min:1,max:1}}"),
        ))
        .unwrap();
        assert_eq!(
            decoded.write_data(),
            text(r#"{predicates:{"minecraft:damage":{durability:1}}}"#)
        );
        // An "any value" check takes any map, and no other tag.
        let food = i32::from(DataComponent::Food.to_id());
        assert!(read(&partial_bytes(false, food, text("{a:1}"))).is_ok());
        assert!(read(&partial_bytes(false, food, NbtTag::Int(1))).is_err());
    }

    /// A saved form whose partial predicate the codec of its type rejects does not load in full:
    /// the load of the item leaves out the check.
    #[test]
    fn a_saved_partial_predicate_value_is_checked_by_its_codec() {
        for saved in [
            r#"{predicates:{"minecraft:damage":"x"}}"#,
            r#"{predicates:{"minecraft:damage":{damage:"x"}}}"#,
            r#"{predicates:{"minecraft:enchantments":{}}}"#,
            r#"{predicates:{"minecraft:custom_data":"{a:"}}"#,
            r#"{predicates:{"minecraft:nope":{}}}"#,
            r#"{predicates:{"minecraft:food":1}}"#,
        ] {
            let saved = parse_snbt(saved).unwrap();
            assert!(read_whole(&saved).is_none(), "{saved:?}");
            let loaded = CanPlaceOnImpl::read_data(&saved).unwrap().write_data();
            assert_eq!(loaded, NbtTag::Compound(NbtCompound::new()), "{saved:?}");
        }
    }

    /// The `nbt` field is a compound in memory. A compound that vanilla holds always writes,
    /// also when its SNBT text does not read back (an empty key, an infinite double), and an
    /// `nbt` string reads with the whole grammar of `TagParser`.
    #[test]
    fn every_nbt_predicate_that_loads_writes() {
        let nbt_bytes = |nbt: NbtCompound| {
            let mut bytes = vec![1, 0, 0, 1];
            bytes.write_nbt(NbtTag::Compound(nbt)).unwrap();
            bytes.extend([0, 0]);
            bytes
        };
        for nbt in [
            compound(&[("", NbtTag::Int(1))]),
            compound(&[("a", NbtTag::Double(f64::NEG_INFINITY))]),
            compound(&[("a", NbtTag::Float(f32::NAN))]),
        ] {
            let bytes = nbt_bytes(nbt);
            let decoded = read(&bytes).unwrap();
            for ids in [ContentIds::Display, ContentIds::Real] {
                assert_eq!(write_component(decoded.as_ref(), ids), bytes);
            }
        }
        // The SNBT of the vanilla harness: what `TagParser` reads, and the canonical text that
        // vanilla saves for it.
        let given = CanPlaceOnImpl::read_data(
            &parse_snbt(r#"{nbt:"{a:0x10,b:1_000,c:5ub,d:bool(1),e:[ B ; 1b ]}"}"#).unwrap(),
        )
        .unwrap();
        assert_eq!(
            given.write_data(),
            parse_snbt(r#"{nbt:"{a:16,b:1000,c:5b,d:1b,e:[B;1B]}"}"#).unwrap()
        );
        let bytes = write_component(&given, ContentIds::Display);
        assert_eq!(read(&bytes).unwrap().write_data(), given.write_data());
        // Vanilla rejects these `nbt` strings, so the component does not load.
        for nbt in ["{a:", "[1]", "{a:00012}"] {
            let saved = NbtTag::Compound(compound(&[("nbt", NbtTag::String(nbt.into()))]));
            assert!(CanPlaceOnImpl::read_data(&saved).is_none(), "{nbt}");
        }
    }

    /// `NbtPredicate.CODEC` prints the compound with `StringTagVisitor`, which writes an
    /// infinite or NaN number as `Infinityd` or `NaNf` and quotes an empty key. The saved form,
    /// the wire and the hash come from the vanilla decoder on these bytes.
    #[test]
    fn nbt_predicates_with_infinite_values_save_and_hash_like_vanilla() {
        for (wire, saved, hash) in [
            (
                "010000010a060001617ff0000000000000000000",
                r#"{nbt:"{a:Infinityd}"}"#,
                -996_797_021,
            ),
            (
                "010000010a06000161fff0000000000000000000",
                r#"{nbt:"{a:-Infinityd}"}"#,
                -349_406_402,
            ),
            (
                "010000010a050001617fc00000000000",
                r#"{nbt:"{a:NaNf}"}"#,
                2_054_907_671,
            ),
            (
                "010000010a03000000000001000000",
                r#"{nbt:'{"":1}'}"#,
                937_287_958,
            ),
        ] {
            let decoded = read(&unhex(wire)).unwrap();
            assert_eq!(decoded.write_data(), parse_snbt(saved).unwrap(), "{saved}");
            assert_eq!(decoded.get_hash(), hash, "{saved}");
            assert_eq!(
                write_component(decoded.as_ref(), ContentIds::Display),
                unhex(wire)
            );
        }
    }

    #[test]
    fn unknown_ids_are_decode_errors() {
        let unknown_component = i32::from(DataComponent::COUNT);
        // One exact component with an id that no component type has: it is not skipped.
        assert!(read(&predicate_bytes(&[1, unknown_component, 0])).is_err());
        // A partial predicate with an unknown predicate type, and with an unknown component.
        let partial = |either: i32, id: i32| {
            [predicate_bytes(&[0, 1, either, id]), END_TAG.to_vec()].concat()
        };
        assert!(read(&partial(1, 15)).is_err());
        assert!(read(&partial(0, unknown_component)).is_err());
        // The known ids decode.
        assert!(
            read(
                &[predicate_bytes(&[0, 1, 1, 14]), vec![8, 0, 6]]
                    .concat()
                    .into_iter()
                    .chain(*b"plains")
                    .collect::<Vec<_>>()
            )
            .is_ok()
        );
        assert!(read(&partial(0, i32::from(DataComponent::Food.to_id()))).is_ok());
    }

    /// The 64th entry is the last one that decodes, and a predicate type is named once.
    #[test]
    fn partial_predicates_are_bounded_and_a_type_is_unique() {
        let entries = |count: usize, either: u8, id: u8| {
            let mut bytes = predicate_bytes(&[0, count as i32]);
            for _ in 0..count {
                bytes.extend([either, id]);
                bytes.extend(END_TAG);
            }
            bytes
        };
        // The vanilla decoder throws "Duplicate key" on a predicate type twice. It keeps an "any
        // value" check twice, and a predicate type with the check of the component of its name.
        // Its hash of these maps has both entries under one key, which the saved form that the
        // fork hashes cannot hold, so only the bytes are compared.
        assert!(read(&entries(2, 1, 0)).is_err(), "a predicate type twice");
        let food_twice = unhex("01000000000200170a0000170a00");
        let decoded = read(&food_twice).unwrap();
        assert_eq!(
            write_component(decoded.as_ref(), ContentIds::Display),
            food_twice
        );
        // The fork writes the check before the type of the same name; the vanilla decoder reads
        // `01000000000200030a0001000a00` to the saved form and the hash of the input.
        let type_and_check = unhex("01000000000201000a0000030a00");
        let decoded = read(&type_and_check).unwrap();
        assert_eq!(
            write_component(decoded.as_ref(), ContentIds::Display),
            unhex("01000000000200030a0001000a00")
        );
        let mut many = predicate_bytes(&[0, 64]);
        let components = (0..DataComponent::COUNT)
            .filter_map(|id| DataComponent::try_from_id(u8::try_from(id).ok()?))
            .take(64);
        for component in components {
            many.extend([0, component.to_id()]);
            many.extend(END_TAG);
        }
        assert!(read(&many).is_ok());
        assert!(read(&predicate_bytes(&[0, 65])).is_err());
    }

    #[test]
    fn the_nbt_predicate_is_a_compound() {
        let nbt = |tag: &[u8]| [vec![1, 0, 0, 1], tag.to_vec(), vec![0, 0]].concat();
        assert!(read(&nbt(&END_TAG)).is_ok());
        // A string tag, and the end tag.
        assert!(read(&nbt(&[8, 0, 1, b'a'])).is_err());
        assert!(read(&nbt(&[0])).is_err());
    }

    #[test]
    fn a_property_is_matched_once() {
        let property = |name: &str| {
            [
                vec![name.len() as u8],
                name.as_bytes().to_vec(),
                vec![1, 1, b'x'],
            ]
            .concat()
        };
        let state = |names: &[&str]| {
            let properties: Vec<u8> = names.iter().flat_map(|name| property(name)).collect();
            [vec![1, 0, 1, names.len() as u8], properties, vec![0, 0, 0]].concat()
        };
        assert!(read(&state(&["a", "a"])).is_err());
        assert!(read(&state(&["a", "b"])).is_ok());
    }

    /// The bounds of the fork: vanilla reads both lists without one.
    #[test]
    fn predicates_and_properties_are_bounded() {
        let bytes = |len: usize, entry: &dyn Fn(usize) -> Vec<u8>| {
            let mut bytes = Vec::new();
            bytes.write_var_int(&VarInt(len as i32)).unwrap();
            bytes.extend((0..len).flat_map(entry));
            bytes
        };
        let predicates = |len| bytes(len, &|_| vec![0; 5]);
        assert!(read(&predicates(MAX_ADVENTURE_PREDICATES)).is_ok());
        assert!(read(&predicates(MAX_ADVENTURE_PREDICATES + 1)).is_err());
        // Each property has a name of one byte and the exact value "x".
        let state = |len| {
            let properties = bytes(len, &|i| vec![1, b'0' + i as u8, 1, 1, b'x']);
            [vec![1, 0, 1], properties, vec![0, 0, 0]].concat()
        };
        assert!(read(&state(MAX_STATE_PROPERTIES)).is_ok());
        assert!(read(&state(MAX_STATE_PROPERTIES + 1)).is_err());
    }

    /// A negative length is a decode error: `ByteBufCodecs.list()` makes an `ArrayList` with it
    /// (`Illegal Capacity: -1` in the vanilla decoder). Each list of the predicate is checked.
    #[test]
    fn negative_lengths_are_decode_errors() {
        let negative = vec![0xff, 0xff, 0xff, 0xff, 0x0f];
        for bytes in [
            negative.clone(),
            [vec![1, 0, 1], negative.clone(), vec![0, 0, 0]].concat(),
            [vec![1, 0, 0, 0], negative.clone(), vec![0]].concat(),
            [vec![1, 0, 0, 0, 0], negative].concat(),
        ] {
            assert!(read(&bytes).is_err(), "{bytes:02x?}");
        }
    }

    /// A component without a saved form is read and left out; the persistent one next to it
    /// stays. Vanilla decodes `010000000214030500` to `{components:{"minecraft:damage":5}}`
    /// with hash 1877172097.
    #[test]
    fn a_transient_exact_component_is_left_out() {
        let decoded = read(&unhex("010000000214030500")).unwrap();
        assert_eq!(
            decoded.write_data(),
            parse_snbt(r#"{components:{"minecraft:damage":5}}"#).unwrap()
        );
        assert_eq!(decoded.get_hash(), 1_877_172_097);
    }

    /// A cut of a valid value is an error, never a panic or a different value. `NbtCompound`
    /// reads a compound that ends at the end of the input as complete, so a cut that drops only
    /// the end tags of the last compound decodes to the whole value.
    #[test]
    fn every_prefix_of_a_predicate_fails_to_decode_to_a_value() {
        for vanilla in VANILLA {
            let bytes = unhex(vanilla.wire);
            let whole = read(&bytes).unwrap().write_data();
            for len in 0..bytes.len() {
                if let Ok(decoded) = read(&bytes[..len]) {
                    let only_end_tags = bytes[len..].iter().all(|byte| *byte == 0);
                    assert!(
                        decoded.write_data() != whole || only_end_tags,
                        "{} at {len}",
                        vanilla.name
                    );
                }
            }
        }
    }

    /// A saved form that is not a predicate does not load in full.
    #[test]
    fn a_saved_form_that_is_not_a_predicate_does_not_load() {
        let field = |name: &str, tag: NbtTag| NbtTag::Compound(compound(&[(name, tag)]));
        let nothing = NbtTag::Compound(NbtCompound::new());
        let text = |value: &str| NbtTag::String(value.into());
        for saved in [
            field("blocks", text("minecraft:nothing")),
            field("state", text("facing")),
            field("state", field("facing", NbtTag::Int(1))),
            field("components", field("minecraft:nothing", NbtTag::Int(1))),
            field("components", field("minecraft:damage", text("x"))),
            field(
                "components",
                field("minecraft:creative_slot_lock", nothing.clone()),
            ),
            field("predicates", field("minecraft:nothing", nothing)),
            text("minecraft:stone"),
        ] {
            assert!(read_whole(&saved).is_none(), "{saved:?}");
        }
    }
}
