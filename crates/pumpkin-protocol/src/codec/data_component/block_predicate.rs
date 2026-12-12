//! The network form of `AdventureModePredicate`, the value of `can_place_on` and `can_break`.
//!
//! A predicate is kept in the saved form that `BlockPredicate.CODEC` writes, a compound with
//! the optional fields `blocks`, `state`, `nbt`, `components` and `predicates`:
//! - `state` maps a property name to an exact value string, or to a compound with the optional
//!   strings `min` and `max`.
//! - `nbt` is the SNBT string of the compound.
//! - `components` maps a component id to the saved form of its value.
//! - `predicates` maps a predicate type id, or the id of a component for an "any value" check,
//!   to the saved form of the predicate. The value is not checked against the codec of its type.
//!   An "any value" check of a component that is also a predicate type reads back as that type.
//!
//! The network form writes the map fields in id order, where vanilla writes them in the order of
//! its hash maps.

use pumpkin_data::Block;
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::{IDSet, read_data};
use pumpkin_data::dynamic::ContentIds;
use pumpkin_data::dynamic_registries;
use pumpkin_nbt::compound::NbtCompound;
use pumpkin_nbt::snbt::{parse_snbt, to_snbt};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::version::JavaMinecraftVersion;

use super::{deserialize, deserialize_idset, serialize, serialize_idset};
use crate::codec::item_stack_seralizer::{
    component_id, custom_component_bytes, custom_component_type, enter_item_nesting,
    read_custom_component,
};
use crate::codec::var_int::VarInt;
use crate::ser::{NetworkReadExt, NetworkWriteExt, ReadingError, WritingError};

/// `DataComponentPredicates`: the ids of `DATA_COMPONENT_PREDICATE_TYPE` in registration order,
/// which is the network id.
const DATA_COMPONENT_PREDICATE_TYPES: [&str; 15] = [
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

/// An id with its namespace, which defaults to `minecraft`.
fn namespaced(name: &str) -> String {
    if name.contains(':') {
        name.to_owned()
    } else {
        format!("minecraft:{name}")
    }
}

/// The entries of a compound in name order, so the bytes do not depend on hash order.
fn sorted(compound: &NbtCompound) -> Vec<(&str, &NbtTag)> {
    let mut entries: Vec<_> = compound
        .child_tags
        .iter()
        .map(|(name, tag)| (&**name, tag))
        .collect();
    entries.sort_by_key(|(name, _)| *name);
    entries
}

pub(super) fn serialize_adventure_predicate(
    predicate: &NbtTag,
    seq: &mut impl NetworkWriteExt,
    ids: ContentIds,
) -> Result<(), WritingError> {
    let predicates = block_predicates(predicate)?;
    seq.write_var_int(&count(predicates.len())?)?;
    for predicate in predicates {
        serialize_block_predicate(predicate, seq, ids)?;
    }
    Ok(())
}

/// A compound is one predicate, or the old wrapper compound with a `predicates` list. A list
/// holds the predicates.
fn block_predicates(predicate: &NbtTag) -> Result<Vec<&NbtCompound>, WritingError> {
    fn compounds(tags: &[NbtTag]) -> Result<Vec<&NbtCompound>, WritingError> {
        tags.iter()
            .map(|tag| {
                tag.extract_compound()
                    .ok_or_else(|| write_error("A block predicate is not a compound"))
            })
            .collect()
    }
    match predicate {
        NbtTag::Compound(compound) => compound
            .get_list("predicates")
            .map_or_else(|| Ok(vec![compound]), compounds),
        NbtTag::List(predicates) => compounds(predicates),
        _ => Err(write_error(
            "An adventure mode predicate is a compound or a list of compounds",
        )),
    }
}

/// `BlockPredicate.STREAM_CODEC`.
fn serialize_block_predicate(
    predicate: &NbtCompound,
    seq: &mut impl NetworkWriteExt,
    ids: ContentIds,
) -> Result<(), WritingError> {
    match predicate.get("blocks") {
        Some(tag) => {
            let blocks = IDSet::<Block>::read(tag)
                .ok_or_else(|| write_error("A block predicate has unknown blocks"))?;
            seq.write_bool(true)?;
            serialize_idset(&blocks, seq, ids)?;
        }
        None => seq.write_bool(false)?,
    }
    match predicate.get("state") {
        Some(NbtTag::Compound(state)) => {
            seq.write_bool(true)?;
            serialize_state(state, seq)?;
        }
        Some(_) => {
            return Err(write_error(
                "The state of a block predicate is not a compound",
            ));
        }
        None => seq.write_bool(false)?,
    }
    match predicate.get("nbt") {
        Some(nbt) => {
            seq.write_bool(true)?;
            seq.write_nbt(NbtTag::Compound(nbt_predicate(nbt)?))?;
        }
        None => seq.write_bool(false)?,
    }
    serialize_exact(predicate.get("components"), seq, ids)?;
    serialize_partial(predicate.get("predicates"), seq, ids)
}

/// `StatePropertiesPredicate.STREAM_CODEC`.
fn serialize_state(
    state: &NbtCompound,
    seq: &mut impl NetworkWriteExt,
) -> Result<(), WritingError> {
    seq.write_var_int(&count(state.child_tags.len())?)?;
    for (name, matcher) in sorted(state) {
        seq.write_string(name)?;
        match matcher {
            NbtTag::String(value) => {
                seq.write_bool(true)?;
                seq.write_string(value)?;
            }
            NbtTag::Compound(range) => {
                seq.write_bool(false)?;
                for bound in ["min", "max"] {
                    match range.get(bound) {
                        Some(NbtTag::String(value)) => {
                            seq.write_bool(true)?;
                            seq.write_string(value)?;
                        }
                        None => seq.write_bool(false)?,
                        Some(_) => {
                            return Err(write_error(format!(
                                "The {bound} of the property {name} is not a string"
                            )));
                        }
                    }
                }
            }
            _ => {
                return Err(write_error(format!(
                    "The matcher of the property {name} is not a string or a compound"
                )));
            }
        }
    }
    Ok(())
}

/// The compound of an `NbtPredicate`: the saved form is its SNBT string, and an old compound
/// is read too, as `TagParser.LENIENT_CODEC` does.
fn nbt_predicate(nbt: &NbtTag) -> Result<NbtCompound, WritingError> {
    match nbt {
        NbtTag::Compound(compound) => Ok(compound.clone()),
        NbtTag::String(text) => match parse_snbt(text) {
            Some(NbtTag::Compound(compound)) => Ok(compound),
            _ => Err(write_error(
                "The nbt of a block predicate is not a compound",
            )),
        },
        _ => Err(write_error("The nbt of a block predicate is not a string")),
    }
}

/// `DataComponentExactPredicate.STREAM_CODEC`: the id and the value of each component.
fn serialize_exact(
    components: Option<&NbtTag>,
    seq: &mut impl NetworkWriteExt,
    ids: ContentIds,
) -> Result<(), WritingError> {
    let mut entries = Vec::new();
    match components {
        Some(NbtTag::Compound(components)) => {
            for (name, value) in sorted(components) {
                let name = namespaced(name);
                let mut bytes = Vec::new();
                if let Some(id) = DataComponent::try_from_name(&name) {
                    if !id.is_persistent() {
                        return Err(write_error(format!("The component {name} is not saved")));
                    }
                    let component = read_data(id, value)
                        .ok_or_else(|| write_error(format!("Invalid value of {name}")))?;
                    bytes.write_var_int(&VarInt(i32::from(id.to_id())))?;
                    serialize(id, component.as_ref(), &mut bytes, ids)?;
                } else if let Some(entry) = dynamic_registries::data_component_type_by_name(&name) {
                    // A client that did not sync the registries has no mod component type.
                    if ids == ContentIds::Display {
                        continue;
                    }
                    bytes.write_var_int(&VarInt(i32::from(entry.id)))?;
                    bytes.write_slice(&custom_component_bytes(entry.id, value)?)?;
                } else {
                    return Err(write_error(format!("Unknown component {name}")));
                }
                entries.push(bytes);
            }
        }
        Some(_) => {
            return Err(write_error(
                "The components of a block predicate are not a compound",
            ));
        }
        None => {}
    }
    seq.write_var_int(&count(entries.len())?)?;
    entries.iter().try_for_each(|bytes| seq.write_slice(bytes))
}

/// `DataComponentPredicate.STREAM_CODEC`: a predicate type or a component type, then the value
/// as a network NBT tag.
fn serialize_partial(
    predicates: Option<&NbtTag>,
    seq: &mut impl NetworkWriteExt,
    ids: ContentIds,
) -> Result<(), WritingError> {
    let mut entries = Vec::new();
    match predicates {
        Some(NbtTag::Compound(predicates)) => {
            for (name, value) in sorted(predicates) {
                let name = namespaced(name);
                let mut bytes = Vec::new();
                if let Some(id) = DATA_COMPONENT_PREDICATE_TYPES
                    .iter()
                    .position(|predicate_type| *predicate_type == name)
                {
                    bytes.write_bool(true)?;
                    bytes.write_var_int(&count(id)?)?;
                } else if let Some(id) = DataComponent::try_from_name(&name) {
                    bytes.write_bool(false)?;
                    bytes.write_var_int(&VarInt(i32::from(id.to_id())))?;
                } else if let Some(entry) = dynamic_registries::data_component_type_by_name(&name) {
                    if ids == ContentIds::Display {
                        continue;
                    }
                    bytes.write_bool(false)?;
                    bytes.write_var_int(&VarInt(i32::from(entry.id)))?;
                } else {
                    return Err(write_error(format!("Unknown predicate type {name}")));
                }
                bytes.write_nbt(value.clone())?;
                entries.push(bytes);
            }
        }
        Some(_) => {
            return Err(write_error(
                "The predicates of a block predicate are not a compound",
            ));
        }
        None => {}
    }
    if entries.len() > MAX_PARTIAL_PREDICATES {
        return Err(write_error(format!(
            "{} predicates exceeded max size of {MAX_PARTIAL_PREDICATES}",
            entries.len()
        )));
    }
    seq.write_var_int(&count(entries.len())?)?;
    entries.iter().try_for_each(|bytes| seq.write_slice(bytes))
}

pub(super) fn deserialize_adventure_predicate(
    seq: &mut impl NetworkReadExt,
) -> Result<NbtTag, ReadingError> {
    let len = usize::try_from(seq.get_var_int()?.0).unwrap_or(0);
    let mut predicates = Vec::with_capacity(len.min(MAX_PARTIAL_PREDICATES));
    for _ in 0..len {
        // The exact components of a predicate can hold another predicate, so each predicate is
        // one level of the item stack nesting limit.
        let _nesting = enter_item_nesting()?;
        predicates.push(NbtTag::Compound(deserialize_block_predicate(seq)?));
    }
    Ok(NbtTag::List(predicates))
}

/// `BlockPredicate.STREAM_CODEC`.
fn deserialize_block_predicate(seq: &mut impl NetworkReadExt) -> Result<NbtCompound, ReadingError> {
    let mut predicate = NbtCompound::new();
    if seq.get_bool()? {
        let mut saved = NbtCompound::new();
        deserialize_idset::<Block>(seq)?.write(&mut saved, "blocks");
        if let Some(blocks) = saved.child_tags.remove("blocks") {
            predicate.put("blocks", saved_blocks(blocks));
        }
    }
    if seq.get_bool()? {
        predicate.put_compound("state", deserialize_state(seq)?);
    }
    if seq.get_bool()? {
        // `NbtPredicate.STREAM_CODEC` is `COMPOUND_TAG`.
        match seq.get_nbt_with_version(&JavaMinecraftVersion::V_26_3)? {
            Some(nbt @ NbtTag::Compound(_)) => predicate.put_string("nbt", to_snbt(&nbt)),
            Some(_) => return Err(read_error("Not a compound tag")),
            None => return Err(read_error("Expected non-null compound tag")),
        }
    }
    let exact = deserialize_exact(seq)?;
    if !exact.is_empty() {
        predicate.put_compound("components", exact);
    }
    let partial = deserialize_partial(seq)?;
    if !partial.is_empty() {
        predicate.put_compound("predicates", partial);
    }
    Ok(predicate)
}

/// The saved form of a holder set of blocks: ids with their namespace, and a list of one id as
/// the id (`ExtraCodecs.compactListCodec`).
fn saved_blocks(tag: NbtTag) -> NbtTag {
    match tag {
        NbtTag::List(mut ids) => {
            for id in &mut ids {
                if let NbtTag::String(name) = id {
                    *name = namespaced(name).into();
                }
            }
            if ids.len() == 1 {
                ids.remove(0)
            } else {
                NbtTag::List(ids)
            }
        }
        tag => tag,
    }
}

/// A list length of vanilla `ByteBufCodecs.list()`: a negative length reads no element.
fn list_len(seq: &mut impl NetworkReadExt) -> Result<usize, ReadingError> {
    Ok(usize::try_from(seq.get_var_int()?.0).unwrap_or(0))
}

/// Puts an entry that a map of vanilla would keep once. A repeated name is a decode error: the
/// map collectors of vanilla throw on it.
fn put_once(
    compound: &mut NbtCompound,
    name: &str,
    value: NbtTag,
    what: &str,
) -> Result<(), ReadingError> {
    if compound.has(name) {
        return Err(read_error(format!("Duplicate {what} {name}")));
    }
    compound.put(name, value);
    Ok(())
}

/// `StatePropertiesPredicate.STREAM_CODEC`.
fn deserialize_state(seq: &mut impl NetworkReadExt) -> Result<NbtCompound, ReadingError> {
    let mut state = NbtCompound::new();
    for _ in 0..list_len(seq)? {
        let name = seq.get_str()?;
        let matcher = if seq.get_bool()? {
            NbtTag::String(seq.get_str()?)
        } else {
            let mut range = NbtCompound::new();
            if seq.get_bool()? {
                range.put_string("min", seq.get_str()?.into());
            }
            if seq.get_bool()? {
                range.put_string("max", seq.get_str()?.into());
            }
            NbtTag::Compound(range)
        };
        put_once(&mut state, &name, matcher, "property")?;
    }
    Ok(state)
}

/// `DataComponentExactPredicate.STREAM_CODEC`. A component that has no saved form is read and
/// left out, as the codec of vanilla does.
fn deserialize_exact(seq: &mut impl NetworkReadExt) -> Result<NbtCompound, ReadingError> {
    let mut exact = NbtCompound::new();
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
                exact.put(entry.name, value);
            }
            continue;
        }
        let component = component_id(id)?;
        let value = deserialize(component, seq)?;
        if component.is_persistent() {
            exact.put(component.to_name(), value.write_data());
        }
    }
    Ok(exact)
}

/// `DataComponentPredicate.STREAM_CODEC`.
fn deserialize_partial(seq: &mut impl NetworkReadExt) -> Result<NbtCompound, ReadingError> {
    let len = list_len(seq)?;
    if len > MAX_PARTIAL_PREDICATES {
        return Err(ReadingError::TooLarge(format!(
            "{len} elements exceeded max size of {MAX_PARTIAL_PREDICATES}"
        )));
    }
    let mut partial = NbtCompound::new();
    for _ in 0..len {
        let name = if seq.get_bool()? {
            let id = seq.get_var_int()?.0;
            usize::try_from(id)
                .ok()
                .and_then(|id| DATA_COMPONENT_PREDICATE_TYPES.get(id))
                .map(|name| (*name).to_owned())
                .ok_or_else(|| read_error(format!("Unknown predicate type {id}")))?
        } else {
            let id = seq.get_var_int()?.0;
            match custom_component_type(id) {
                Some(entry) => entry.name.to_owned(),
                None => component_id(id)?.to_name().to_owned(),
            }
        };
        let value = seq
            .get_nbt_with_version(&JavaMinecraftVersion::V_26_3)?
            .ok_or_else(|| read_error("Expected non-null compound tag"))?;
        put_once(&mut partial, &name, value, "predicate")?;
    }
    Ok(partial)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::codec::data_component::{deserialize, serialize};
    use pumpkin_data::data_component_impl::{CanPlaceOnImpl, DataComponentImpl};

    /// A predicate that the vanilla 26.3 server code encoded: its saved form (`AdventureModePredicate.CODEC`
    /// over `NbtOps`, printed), the bytes of `AdventureModePredicate.STREAM_CODEC` and the hash
    /// of `TypedDataComponent.encodeValue` over `HashOps.CRC32C_INSTANCE`. Each value comes
    /// from a run of the vanilla server jar (sha1 33680f5f2ac32864d6d7cf5e56a705fdb3e05f4c)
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

    fn unhex(hex: &str) -> Vec<u8> {
        (0..hex.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&hex[i..i + 2], 16).unwrap())
            .collect()
    }

    fn read(bytes: &[u8]) -> Result<Box<dyn DataComponentImpl>, ReadingError> {
        deserialize(DataComponent::CanPlaceOn, &mut { bytes })
    }

    fn write(predicate: &NbtTag, ids: ContentIds) -> Result<Vec<u8>, WritingError> {
        let mut bytes = Vec::new();
        let component = CanPlaceOnImpl {
            predicate: predicate.clone(),
        };
        serialize(DataComponent::CanPlaceOn, &component, &mut bytes, ids)?;
        Ok(bytes)
    }

    /// The saved form of the vanilla predicate, as a list: the decoder always reads a list.
    fn saved(vanilla: &Vanilla) -> NbtTag {
        match parse_snbt(vanilla.saved).unwrap() {
            NbtTag::Compound(predicate) => NbtTag::List(vec![NbtTag::Compound(predicate)]),
            list => list,
        }
    }

    #[test]
    fn vanilla_bytes_decode_to_the_vanilla_saved_form_and_hash() {
        for vanilla in VANILLA {
            let decoded = read(&unhex(vanilla.wire)).unwrap();
            assert_eq!(decoded.write_data(), saved(vanilla), "{}", vanilla.name);
            assert_eq!(decoded.get_hash(), vanilla.hash, "{}", vanilla.name);
        }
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
                write(&saved(vanilla), ContentIds::Display).unwrap(),
                unhex(vanilla.wire),
                "{}",
                vanilla.name
            );
        }
    }

    /// A predicate with every field survives a write and a read: the same saved form, the same
    /// hash as vanilla.
    #[test]
    fn every_field_survives_a_write_and_a_read() {
        for vanilla in VANILLA.iter().filter(|v| v.name != "any_value") {
            for ids in [ContentIds::Display, ContentIds::Real] {
                let bytes = write(&saved(vanilla), ids).unwrap();
                let decoded = read(&bytes).unwrap();
                assert_eq!(decoded.write_data(), saved(vanilla), "{}", vanilla.name);
                assert_eq!(decoded.get_hash(), vanilla.hash, "{}", vanilla.name);
            }
        }
    }

    /// `DataComponentPredicate.Type.STREAM_CODEC` writes an "any value" check of a component as
    /// the component type. The saved codec writes the id only, and `enchantments` is also a
    /// predicate type, which the saved form reads back first. The hash is the same.
    #[test]
    fn an_any_value_check_reads_back_by_its_name() {
        let any = VANILLA.iter().find(|v| v.name == "any_value").unwrap();
        let decoded = read(&unhex(any.wire)).unwrap();
        assert_eq!(decoded.write_data(), saved(any));
        assert_eq!(decoded.get_hash(), any.hash);
        let written = write(&decoded.write_data(), ContentIds::Display).unwrap();
        // The component `enchantments` becomes the predicate type `enchantments`; the
        // component `food` stays a component.
        let expected = unhex("01000000000201010a0000170a00");
        assert_eq!(written, expected);
        assert_eq!(read(&written).unwrap().get_hash(), any.hash);
    }

    /// Bytes of one predicate with the given fields after the empty `blocks`, `state` and `nbt`.
    fn predicate_bytes(fields: &[i32]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for value in [&[1, 0, 0, 0][..], fields].concat() {
            bytes.write_var_int(&VarInt(value)).unwrap();
        }
        bytes
    }

    const END_TAG: [u8; 2] = [0x0a, 0];

    fn compound(entries: &[(&str, NbtTag)]) -> NbtCompound {
        let mut compound = NbtCompound::new();
        for (name, tag) in entries {
            compound.put(name, tag.clone());
        }
        compound
    }

    fn text(value: &str) -> NbtTag {
        NbtTag::String(value.into())
    }

    /// `count` distinct names of partial predicates: the predicate types, then the components
    /// that are not named like one, each with the either flag and id that the wire has.
    fn partial_names(count: usize) -> Vec<(String, u8, i32)> {
        let types = DATA_COMPONENT_PREDICATE_TYPES.iter().enumerate();
        let types = types.map(|(id, name)| ((*name).to_owned(), 1, id as i32));
        let components = (0..DataComponent::COUNT)
            .filter_map(|id| DataComponent::try_from_id(u8::try_from(id).ok()?))
            .filter(|component| !DATA_COMPONENT_PREDICATE_TYPES.contains(&component.to_name()))
            .map(|component| {
                (
                    component.to_name().to_owned(),
                    0,
                    i32::from(component.to_id()),
                )
            });
        types.chain(components).take(count).collect()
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
        assert!(read(&partial(1, 14)).is_ok());
        assert!(read(&partial(0, i32::from(DataComponent::Food.to_id()))).is_ok());
    }

    #[test]
    fn partial_predicates_are_bounded_unique_and_tagged() {
        let two = |first: u8, second: u8| {
            [
                predicate_bytes(&[0, 2, 1, i32::from(first)]),
                END_TAG.to_vec(),
                vec![1, second],
                END_TAG.to_vec(),
            ]
            .concat()
        };
        assert!(read(&two(0, 0)).is_err(), "a predicate type twice");
        assert!(read(&two(0, 1)).is_ok());
        // The value is a tag, never the end tag.
        assert!(read(&[predicate_bytes(&[0, 1, 1, 0]), vec![0]].concat()).is_err());
        // The 64th entry is the last one that decodes.
        let wire = |names: &[(String, u8, i32)]| {
            let mut bytes = predicate_bytes(&[0, names.len() as i32]);
            for (_, either, id) in names {
                bytes.extend([*either, *id as u8]);
                bytes.extend(END_TAG);
            }
            bytes
        };
        let names = partial_names(64);
        assert_eq!(names.len(), 64);
        assert_eq!(read(&wire(&names)).unwrap().write_data(), {
            let entries: Vec<_> = names
                .iter()
                .map(|(n, ..)| (n.as_str(), NbtTag::Compound(NbtCompound::new())))
                .collect();
            let predicates = NbtTag::Compound(compound(&entries));
            NbtTag::List(vec![NbtTag::Compound(compound(&[(
                "predicates",
                predicates,
            )]))])
        });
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

    /// A negative length reads no element, as `ByteBufCodecs.list()` does.
    #[test]
    fn negative_lengths_read_nothing() {
        let negative = [0xff, 0xff, 0xff, 0xff, 0x0f];
        let bytes = [vec![1, 0, 0, 0], negative.to_vec(), negative.to_vec()].concat();
        assert_eq!(
            read(&bytes).unwrap().write_data(),
            NbtTag::List(vec![NbtTag::Compound(NbtCompound::new())])
        );
    }

    /// A component without a saved form is read and left out.
    #[test]
    fn a_transient_exact_component_is_left_out() {
        let lock = i32::from(DataComponent::CreativeSlotLock.to_id());
        let decoded = read(&predicate_bytes(&[1, lock, 0])).unwrap();
        assert_eq!(
            decoded.write_data(),
            NbtTag::List(vec![NbtTag::Compound(NbtCompound::new())])
        );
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

    #[test]
    fn a_saved_form_that_is_not_a_predicate_does_not_write() {
        let write_field = |name: &str, tag: NbtTag| {
            let predicate = NbtTag::Compound(compound(&[(name, tag)]));
            write(&NbtTag::List(vec![predicate]), ContentIds::Display)
        };
        let nothing = NbtTag::Compound(NbtCompound::new());
        let one = |name: &str, tag: NbtTag| NbtTag::Compound(compound(&[(name, tag)]));
        assert!(write_field("blocks", text("minecraft:nothing")).is_err());
        assert!(write_field("state", text("facing")).is_err());
        assert!(write_field("state", one("facing", NbtTag::Int(1))).is_err());
        assert!(write_field("nbt", text("{a:")).is_err());
        assert!(write_field("nbt", text("[1]")).is_err());
        assert!(write_field("components", one("minecraft:nothing", NbtTag::Int(1))).is_err());
        assert!(write_field("components", one("minecraft:damage", text("x"))).is_err());
        assert!(
            write_field(
                "components",
                one("minecraft:creative_slot_lock", nothing.clone())
            )
            .is_err()
        );
        assert!(write_field("predicates", one("minecraft:nothing", nothing.clone())).is_err());
        assert!(write(&text("minecraft:stone"), ContentIds::Display).is_err());
        let predicates = |count: usize| {
            let names = partial_names(count);
            let entries: Vec<_> = names
                .iter()
                .map(|(name, ..)| (name.as_str(), nothing.clone()))
                .collect();
            NbtTag::Compound(compound(&entries))
        };
        assert!(write_field("predicates", predicates(64)).is_ok());
        assert!(write_field("predicates", predicates(65)).is_err());
    }
}
