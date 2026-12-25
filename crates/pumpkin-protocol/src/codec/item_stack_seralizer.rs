use crate::codec::data_component::{DataComponentCodec, deserialize, serialize};
use crate::ser::{NetworkReadExt, NetworkWriteExt, ReadingError, WritingError};
use crate::{EncodingKey, VarInt};
use pumpkin_data::data_component::DataComponent;
use pumpkin_data::data_component_impl::component_predicate::parse_identifier;
use pumpkin_data::data_component_impl::{
    BlockEntityDataImpl, ContainerLootImpl, CustomDataImpl, CustomNameImpl, DataComponentImpl,
    ItemModelImpl, ItemNameImpl, TooltipStyleImpl, TrimImpl, get,
};
use pumpkin_data::dynamic::ContentIds;
use pumpkin_data::dynamic_registries::{self, DataComponentTypeEntry};
use pumpkin_data::item::Item;
use pumpkin_data::item_stack::ItemStack;
use pumpkin_data::item_stack::nesting::NestingGuard;
use pumpkin_nbt::serializer::NbtWriteHelperJava;
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::text::TextComponent;
use pumpkin_util::version::JavaMinecraftVersion;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};
use std::io::Cursor;

#[derive(Clone)]
pub struct ItemStackSerializer<'a>(pub Cow<'a, ItemStack>);

/// Upper bound on the number of entries in a component patch. The readers reject
/// a longer patch, and the item stack writers refuse to emit one.
const MAX_COMPONENTS: i32 = 256;

/// The added entries of the patch that a client gets. Some saved values keep an id that no client
/// decodes, and one such value breaks the whole packet. The client does not get these.
pub(crate) fn added_components(
    stack: &ItemStack,
) -> impl Iterator<Item = (DataComponent, &dyn DataComponentImpl)> {
    stack.patch.iter().filter_map(|(id, data)| {
        let data = data.as_deref()?;
        let is_identifier = |id: &str| parse_identifier(id).is_some();
        let decodes = match id {
            DataComponent::ItemModel => is_identifier(&get::<ItemModelImpl>(data).id),
            DataComponent::TooltipStyle => is_identifier(&get::<TooltipStyleImpl>(data).id),
            DataComponent::ContainerLoot => {
                is_identifier(&get::<ContainerLootImpl>(data).loot_table)
            }
            DataComponent::Trim => {
                let trim = get::<TrimImpl>(data);
                trim.material_enum().is_some() && trim.pattern_enum().is_some()
            }
            DataComponent::BlockEntityData => get::<BlockEntityDataImpl>(data)
                .block_entity_type()
                .is_some(),
            _ => true,
        };
        decodes.then_some((*id, data))
    })
}

/// The added and removed entry counts of a `DataComponentPatch`.
pub(crate) fn item_component_counts(
    stack: &ItemStack,
    ids: ContentIds,
) -> Result<(VarInt, VarInt), WritingError> {
    let removed = stack
        .patch
        .iter()
        .filter(|(_, data)| data.is_none())
        .count();
    let added = added_components(stack).count() + custom_components(stack, ids).len();
    let count = |count: usize| {
        i32::try_from(count)
            .map_err(|_| WritingError::Message("Item stack patch is too large".into()))
    };
    let (to_add, to_remove) = (count(added)?, count(removed)?);

    let total = to_add.saturating_add(to_remove);
    if total > MAX_COMPONENTS {
        return Err(WritingError::Message(format!(
            "Item stack patch names {total} components, more than the {MAX_COMPONENTS} a reader accepts"
        )));
    }

    Ok((VarInt(to_add), VarInt(to_remove)))
}

/// The entries of a decoded `DataComponentPatch`. Vanilla decodes a patch into a map, so a
/// later entry for a type replaces an earlier one, and a removal replaces a value.
#[derive(Default)]
pub(crate) struct DecodedPatch {
    patch: Vec<(DataComponent, Option<Box<dyn DataComponentImpl>>)>,
    custom: Vec<(u16, NbtTag)>,
}

impl DecodedPatch {
    pub(crate) fn put(&mut self, id: DataComponent, value: Option<Box<dyn DataComponentImpl>>) {
        match self.patch.iter_mut().find(|(entry, _)| *entry == id) {
            Some(entry) => entry.1 = value,
            None => self.patch.push((id, value)),
        }
    }

    pub(crate) fn put_custom(&mut self, id: u16, value: NbtTag) {
        match self.custom.iter_mut().find(|(entry, _)| *entry == id) {
            Some(entry) => entry.1 = value,
            None => self.custom.push((id, value)),
        }
    }

    /// A mod component type has no default on the item, so a removal only drops a value.
    pub(crate) fn remove_custom(&mut self, id: u16) {
        self.custom.retain(|(entry, _)| *entry != id);
    }

    /// `ItemStack.OPTIONAL_STREAM_CODEC`: the stack gets a patch cleaned against the item.
    pub(crate) fn into_stack(self, count: u8, item: &'static Item) -> ItemStack {
        let mut stack = ItemStack::new_with_component(count, item, self.patch);
        stack.custom_components = self.custom;
        stack
    }

    /// `ItemStackTemplate.STREAM_CODEC`: the template keeps the patch as decoded.
    pub(crate) fn into_template(self, count: u8, item: &'static Item) -> ItemStack {
        let mut stack = ItemStack::new(count, item);
        stack.patch = self.patch;
        stack.custom_components = self.custom;
        stack
    }
}

/// The mod component values that a client gets. Only a client that synced the registries knows
/// the mod component types.
pub(crate) fn custom_components(stack: &ItemStack, ids: ContentIds) -> &[(u16, NbtTag)] {
    match ids {
        ContentIds::Real => &stack.custom_components,
        ContentIds::Display => &[],
    }
}

/// A mod component value on the network: the bytes of the raw stream codec of its type, or the NBT
/// form that `ByteBufCodecs.fromCodecWithRegistries` writes.
pub(crate) fn custom_component_bytes(id: u16, value: &NbtTag) -> Result<Vec<u8>, WritingError> {
    if let Some(raw) = dynamic_registries::data_component_type(id).and_then(|e| e.raw.as_ref()) {
        return (raw.encode)(value).map_err(WritingError::Message);
    }
    let mut bytes = Vec::new();
    value
        .clone()
        .serialize(&mut NbtWriteHelperJava::new(&mut bytes))
        .map_err(|e| WritingError::Message(e.to_string()))?;
    Ok(bytes)
}

/// Writes the id and the value of each mod component that a client with `ids` gets, with a
/// length prefix if `length_prefixed`.
pub(crate) fn write_custom_components(
    stack: &ItemStack,
    ids: ContentIds,
    length_prefixed: bool,
    write: &mut impl NetworkWriteExt,
) -> Result<(), WritingError> {
    for (id, value) in custom_components(stack, ids) {
        write.put_var_int(&VarInt(i32::from(*id)))?;
        let bytes = custom_component_bytes(*id, value)?;
        if length_prefixed {
            write.put_var_int(&VarInt::from(bytes.len() as i32))?;
        }
        write.write_slice(&bytes)?;
    }
    Ok(())
}

/// The mod component type of a network component id, or `None` for a vanilla id.
pub(crate) fn custom_component_type(id: i32) -> Option<&'static DataComponentTypeEntry> {
    u16::try_from(id)
        .ok()
        .filter(|&id| id >= DataComponent::COUNT)
        .and_then(dynamic_registries::data_component_type)
}

fn decode_custom_component(
    entry: &DataComponentTypeEntry,
    component_data: &[u8],
) -> Result<NbtTag, ReadingError> {
    let mut cursor = Cursor::new(component_data);
    if let Some(raw) = &entry.raw {
        // As `ByteBufCodecs.registryFriendlyLengthPrefixed`, the bytes after the value are skipped.
        return (raw.decode)(&mut cursor).map_err(ReadingError::Message);
    }
    let mut nbt_reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
    NbtTag::deserialize(&mut nbt_reader)
        .map_err(|err| ReadingError::Message(format!("Failed to decode mod component NBT: {err}")))
}

/// Reads the exact bytes that a raw stream codec asks for.
struct NetworkReader<'a, R>(&'a mut R);

impl<R: NetworkReadExt> std::io::Read for NetworkReader<'_, R> {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        self.0
            .read_bytes_to_buf(buf)
            .map_err(|e| std::io::Error::new(std::io::ErrorKind::UnexpectedEof, e.to_string()))?;
        Ok(buf.len())
    }
}

pub(crate) fn read_custom_component(
    entry: &DataComponentTypeEntry,
    read: &mut impl NetworkReadExt,
) -> Result<NbtTag, ReadingError> {
    if let Some(raw) = &entry.raw {
        return (raw.decode)(&mut NetworkReader(read)).map_err(ReadingError::Message);
    }
    read.get_nbt_with_version(&JavaMinecraftVersion::V_26_4)?
        .ok_or_else(|| ReadingError::Message("Missing mod component value".into()))
}

fn serialize_item_stack_with_id(
    stack: &ItemStack,
    item_id: u16,
    version: EncodingKey,
    write: &mut impl NetworkWriteExt,
) -> Result<(), WritingError> {
    if version >= JavaMinecraftVersion::V_1_20_5 {
        if stack.is_empty() {
            write.put_var_int(&VarInt(0))
        } else {
            let stack = &*stack.client_form();
            let (to_add, to_remove) = item_component_counts(stack, version.content_ids())?;
            write.put_var_int(&VarInt::from(stack.item_count))?;
            write.put_var_int(&VarInt::from(item_id))?;
            write.put_var_int(&to_add)?;
            write.put_var_int(&to_remove)?;

            for (id, data) in added_components(stack) {
                write.put_var_int(&VarInt(i32::from(id.to_id())))?;
                serialize(id, data, write, version.content_ids())?;
            }
            write_custom_components(stack, version.content_ids(), false, write)?;

            for (id, data) in &stack.patch {
                if data.is_none() {
                    write.put_var_int(&VarInt(i32::from(id.to_id())))?;
                }
            }

            Ok(())
        }
    } else if version >= JavaMinecraftVersion::V_1_13_2 {
        if stack.is_empty() {
            write.write_bool(false)
        } else {
            write.write_bool(true)?;
            write.put_var_int(&VarInt::from(item_id))?;
            write.write_i8(stack.item_count as i8)?;
            write.write_u8(0)?; // TAG_End (no NBT)
            Ok(())
        }
    } else if version >= JavaMinecraftVersion::V_1_13 {
        // 1.13 and 1.13.1: short id (-1 if empty), byte count, TAG_End
        if stack.is_empty() {
            write.write_i16_be(-1)
        } else {
            write.write_i16_be(item_id as i16)?;
            write.write_i8(stack.item_count as i8)?;
            write.write_u8(0)?; // TAG_End (no NBT)
            Ok(())
        }
    } else {
        // <= 1.12.2: short id (-1 if empty), byte count, short damage, TAG_End
        if stack.is_empty() {
            write.write_i16_be(-1)
        } else {
            write.write_i16_be(item_id as i16)?;
            write.write_i8(stack.item_count as i8)?;
            write.write_i16_be(0)?; // damage / metadata
            write.write_u8(0)?; // TAG_End (no NBT)
            Ok(())
        }
    }
}

fn serialize_length_prefixed_item_stack_with_id(
    stack: &ItemStack,
    item_id: u16,
    version: EncodingKey,
    write: &mut impl NetworkWriteExt,
) -> Result<(), WritingError> {
    if version >= JavaMinecraftVersion::V_1_20_5 {
        if stack.is_empty() {
            write.put_var_int(&VarInt(0))
        } else {
            let stack = &*stack.client_form();
            let (to_add, to_remove) = item_component_counts(stack, version.content_ids())?;
            write.put_var_int(&VarInt::from(stack.item_count))?;
            write.put_var_int(&VarInt::from(item_id))?;
            write.put_var_int(&to_add)?;
            write.put_var_int(&to_remove)?;

            for (id, data) in added_components(stack) {
                write.put_var_int(&VarInt(i32::from(id.to_id())))?;
                let mut comp_buf = Vec::new();
                serialize(id, data, &mut comp_buf, version.content_ids())?;
                write.put_var_int(&VarInt::from(comp_buf.len() as i32))?;
                write.write_slice(&comp_buf)?;
            }
            write_custom_components(stack, version.content_ids(), true, write)?;

            for (id, data) in &stack.patch {
                if data.is_none() {
                    write.put_var_int(&VarInt(i32::from(id.to_id())))?;
                }
            }

            Ok(())
        }
    } else {
        serialize_item_stack_with_id(stack, item_id, version, write)
    }
}

fn serialize_item_cost_with_id(
    stack: &ItemStack,
    item_id: u16,
    version: EncodingKey,
    write: &mut impl NetworkWriteExt,
) -> Result<(), WritingError> {
    let stack = &*stack.client_form();
    let component_count =
        added_components(stack).count() + custom_components(stack, version.content_ids()).len();
    let component_count = i32::try_from(component_count)
        .map_err(|_| WritingError::Message("Too many item cost components".into()))?;

    write.put_var_int(&VarInt::from(item_id))?;
    write.put_var_int(&VarInt::from(stack.item_count))?;
    write.put_var_int(&VarInt(component_count))?;
    for (id, data) in added_components(stack) {
        write.put_var_int(&VarInt(i32::from(id.to_id())))?;
        serialize(id, data, write, version.content_ids())?;
    }
    write_custom_components(stack, version.content_ids(), false, write)
}

/// Reads a registry id, and fails on a value outside the id type instead of truncating it.
pub(crate) fn read_id<T: TryFrom<i32>>(read: &mut impl NetworkReadExt) -> Result<T, ReadingError> {
    let id = read.get_var_int()?.0;
    T::try_from(id).map_err(|_| ReadingError::Message(format!("Invalid id: {id}")))
}

/// Enters one level of item stack nesting, or fails the decode of a value nested too deep.
pub(crate) fn enter_item_nesting() -> Result<NestingGuard, ReadingError> {
    NestingGuard::enter().ok_or_else(|| ReadingError::Message("Item stacks nested too deep".into()))
}

pub(crate) fn component_id(id_val: i32) -> Result<DataComponent, ReadingError> {
    let id_u8 = id_val
        .try_into()
        .map_err(|_| ReadingError::Message(format!("Invalid component ID: {id_val}")))?;
    DataComponent::try_from_id(id_u8)
        .ok_or_else(|| ReadingError::Message(format!("Unknown component ID: {id_val}")))
}

fn decode_custom_name(component_data: &[u8]) -> Result<Box<dyn DataComponentImpl>, ReadingError> {
    let mut cursor = Cursor::new(component_data);
    let mut nbt_reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
    let tag = NbtTag::deserialize(&mut nbt_reader)
        .map_err(|err| ReadingError::Message(format!("Failed to decode CustomName NBT: {err}")))?;
    let name = TextComponent::from_nbt(&tag);
    Ok(CustomNameImpl { name }.to_dyn())
}

fn decode_item_name(component_data: &[u8]) -> Result<Box<dyn DataComponentImpl>, ReadingError> {
    let mut cursor = Cursor::new(component_data);
    let mut nbt_reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
    let tag = NbtTag::deserialize(&mut nbt_reader)
        .map_err(|err| ReadingError::Message(format!("Failed to decode ItemName NBT: {err}")))?;
    let name = match tag {
        NbtTag::String(name) => name.to_string(),
        NbtTag::Compound(compound) => compound
            .get_string("translate")
            .or_else(|| compound.get_string("text"))
            .unwrap_or_default()
            .to_owned(),
        _ => String::new(),
    };
    Ok(ItemNameImpl {
        name: Cow::Owned(name),
    }
    .to_dyn())
}

fn decode_custom_data(component_data: &[u8]) -> Result<Box<dyn DataComponentImpl>, ReadingError> {
    let mut cursor = Cursor::new(component_data);
    let mut nbt_reader = pumpkin_nbt::deserializer::NbtReadHelperJava::new(&mut cursor);
    let tag = NbtTag::deserialize(&mut nbt_reader)
        .map_err(|err| ReadingError::Message(format!("Failed to decode CustomData NBT: {err}")))?;
    let data = match tag {
        NbtTag::Compound(compound) => compound,
        _ => pumpkin_nbt::compound::NbtCompound::new(),
    };
    Ok(CustomDataImpl::new(data).to_dyn())
}

fn decode_component(
    id: DataComponent,
    component_data: &[u8],
) -> Result<Box<dyn DataComponentImpl>, ReadingError> {
    match id {
        DataComponent::CustomName => decode_custom_name(component_data),
        DataComponent::ItemName => decode_item_name(component_data),
        DataComponent::CustomData => decode_custom_data(component_data),
        _ => {
            let mut cursor = Cursor::new(component_data);
            deserialize(id, &mut cursor)
        }
    }
}

/// A component of a length-prefixed patch: a vanilla component, or the value of a mod component
/// type.
enum PatchEntry {
    Vanilla(DataComponent, Box<dyn DataComponentImpl>),
    Custom(u16, NbtTag),
}

fn read_component_length(read: &mut impl NetworkReadExt) -> Result<usize, ReadingError> {
    let byte_len = read.get_var_int()?.0;
    let byte_len: usize = byte_len
        .try_into()
        .map_err(|_| ReadingError::Message("Negative component data length".into()))?;
    if byte_len > crate::MAX_PACKET_DATA_SIZE {
        return Err(ReadingError::TooLarge("Component data too large".into()));
    }
    Ok(byte_len)
}

fn read_length_prefixed_component(
    read: &mut impl NetworkReadExt,
) -> Result<PatchEntry, ReadingError> {
    let id_val = read.get_var_int()?.0;
    if let Some(entry) = custom_component_type(id_val) {
        let mut component_data = vec![0u8; read_component_length(read)?];
        read.read_bytes_to_buf(&mut component_data)?;
        return Ok(PatchEntry::Custom(
            entry.id,
            decode_custom_component(entry, &component_data)?,
        ));
    }
    let id = component_id(id_val)?;
    let byte_len = read_component_length(read)?;

    let component_impl = if byte_len <= 256 {
        let mut stack_buf = [0u8; 256];
        let slice = &mut stack_buf[..byte_len];
        read.read_bytes_to_buf(slice)?;
        decode_component(id, slice)?
    } else {
        let mut component_data = vec![0u8; byte_len];
        read.read_bytes_to_buf(&mut component_data)?;
        decode_component(id, &component_data)?
    };

    Ok(PatchEntry::Vanilla(id, component_impl))
}

impl ItemStackSerializer<'_> {
    pub fn read(
        read: &mut impl NetworkReadExt,
    ) -> Result<ItemStackSerializer<'static>, ReadingError> {
        let item_count = read.get_var_int()?;
        if item_count.0 <= 0 {
            return Ok(ItemStackSerializer(Cow::Borrowed(ItemStack::EMPTY)));
        }
        let _nesting = enter_item_nesting()?;

        let item_id = read.get_var_int()?;
        let num_to_add = read.get_var_int()?.0;
        let num_to_remove = read.get_var_int()?.0;

        if num_to_add < 0 || num_to_remove < 0 {
            return Err(ReadingError::Message("Negative component count".into()));
        }

        let total_components = num_to_add
            .checked_add(num_to_remove)
            .ok_or_else(|| ReadingError::Message("Component count overflow".into()))?;

        if total_components > MAX_COMPONENTS {
            return Err(ReadingError::Message(
                "Too many components in ItemStack patch".into(),
            ));
        }

        let mut patch = DecodedPatch::default();
        for _ in 0..num_to_add {
            let id_val = read.get_var_int()?.0;
            if let Some(entry) = custom_component_type(id_val) {
                patch.put_custom(entry.id, read_custom_component(entry, read)?);
                continue;
            }
            let id = component_id(id_val)?;

            let component_impl = if id == DataComponent::CustomData {
                CustomDataImpl::deserialize(read)?.to_dyn()
            } else {
                deserialize(id, read)?
            };
            patch.put(id, Some(component_impl));
        }

        for _ in 0..num_to_remove {
            let id_val = read.get_var_int()?.0;
            if let Some(entry) = custom_component_type(id_val) {
                patch.remove_custom(entry.id);
                continue;
            }
            let id = component_id(id_val)?;
            patch.put(id, None);
        }

        let item_id_u16: u16 = item_id
            .0
            .try_into()
            .map_err(|_| ReadingError::Message("Invalid item id!".into()))?;

        let item_count = u8::try_from(item_count.0)
            .map_err(|_| ReadingError::Message("Invalid item count!".into()))?;
        let stack = patch.into_stack(item_count, Item::from_id(item_id_u16).unwrap_or(&Item::AIR));
        Ok(ItemStackSerializer(Cow::Owned(stack)))
    }

    pub fn read_with_version(
        read: &mut impl NetworkReadExt,
        version: &JavaMinecraftVersion,
    ) -> Result<ItemStackSerializer<'static>, ReadingError> {
        if *version >= JavaMinecraftVersion::V_1_20_5 {
            let serializer = Self::read(read)?;
            if *version < JavaMinecraftVersion::V_26_3 {
                Ok(ItemStackSerializer(Cow::Owned(
                    serializer.to_stack_for_version(version),
                )))
            } else {
                Ok(serializer)
            }
        } else if *version >= JavaMinecraftVersion::V_1_13_2 {
            let present = read.get_bool()?;
            if !present {
                return Ok(ItemStackSerializer(Cow::Borrowed(ItemStack::EMPTY)));
            }
            let raw_item_id: u16 = read_id(read)?;
            let count = read.get_i8()? as u8;
            let nbt_type = read.get_u8()?;
            if nbt_type != 0 {
                // TAG_End is 0 when no NBT is present
            }
            let item = Item::from_id(raw_item_id).unwrap_or(&Item::AIR);
            Ok(ItemStackSerializer(Cow::Owned(ItemStack::new(count, item))))
        } else if *version >= JavaMinecraftVersion::V_1_13 {
            let raw_item_id = read.get_i16_be()?;
            if raw_item_id == -1 || raw_item_id < 0 {
                return Ok(ItemStackSerializer(Cow::Borrowed(ItemStack::EMPTY)));
            }
            let count = read.get_i8()? as u8;
            let nbt_type = read.get_u8()?;
            if nbt_type != 0 {
                // TAG_End is 0 when no NBT is present
            }
            let item = Item::from_id(raw_item_id as u16).unwrap_or(&Item::AIR);
            Ok(ItemStackSerializer(Cow::Owned(ItemStack::new(count, item))))
        } else {
            let raw_item_id = read.get_i16_be()?;
            if raw_item_id == -1 || raw_item_id < 0 {
                return Ok(ItemStackSerializer(Cow::Borrowed(ItemStack::EMPTY)));
            }
            let count = read.get_i8()? as u8;
            let _damage = read.get_i16_be()?;
            let nbt_type = read.get_u8()?;
            if nbt_type != 0 {
                // TAG_End is 0 when no NBT is present
            }
            let item = Item::from_id(raw_item_id as u16).unwrap_or(&Item::AIR);
            Ok(ItemStackSerializer(Cow::Owned(ItemStack::new(count, item))))
        }
    }

    pub fn read_untrusted_with_version(
        read: &mut impl NetworkReadExt,
        version: &JavaMinecraftVersion,
    ) -> Result<ItemStackSerializer<'static>, ReadingError> {
        if *version >= JavaMinecraftVersion::V_1_21_5 {
            Self::read_length_prefixed_optional(read)
        } else {
            Self::read_with_version(read, version)
        }
    }

    pub fn read_template_with_version(
        read: &mut impl NetworkReadExt,
        version: &JavaMinecraftVersion,
    ) -> Result<ItemStackSerializer<'static>, ReadingError> {
        if *version < JavaMinecraftVersion::V_26_1 {
            Self::read_with_version(read, version)
        } else {
            Self::read_template0(read, version)
        }
    }

    pub fn read_optional_template_with_version(
        read: &mut impl NetworkReadExt,
        version: &JavaMinecraftVersion,
    ) -> Result<ItemStackSerializer<'static>, ReadingError> {
        if *version < JavaMinecraftVersion::V_26_1 {
            Self::read_with_version(read, version)
        } else if read.get_bool()? {
            Self::read_template0(read, version)
        } else {
            Ok(ItemStackSerializer(Cow::Borrowed(ItemStack::EMPTY)))
        }
    }

    pub fn read_template0(
        read: &mut impl NetworkReadExt,
        _version: &JavaMinecraftVersion,
    ) -> Result<ItemStackSerializer<'static>, ReadingError> {
        let (item, count, patch) = Self::read_template_parts(read)?;
        let count =
            u8::try_from(count).map_err(|_| ReadingError::Message("Invalid item count!".into()))?;
        Ok(ItemStackSerializer(Cow::Owned(
            patch.into_stack(count, item),
        )))
    }

    /// Consume a template without narrowing its `VarInt` count to an inventory stack count.
    pub(crate) fn skip_template(read: &mut impl NetworkReadExt) -> Result<(), ReadingError> {
        Self::read_template_parts(read).map(|_| ())
    }

    fn read_template_parts(
        read: &mut impl NetworkReadExt,
    ) -> Result<(&'static Item, i32, DecodedPatch), ReadingError> {
        let _nesting = enter_item_nesting()?;
        let raw_item_id = read.get_var_int()?;
        let item_count = read.get_var_int()?.0;

        let item_id_u16: u16 = raw_item_id
            .0
            .try_into()
            .map_err(|_| ReadingError::Message("Invalid item id!".into()))?;
        let item = Item::from_id(item_id_u16).unwrap_or(&Item::AIR);

        if item_count == 0 || item == &Item::AIR {
            return Err(ReadingError::Message(
                "Can't read empty item stack template".into(),
            ));
        }

        let num_to_add = read.get_var_int()?.0;
        let num_to_remove = read.get_var_int()?.0;

        if num_to_add < 0 || num_to_remove < 0 {
            return Err(ReadingError::Message("Negative component count".into()));
        }

        let total_components = num_to_add
            .checked_add(num_to_remove)
            .ok_or_else(|| ReadingError::Message("Component count overflow".into()))?;

        if total_components > MAX_COMPONENTS {
            return Err(ReadingError::Message(
                "Too many components in ItemStack patch".into(),
            ));
        }

        let mut patch = DecodedPatch::default();
        for _ in 0..num_to_add {
            let id_val = read.get_var_int()?.0;
            if let Some(entry) = custom_component_type(id_val) {
                patch.put_custom(entry.id, read_custom_component(entry, read)?);
                continue;
            }
            let id = component_id(id_val)?;

            let component_impl = if id == DataComponent::CustomData {
                CustomDataImpl::deserialize(read)?.to_dyn()
            } else {
                deserialize(id, read)?
            };
            patch.put(id, Some(component_impl));
        }

        for _ in 0..num_to_remove {
            let id_val = read.get_var_int()?.0;
            if let Some(entry) = custom_component_type(id_val) {
                patch.remove_custom(entry.id);
                continue;
            }
            let id = component_id(id_val)?;
            patch.put(id, None);
        }

        Ok((item, item_count, patch))
    }

    pub fn write(&self, write: &mut impl NetworkWriteExt) -> Result<(), WritingError> {
        self.write_with_version(write, &JavaMinecraftVersion::V_26_4.into())
    }

    pub fn read_length_prefixed_optional(
        read: &mut impl NetworkReadExt,
    ) -> Result<ItemStackSerializer<'static>, ReadingError> {
        let item_count = read.get_var_int()?;
        if item_count.0 <= 0 {
            return Ok(ItemStackSerializer(Cow::Borrowed(ItemStack::EMPTY)));
        }
        let item_count_u8 = item_count
            .0
            .try_into()
            .map_err(|_| ReadingError::Message("Invalid item count!".into()))?;
        let _nesting = enter_item_nesting()?;

        let item_id = read.get_var_int()?;
        let num_to_add = read.get_var_int()?.0;
        let num_to_remove = read.get_var_int()?.0;

        if num_to_add < 0 || num_to_remove < 0 {
            return Err(ReadingError::Message("Negative component count".into()));
        }

        let total_components = num_to_add
            .checked_add(num_to_remove)
            .ok_or_else(|| ReadingError::Message("Component count overflow".into()))?;

        if total_components > MAX_COMPONENTS {
            return Err(ReadingError::Message(
                "Too many components in ItemStack patch".into(),
            ));
        }

        let mut patch = DecodedPatch::default();
        for _ in 0..num_to_add {
            match read_length_prefixed_component(read)? {
                PatchEntry::Vanilla(id, component_impl) => patch.put(id, Some(component_impl)),
                PatchEntry::Custom(id, value) => patch.put_custom(id, value),
            }
        }

        for _ in 0..num_to_remove {
            let id_val = read.get_var_int()?.0;
            match custom_component_type(id_val) {
                Some(entry) => patch.remove_custom(entry.id),
                None => patch.put(component_id(id_val)?, None),
            }
        }

        let item_id_u16 = item_id
            .0
            .try_into()
            .map_err(|_| ReadingError::Message("Invalid item id!".into()))?;

        let stack = patch.into_stack(
            item_count_u8,
            Item::from_id(item_id_u16).unwrap_or(&Item::AIR),
        );
        Ok(ItemStackSerializer(Cow::Owned(stack)))
    }

    pub fn write_with_version(
        &self,
        write: &mut impl NetworkWriteExt,
        version: &EncodingKey,
    ) -> Result<(), WritingError> {
        serialize_item_stack_with_id(
            self.0.as_ref(),
            self.0.item.to_java_network_id(version.content_ids()),
            *version,
            write,
        )
    }

    pub fn write_length_prefixed_with_version(
        &self,
        write: &mut impl NetworkWriteExt,
        version: &EncodingKey,
    ) -> Result<(), WritingError> {
        serialize_length_prefixed_item_stack_with_id(
            self.0.as_ref(),
            self.0.item.to_java_network_id(version.content_ids()),
            *version,
            write,
        )
    }

    pub fn write_item_cost_with_version(
        &self,
        write: &mut impl NetworkWriteExt,
        version: &EncodingKey,
    ) -> Result<(), WritingError> {
        serialize_item_cost_with_id(
            self.0.as_ref(),
            self.0.item.to_java_network_id(version.content_ids()),
            *version,
            write,
        )
    }

    pub fn write_untrusted_with_version(
        &self,
        write: &mut impl NetworkWriteExt,
        version: &EncodingKey,
    ) -> Result<(), WritingError> {
        if *version >= JavaMinecraftVersion::V_1_21_5 {
            self.write_length_prefixed_with_version(write, version)
        } else {
            self.write_with_version(write, version)
        }
    }

    pub fn write_template_with_version(
        &self,
        write: &mut impl NetworkWriteExt,
        version: &EncodingKey,
    ) -> Result<(), WritingError> {
        if *version < JavaMinecraftVersion::V_26_1 {
            self.write_with_version(write, version)
        } else {
            self.write_template0(write, version)
        }
    }

    pub fn write_optional_template_with_version(
        &self,
        write: &mut impl NetworkWriteExt,
        version: &EncodingKey,
    ) -> Result<(), WritingError> {
        if *version < JavaMinecraftVersion::V_26_1 {
            self.write_with_version(write, version)
        } else if !self.0.is_empty() {
            write.write_bool(true)?;
            self.write_template0(write, version)
        } else {
            write.write_bool(false)
        }
    }

    pub fn write_template0(
        &self,
        write: &mut impl NetworkWriteExt,
        version: &EncodingKey,
    ) -> Result<(), WritingError> {
        if self.0.is_empty() {
            return Err(WritingError::Message(
                "Can't write empty item stack template".into(),
            ));
        }
        let stack = &*self.0.client_form();
        let (to_add, to_remove) = item_component_counts(stack, version.content_ids())?;
        write.put_var_int(&VarInt::from(
            stack.item.to_java_network_id(version.content_ids()),
        ))?;
        write.put_var_int(&VarInt::from(stack.item_count))?;
        write.put_var_int(&to_add)?;
        write.put_var_int(&to_remove)?;

        for (id, data) in added_components(stack) {
            write.put_var_int(&VarInt(i32::from(id.to_id())))?;
            serialize(id, data, write, version.content_ids())?;
        }
        write_custom_components(stack, version.content_ids(), false, write)?;

        for (id, data) in &stack.patch {
            if data.is_none() {
                write.put_var_int(&VarInt(i32::from(id.to_id())))?;
            }
        }

        Ok(())
    }

    /// The stack that a client with `ids` has for `stack`: what it decodes from the bytes that it
    /// gets. A client does not get all that a stack holds: it gets the blocks of a data pack tag
    /// instead of its name, and nothing of the parts that did not load.
    #[must_use]
    pub fn shown_to(stack: &ItemStack, ids: ContentIds) -> Option<ItemStack> {
        let mut bytes = Vec::new();
        ItemStackSerializer(Cow::Borrowed(stack))
            .write_length_prefixed_with_version(
                &mut bytes,
                &EncodingKey::new(pumpkin_data::packet::CURRENT_MC_VERSION, ids),
            )
            .ok()?;
        let shown = ItemStackSerializer::read_length_prefixed_optional(&mut &*bytes).ok()?;
        Some(shown.to_stack())
    }

    /// The server stack for a stack that a creative client sends for a slot with `current`. When
    /// `incoming` is what the client has for `current`, the result is `current` with the count of
    /// `incoming`. A larger count gives `None`: the hidden parts belong to the items that had them.
    #[must_use]
    pub fn restore_from_client(
        current: &ItemStack,
        incoming: &ItemStack,
        ids: ContentIds,
    ) -> Option<ItemStack> {
        if current.is_empty() || incoming.is_empty() {
            return None;
        }
        if incoming.item_count > current.item_count {
            return None;
        }
        let shown = Self::shown_to(current, ids)?;
        shown.are_items_and_components_equal(incoming).then(|| {
            let mut stack = current.clone();
            stack.item_count = incoming.item_count;
            stack
        })
    }

    #[must_use]
    pub fn to_stack(self) -> ItemStack {
        self.0.into_owned()
    }

    #[must_use]
    pub fn to_stack_for_version(self, _version: &JavaMinecraftVersion) -> ItemStack {
        self.0.into_owned()
    }
}

impl From<ItemStack> for ItemStackSerializer<'_> {
    fn from(item: ItemStack) -> Self {
        ItemStackSerializer(Cow::Owned(item))
    }
}

impl From<Option<ItemStack>> for ItemStackSerializer<'_> {
    fn from(item: Option<ItemStack>) -> Self {
        item.map_or_else(
            || ItemStackSerializer(Cow::Borrowed(ItemStack::EMPTY)),
            ItemStackSerializer::from,
        )
    }
}

#[derive(Debug, Clone)]
pub struct ItemComponentHash {
    /// The hash of each added component, by component type id.
    pub added: BTreeMap<i32, i32>,
    /// The removed component type ids.
    pub removed: BTreeSet<i32>,
}

impl ItemComponentHash {
    pub fn read(read: &mut impl NetworkReadExt) -> Result<Self, ReadingError> {
        let added_length = read.get_var_int()?;
        if added_length.0 < 0 || added_length.0 > MAX_COMPONENTS {
            return Err(ReadingError::Message("added_length out of bounds".into()));
        }
        // `HashedPatchMap.STREAM_CODEC` reads the added hashes into a map and the removed
        // types into a set.
        let mut added = BTreeMap::new();
        for _ in 0..added_length.0 {
            let component_id = read.get_var_int()?.0;
            let component_value = read.get_i32()?;
            added.insert(component_id, component_value);
        }

        let removed_length = read.get_var_int()?;
        if removed_length.0 < 0 || removed_length.0 > MAX_COMPONENTS {
            return Err(ReadingError::Message("removed_length out of bounds".into()));
        }
        let mut removed = BTreeSet::new();
        for _ in 0..removed_length.0 {
            removed.insert(read.get_var_int()?.0);
        }

        Ok(Self { added, removed })
    }

    pub fn write(&self, write: &mut impl NetworkWriteExt) -> Result<(), WritingError> {
        write.put_var_int(&VarInt::from(self.added.len() as i32))?;
        for (id, val) in &self.added {
            write.put_var_int(&VarInt(*id))?;
            write.put_i32(*val)?;
        }
        write.put_var_int(&VarInt::from(self.removed.len() as i32))?;
        for id in &self.removed {
            write.put_var_int(&VarInt(*id))?;
        }
        Ok(())
    }
}

#[derive(Debug, Clone)]
pub struct ItemStackHash {
    item_id: VarInt,
    count: VarInt,
    components: ItemComponentHash,
}

#[derive(Debug, Clone)]
pub struct OptionalItemStackHash(pub Option<ItemStackHash>);

impl OptionalItemStackHash {
    pub fn read(read: &mut impl NetworkReadExt) -> Result<Self, ReadingError> {
        let is_some = read.get_bool()?;
        if is_some {
            let item_id = read.get_var_int()?;
            let count = read.get_var_int()?;
            let components = ItemComponentHash::read(read)?;

            Ok(Self(Some(ItemStackHash {
                item_id,
                count,
                components,
            })))
        } else {
            Ok(Self(None))
        }
    }

    pub fn write(&self, write: &mut impl NetworkWriteExt) -> Result<(), WritingError> {
        if let Some(hash) = &self.0 {
            write.put_bool(true)?;
            write.put_var_int(&hash.item_id)?;
            write.put_var_int(&hash.count)?;
            hash.components.write(write)?;
        } else {
            write.put_bool(false)?;
        }
        Ok(())
    }

    /// `HashedStack.matches`: the item, the count and `HashedPatchMap.matches` of the patch.
    ///
    /// A client hashes a stack in the form of its connection: a `Real` client with the custom
    /// id and the mod components, a `Display` client with the display id and no mod components.
    #[must_use]
    pub fn hash_equals(&self, other: &ItemStack, ids: ContentIds) -> bool {
        let Some(hash) = &self.0 else {
            return other.is_empty();
        };
        hash.count == other.item_count.into()
            && hash.item_id == other.item.to_java_network_id(ids).into()
            && hash.components.matches(other, ids)
    }
}

impl ItemComponentHash {
    fn matches(&self, stack: &ItemStack, ids: ContentIds) -> bool {
        let stack = &*stack.client_form();
        // The client holds the patch as a map, so a repeated component counts once and its
        // last entry wins.
        let mut patch = BTreeMap::new();
        for (id, _) in stack.patch.iter().filter(|(_, data)| data.is_none()) {
            patch.insert(i32::from(id.to_id()), None);
        }
        for (id, data) in added_components(stack) {
            patch.insert(i32::from(id.to_id()), Some(data.get_hash()));
        }
        for (id, value) in custom_components(stack, ids) {
            patch.insert(
                i32::from(*id),
                Some(pumpkin_data::data_component_impl::hash_ops::mod_component(value) as i32),
            );
        }
        let removed = patch.values().filter(|hash| hash.is_none()).count();
        removed == self.removed.len()
            && patch.len() - removed == self.added.len()
            && patch.iter().all(|(id, hash)| {
                hash.as_ref().map_or_else(
                    || self.removed.contains(id),
                    |hash| self.added.get(id) == Some(hash),
                )
            })
    }
}

pub struct ItemStackTemplateSerializer<'a>(pub Cow<'a, ItemStack>);

impl ItemStackTemplateSerializer<'_> {
    pub fn write_with_version(
        &self,
        write: &mut impl NetworkWriteExt,
        version: &EncodingKey,
    ) -> Result<(), WritingError> {
        let serializer = ItemStackSerializer(Cow::Borrowed(self.0.as_ref()));
        serializer.write_template_with_version(write, version)
    }

    pub fn write(&self, write: &mut impl NetworkWriteExt) -> Result<(), WritingError> {
        self.write_with_version(write, &JavaMinecraftVersion::V_26_4.into())
    }
}

impl From<ItemStack> for ItemStackTemplateSerializer<'_> {
    fn from(item: ItemStack) -> Self {
        ItemStackTemplateSerializer(Cow::Owned(item))
    }
}

pub struct ItemStackOptionalTemplateSerializer<'a>(pub Cow<'a, ItemStack>);

impl ItemStackOptionalTemplateSerializer<'_> {
    pub fn write_with_version(
        &self,
        write: &mut impl NetworkWriteExt,
        version: &EncodingKey,
    ) -> Result<(), WritingError> {
        let serializer = ItemStackSerializer(Cow::Borrowed(self.0.as_ref()));
        serializer.write_optional_template_with_version(write, version)
    }

    pub fn write(&self, write: &mut impl NetworkWriteExt) -> Result<(), WritingError> {
        self.write_with_version(write, &JavaMinecraftVersion::V_26_4.into())
    }
}

impl From<ItemStack> for ItemStackOptionalTemplateSerializer<'_> {
    fn from(item: ItemStack) -> Self {
        ItemStackOptionalTemplateSerializer(Cow::Owned(item))
    }
}

impl From<Option<ItemStack>> for ItemStackOptionalTemplateSerializer<'_> {
    fn from(item: Option<ItemStack>) -> Self {
        item.map_or_else(
            || ItemStackOptionalTemplateSerializer(Cow::Borrowed(ItemStack::EMPTY)),
            ItemStackOptionalTemplateSerializer::from,
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use pumpkin_data::data_component_impl::{
        DamageImpl, ItemModelImpl, MaxDamageImpl, MaxStackSizeImpl, PotDecorationsImpl,
        RepairCostImpl, UnbreakableImpl,
    };

    /// `HashOps.createString`: the tag, the UTF-16 length and the UTF-16 code units.
    fn string_hash(value: &str) -> u32 {
        let mut bytes = vec![12];
        bytes.extend((value.encode_utf16().count() as i32).to_le_bytes());
        bytes.extend(value.encode_utf16().flat_map(u16::to_le_bytes));
        crc32c::crc32c(&bytes)
    }

    /// `HashOps.createMap` of one entry.
    fn map_hash(key: &str, value: u32) -> u32 {
        let mut bytes = vec![2];
        bytes.extend(string_hash(key).to_le_bytes());
        bytes.extend(value.to_le_bytes());
        bytes.push(3);
        crc32c::crc32c(&bytes)
    }

    /// The bytes of `HashedStack.STREAM_CODEC` for a stack with one added component.
    fn client_hash(item: &Item, component: DataComponent, hash: i32) -> OptionalItemStackHash {
        let mut bytes = vec![1];
        bytes.write_var_int(&VarInt(i32::from(item.id))).unwrap();
        bytes.write_var_int(&VarInt(1)).unwrap();
        bytes.write_var_int(&VarInt(1)).unwrap();
        bytes
            .write_var_int(&VarInt(i32::from(component.to_id())))
            .unwrap();
        bytes.extend(hash.to_be_bytes());
        bytes.write_var_int(&VarInt(0)).unwrap();
        OptionalItemStackHash::read(&mut bytes.as_slice()).unwrap()
    }

    #[test]
    fn client_hash_of_decorated_pot_matches() {
        let pot = PotDecorationsImpl {
            back: Some(ItemStack::new(1, &Item::BRICK)),
            left: None,
            right: None,
            front: None,
        };
        let stack = ItemStack::new_with_component(
            1,
            &Item::DECORATED_POT,
            vec![(DataComponent::PotDecorations, Some(pot.to_dyn()))],
        );
        // `PotDecorations.CODEC` with one side, an `ItemStackTemplate.CODEC` map with its id.
        let expected = map_hash("back", map_hash("id", string_hash("minecraft:brick"))) as i32;
        let pot = DataComponent::PotDecorations;
        assert!(
            client_hash(&Item::DECORATED_POT, pot, expected)
                .hash_equals(&stack, ContentIds::Display)
        );
        assert!(
            !client_hash(&Item::DECORATED_POT, pot, expected ^ 1)
                .hash_equals(&stack, ContentIds::Display)
        );
        // The same number of components with another type does not match.
        let other = DataComponent::Damage;
        assert!(
            !client_hash(&Item::DECORATED_POT, other, expected)
                .hash_equals(&stack, ContentIds::Display)
        );
    }

    /// A creative slot stack in the 26.3 shape: a bundle that holds `levels` bundles inside
    /// each other, each an `ItemStackTemplate` with one `bundle_contents` entry.
    fn nested_bundles(levels: usize) -> Vec<u8> {
        let var_int = |value: i32| {
            let mut bytes = Vec::new();
            bytes.write_var_int(&VarInt(value)).unwrap();
            bytes
        };
        let bundle = i32::from(Item::BUNDLE.id);
        let contents = i32::from(DataComponent::BundleContents.to_id());
        // Item, count, one added and no removed component, then one bundle entry.
        let level = [
            var_int(bundle),
            var_int(1),
            var_int(1),
            var_int(0),
            var_int(contents),
            var_int(1),
        ]
        .concat();
        let innermost = [var_int(bundle), var_int(1), var_int(0), var_int(0)].concat();
        let mut data = var_int(1);
        data.extend(level.repeat(levels - 1));
        data.extend(innermost);
        [
            var_int(1),
            var_int(bundle),
            var_int(1),
            var_int(0),
            var_int(contents),
            var_int(data.len() as i32),
            data,
        ]
        .concat()
    }

    fn read_creative_stack(bytes: &[u8]) -> Result<ItemStackSerializer<'static>, ReadingError> {
        ItemStackSerializer::read_length_prefixed_optional(&mut &*bytes)
    }

    #[test]
    fn nested_templates_up_to_the_limit_decode_on_a_small_stack() {
        use pumpkin_data::item_stack::nesting::MAX_ITEM_NESTING;
        // The top stack and `MAX_ITEM_NESTING - 1` templates inside it.
        let bytes = nested_bundles(MAX_ITEM_NESTING as usize - 1);
        let decoded = std::thread::Builder::new()
            .stack_size(1024 * 1024)
            .spawn(move || read_creative_stack(&bytes).map(super::ItemStackSerializer::to_stack))
            .unwrap()
            .join()
            .expect("the decode fits a 1 MiB stack");
        assert_eq!(decoded.unwrap().item, &Item::BUNDLE);
        assert!(read_creative_stack(&nested_bundles(MAX_ITEM_NESTING as usize)).is_err());
    }

    /// Custom data whose root compound and the lists or compounds in it make `containers`
    /// levels inside each other.
    fn nested_custom_data(containers: usize, lists: bool) -> pumpkin_nbt::compound::NbtCompound {
        use pumpkin_nbt::compound::NbtCompound;
        let mut tag = NbtTag::String("x".into());
        for _ in 1..containers {
            tag = if lists {
                NbtTag::List(vec![tag])
            } else {
                let mut compound = NbtCompound::new();
                compound.put("a", tag);
                NbtTag::Compound(compound)
            };
        }
        let mut custom = NbtCompound::new();
        custom.put("a", tag);
        custom
    }

    /// A text of `levels` components inside each other through hover texts.
    fn nested_hover_text(levels: usize) -> TextComponent {
        use pumpkin_util::text::hover::HoverEvent;
        // A styled text is a compound, so the innermost component counts as a level too.
        let mut text = TextComponent::text("x").bold();
        for _ in 1..levels {
            text = TextComponent::text("x").hover_event(HoverEvent::show_text(text));
        }
        text
    }

    /// A stick with the custom data and the lore line.
    fn stick(custom: pumpkin_nbt::compound::NbtCompound, lore: TextComponent) -> ItemStack {
        use pumpkin_data::data_component_impl::LoreImpl;
        let mut stack = ItemStack::new(1, &Item::STICK);
        stack.set_data_component(CustomDataImpl { data: custom });
        stack.set_data_component(LoreImpl { lines: vec![lore] });
        stack
    }

    /// A bundle with `MAX_ITEM_NESTING` stacks inside each other, the innermost one `stack`.
    fn deepest_stack(mut stack: ItemStack) -> ItemStack {
        use pumpkin_data::data_component_impl::BundleContentsImpl;
        use pumpkin_data::item_stack::nesting::MAX_ITEM_NESTING;
        for _ in 1..MAX_ITEM_NESTING {
            let mut outer = ItemStack::new(1, &Item::BUNDLE);
            outer.set_data_component(BundleContentsImpl::new(vec![stack]));
            stack = outer;
        }
        stack
    }

    fn write_creative_stack(stack: &ItemStack) -> Vec<u8> {
        let mut bytes = Vec::new();
        ItemStackSerializer(Cow::Borrowed(stack))
            .write_untrusted_with_version(&mut bytes, &JavaMinecraftVersion::V_26_4.into())
            .unwrap();
        bytes
    }

    /// Custom data is `ByteBufCodecs.COMPOUND_TAG`, which reads with `NbtAccounter.defaultQuota`:
    /// 512 lists and compounds, its root compound included, decode and 513 do not.
    #[test]
    fn custom_data_nests_as_deep_as_vanilla_reads() {
        use pumpkin_nbt::MAX_NBT_DEPTH;
        for lists in [true, false] {
            let at_limit = stick(
                nested_custom_data(MAX_NBT_DEPTH, lists),
                TextComponent::empty(),
            );
            assert!(read_creative_stack(&write_creative_stack(&at_limit)).is_ok());
            let too_deep = stick(
                nested_custom_data(MAX_NBT_DEPTH + 1, lists),
                TextComponent::empty(),
            );
            assert!(read_creative_stack(&write_creative_stack(&too_deep)).is_err());
        }
    }

    /// A lore line nested deeper than `MAX_TEXT_NESTING` decodes as empty text, as any other
    /// malformed text does.
    #[test]
    fn lore_nested_deeper_than_the_text_limit_is_empty() {
        use pumpkin_data::data_component_impl::LoreImpl;
        use pumpkin_util::text::MAX_TEXT_NESTING;
        let lore = |levels: usize| {
            let stack = stick(
                pumpkin_nbt::compound::NbtCompound::new(),
                nested_hover_text(levels),
            );
            let read = read_creative_stack(&write_creative_stack(&stack))
                .unwrap()
                .to_stack();
            read.get_data_component::<LoreImpl>().unwrap().lines[0].clone()
        };
        assert_eq!(
            lore(MAX_TEXT_NESTING as usize),
            nested_hover_text(MAX_TEXT_NESTING as usize)
        );
        assert_eq!(lore(MAX_TEXT_NESTING as usize + 1), TextComponent::empty());
    }

    /// The deepest value that the decoders accept: the most nested stacks, the deepest NBT and
    /// the deepest text. A Tokio worker has a 2 MiB stack, and the decode, the hash and the
    /// write of the value that the server sends back fit in three quarters of it in a debug
    /// build.
    #[test]
    fn the_deepest_nesting_fits_three_quarters_of_a_worker_stack() {
        use pumpkin_nbt::MAX_NBT_DEPTH;
        use pumpkin_util::text::MAX_TEXT_NESTING;
        for lists in [true, false] {
            let bytes = write_creative_stack(&deepest_stack(stick(
                nested_custom_data(MAX_NBT_DEPTH, lists),
                nested_hover_text(MAX_TEXT_NESTING as usize),
            )));
            let sent = std::thread::Builder::new()
                .stack_size(3 * 512 * 1024)
                .spawn(move || {
                    let stack = read_creative_stack(&bytes).unwrap().to_stack();
                    let hashes: i64 = stack
                        .patch
                        .iter()
                        .filter_map(|(_, data)| data.as_ref())
                        .map(|data| i64::from(data.get_hash()))
                        .sum();
                    (write_creative_stack(&stack).len(), hashes)
                })
                .unwrap()
                .join()
                .expect("the deepest value fits three quarters of a 2 MiB stack");
            assert!(sent.0 > 4096);
        }
    }

    #[test]
    fn deeply_nested_templates_fail_to_decode() {
        let bytes = nested_bundles(100_000);
        assert!(read_creative_stack(&bytes).is_err());
        // The failed decode releases every level.
        assert!(read_creative_stack(&nested_bundles(2)).is_ok());
    }

    /// A creative slot stick whose `can_place_on` holds a block predicate whose exact components
    /// hold `can_place_on` again, `levels` predicates deep.
    fn nested_block_predicates(levels: usize) -> Vec<u8> {
        let can_place_on = i32::from(DataComponent::CanPlaceOn.to_id());
        // One predicate: no blocks, no properties, no nbt, one exact component.
        let level = var_ints(&[1, 0, 0, 0, 1, can_place_on]);
        let mut data = level.repeat(levels - 1);
        // The last predicate has no exact component.
        data.extend([1, 0, 0, 0, 0]);
        // The partial predicates of each level.
        data.extend(std::iter::repeat_n(0, levels));
        let stick = i32::from(Item::STICK.id);
        let mut bytes = var_ints(&[1, stick, 1, 0, can_place_on, data.len() as i32]);
        bytes.extend(data);
        bytes
    }

    #[test]
    fn block_predicates_count_in_the_nesting_limit() {
        use pumpkin_data::item_stack::nesting::MAX_ITEM_NESTING;
        // The stick is one level, and each predicate is one more.
        let within = nested_block_predicates(MAX_ITEM_NESTING as usize - 1);
        assert!(read_creative_stack(&within).is_ok());
        assert!(read_creative_stack(&nested_block_predicates(MAX_ITEM_NESTING as usize)).is_err());
        assert!(read_creative_stack(&within).is_ok());
    }

    fn var_ints(values: &[i32]) -> Vec<u8> {
        let mut bytes = Vec::new();
        for value in values {
            bytes.write_var_int(&VarInt(*value)).unwrap();
        }
        bytes
    }

    /// `DataComponentPatch.STREAM_CODEC` decodes into a map: a later entry for the same type
    /// replaces an earlier one.
    #[test]
    fn duplicate_components_decode_into_one_entry() {
        let unbreakable = i32::from(DataComponent::Unbreakable.to_id());
        let sword = i32::from(Item::DIAMOND_SWORD.id);
        let mut bytes = var_ints(&[1, sword, 256, 0]);
        for _ in 0..256 {
            // The type, then the length of its empty `Unit` value.
            bytes.extend(var_ints(&[unbreakable, 0]));
        }
        let stack = read_creative_stack(&bytes).unwrap().to_stack();
        let entries = |stack: &ItemStack| {
            stack
                .patch
                .iter()
                .filter(|(id, _)| *id == DataComponent::Unbreakable)
                .count()
        };
        assert_eq!(entries(&stack), 1);

        let mut written = Vec::new();
        ItemStackSerializer::from(stack)
            .write_length_prefixed_with_version(&mut written, &JavaMinecraftVersion::V_26_4.into())
            .unwrap();
        assert_eq!(
            written,
            [var_ints(&[1, sword, 1, 0]), var_ints(&[unbreakable, 0])].concat()
        );
    }

    /// A 26.4.1 creative slot stack for a diamond sword whose patch holds a value equal to the
    /// default of the item (`max_stack_size` 1) and a removal of a component that the sword
    /// lacks (`custom_name`). Vanilla builds the stack with `PatchedDataComponentMap.fromPatch`, which
    /// drops both entries.
    fn redundant_patch_sword() -> Vec<u8> {
        let max_stack_size = i32::from(DataComponent::MaxStackSize.to_id());
        let custom_name = i32::from(DataComponent::CustomName.to_id());
        let sword = i32::from(Item::DIAMOND_SWORD.id);
        // Count 1, one added and one removed component, the length-prefixed value `1`.
        [var_ints(&[
            1,
            sword,
            1,
            1,
            max_stack_size,
            1,
            1,
            custom_name,
        ])]
        .concat()
    }

    #[test]
    fn a_decoded_patch_drops_default_values_and_removals_of_missing_components() {
        let stack = read_creative_stack(&redundant_patch_sword())
            .unwrap()
            .to_stack();
        assert_eq!(stack.item, &Item::DIAMOND_SWORD);
        assert!(stack.patch.is_empty());
    }

    fn unhex(text: &str) -> Vec<u8> {
        (0..text.len())
            .step_by(2)
            .map(|i| u8::from_str_radix(&text[i..i + 2], 16).unwrap())
            .collect()
    }

    fn assert_slot_and_hash(name: &str, stack: &ItemStack, slot: &str, hashed: &str) {
        let mut bytes = Vec::new();
        ItemStackSerializer::from(stack.clone())
            .write(&mut bytes)
            .unwrap();
        assert_eq!(bytes, unhex(slot), "{name}");
        let hashed = unhex(hashed);
        let hash = OptionalItemStackHash::read(&mut hashed.as_slice()).unwrap();
        assert!(hash.hash_equals(stack, ContentIds::Display), "{name}");
    }

    /// Recorded from the 26.4.1 server classes: the bytes of `ItemStack.OPTIONAL_STREAM_CODEC`
    /// and of `HashedStack.STREAM_CODEC` for the same steps.
    #[test]
    fn cleaned_stacks_have_the_bytes_and_the_hashes_of_vanilla() {
        use pumpkin_data::data_component_impl::{BundleContentsImpl, ContainerImpl};

        assert_eq!(redundant_patch_sword(), unhex("01b108010101010106"));
        let sword = read_creative_stack(&redundant_patch_sword())
            .unwrap()
            .to_stack();
        assert_slot_and_hash("creative sword", &sword, "01b1080000", "01b108010000");

        // A template keeps its patch: the sword has no `unbreakable` to remove.
        let mut template = ItemStack::new(2, &Item::IRON_SWORD);
        template.patch = vec![
            (
                DataComponent::Damage,
                Some(DamageImpl { damage: 300 }.to_dyn()),
            ),
            (DataComponent::Unbreakable, None),
        ];
        let mut bundle = ItemStack::new(1, &Item::BUNDLE);
        bundle.set_data_component(BundleContentsImpl::new(vec![template]));
        assert_slot_and_hash(
            "bundle",
            &bundle,
            "01990901003501ac0802010103ac0204",
            "01990901013582fadd5a00",
        );
        bundle.set_data_component(BundleContentsImpl::new(Vec::new()));
        assert_slot_and_hash("emptied bundle", &bundle, "0199090000", "019909010000");

        let mut shulker = ItemStack::new(1, &Item::SHULKER_BOX);
        shulker.set_data_component(ContainerImpl { items: Vec::new() });
        assert_slot_and_hash("empty box", &shulker, "01a6050000", "01a605010000");
        shulker.set_data_component(ContainerImpl {
            items: vec![(0, ItemStack::new(5, &Item::STONE))],
        });
        assert_slot_and_hash(
            "filled box",
            &shulker,
            "01a60501004e010101050000",
            "01a60501014e8ad6f10b00",
        );
        shulker.remove_data_component(DataComponent::Container);
        assert_slot_and_hash(
            "box without container",
            &shulker,
            "01a60500014e",
            "01a6050100014e",
        );

        let mut sword = ItemStack::new(1, &Item::IRON_SWORD);
        sword.remove_data_component(DataComponent::CustomName);
        assert_slot_and_hash("sword", &sword, "01ac080000", "01ac08010000");
    }

    /// The patch of the server keeps an entry only for its saved form. The client does not get
    /// it, and the hash that it sends back matches.
    #[test]
    fn a_client_does_not_get_an_entry_that_holds_only_a_saved_form() {
        let saved = pumpkin_nbt::snbt::parse_snbt(
            r#"{id:"iron_sword",components:{enchantments:{"mymod:gone":1}}}"#,
        )
        .unwrap();
        let sword = ItemStack::read_item_stack(saved.extract_compound().unwrap()).unwrap();
        assert_eq!(sword.patch.len(), 1);
        assert_slot_and_hash("sword", &sword, "01ac080000", "01ac08010000");
    }

    /// The bytes of `HashedStack.STREAM_CODEC` from a 26.4.1 client for a plain diamond sword:
    /// the item, count 1 and an empty patch.
    #[test]
    fn a_vanilla_client_hash_of_the_cleaned_stack_matches() {
        let sword = i32::from(Item::DIAMOND_SWORD.id);
        let mut bytes = vec![1];
        bytes.extend(var_ints(&[sword, 1, 0, 0]));
        let hash = OptionalItemStackHash::read(&mut bytes.as_slice()).unwrap();

        let mut stack = read_creative_stack(&redundant_patch_sword())
            .unwrap()
            .to_stack();
        for ids in [ContentIds::Real, ContentIds::Display] {
            assert!(hash.hash_equals(&stack, ids));
        }
        // A patch that kept the redundant removal would not match.
        stack.patch.push((DataComponent::CustomName, None));
        assert!(!hash.hash_equals(&stack, ContentIds::Real));
    }

    #[test]
    fn a_later_template_entry_replaces_an_earlier_one() {
        use crate::codec::data_component::deserialize;
        use pumpkin_data::data_component_impl::{BundleContentsImpl, DamageImpl};
        let damage = i32::from(DataComponent::Damage.to_id());
        let sword = i32::from(Item::DIAMOND_SWORD.id);
        // One template: two `damage` values, then `damage` removed; a second template: two
        // `damage` values.
        let bytes = [
            var_ints(&[2]),
            var_ints(&[sword, 1, 2, 1, damage, 5, damage, 7, damage]),
            var_ints(&[sword, 1, 2, 0, damage, 5, damage, 7]),
        ]
        .concat();
        let bundle = deserialize(DataComponent::BundleContents, &mut bytes.as_slice()).unwrap();
        let bundle = bundle
            .as_any()
            .downcast_ref::<BundleContentsImpl>()
            .unwrap();
        let [removed, replaced] = bundle.items.as_slice() else {
            panic!("two templates expected");
        };
        assert_eq!(removed.patch.len(), 1);
        assert!(matches!(removed.patch[0], (DataComponent::Damage, None)));
        assert_eq!(replaced.patch.len(), 1);
        assert_eq!(
            replaced
                .get_data_component::<DamageImpl>()
                .map(|d| d.damage),
            Some(7)
        );
    }

    /// `ItemContainerContents.STREAM_CODEC` is a list of optional templates, one per slot up to
    /// the last filled one.
    #[test]
    fn container_writes_one_entry_per_slot() {
        use crate::codec::data_component::serialize;
        use pumpkin_data::data_component_impl::ContainerImpl;
        let container = ContainerImpl {
            items: vec![(2, ItemStack::new(3, &Item::DIAMOND))],
        };
        let mut bytes = Vec::new();
        serialize(
            DataComponent::Container,
            &container,
            &mut bytes,
            pumpkin_data::dynamic::ContentIds::Display,
        )
        .unwrap();
        let diamond = i32::from(Item::DIAMOND.id);
        // Three slots: two empty, then the template with its item, count and empty patch.
        let expected = [var_ints(&[3]), vec![0, 0, 1], var_ints(&[diamond, 3, 0, 0])].concat();
        assert_eq!(bytes, expected);
        let decoded = crate::codec::data_component::deserialize(
            DataComponent::Container,
            &mut bytes.as_slice(),
        )
        .unwrap();
        let decoded = decoded.as_any().downcast_ref::<ContainerImpl>().unwrap();
        assert_eq!(decoded.items.len(), 1);
        assert_eq!(decoded.items[0].0, 2);
    }

    /// `ItemContainerContents.fromSlots` keeps the last entry for a slot, on the wire and in the
    /// hash.
    #[test]
    fn the_last_container_entry_for_a_slot_wins() {
        use crate::codec::data_component::{deserialize, serialize};
        use pumpkin_data::data_component_impl::ContainerImpl;
        let container = ContainerImpl {
            items: vec![
                (1, ItemStack::new(1, &Item::STICK)),
                (1, ItemStack::new(2, &Item::DIAMOND)),
            ],
        };
        let mut bytes = Vec::new();
        serialize(
            DataComponent::Container,
            &container,
            &mut bytes,
            ContentIds::Display,
        )
        .unwrap();
        let decoded = deserialize(DataComponent::Container, &mut bytes.as_slice()).unwrap();
        let decoded = decoded.as_any().downcast_ref::<ContainerImpl>().unwrap();
        assert_eq!(decoded.items.len(), 1);
        assert_eq!(decoded.items[0].1.item, &Item::DIAMOND);
        let last = ContainerImpl {
            items: vec![(1, ItemStack::new(2, &Item::DIAMOND))],
        };
        assert_eq!(container.get_hash(), last.get_hash());
    }

    /// `ChargedProjectiles.STREAM_CODEC` is a list of `ItemStackTemplate.STREAM_CODEC` values.
    #[test]
    fn charged_projectiles_write_their_templates() {
        use crate::codec::data_component::{deserialize, serialize};
        use pumpkin_data::data_component_impl::ChargedProjectilesImpl;
        let projectiles = ChargedProjectilesImpl {
            projectiles: vec![ItemStack::new(1, &Item::ARROW)],
        };
        let mut bytes = Vec::new();
        serialize(
            DataComponent::ChargedProjectiles,
            &projectiles,
            &mut bytes,
            pumpkin_data::dynamic::ContentIds::Display,
        )
        .unwrap();
        let expected = var_ints(&[1, i32::from(Item::ARROW.id), 1, 0, 0]);
        assert_eq!(bytes, expected);
        let decoded =
            deserialize(DataComponent::ChargedProjectiles, &mut bytes.as_slice()).unwrap();
        let decoded = decoded
            .as_any()
            .downcast_ref::<ChargedProjectilesImpl>()
            .unwrap();
        assert_eq!(decoded.projectiles[0].item, &Item::ARROW);
    }

    /// Saved crossbows whose charged projectile is a crossbow, `levels` deep.
    fn saved_crossbow_chain(levels: usize) -> pumpkin_nbt::compound::NbtCompound {
        use pumpkin_nbt::compound::NbtCompound;
        let mut stack = NbtCompound::new();
        stack.put_string("id", "minecraft:crossbow".to_owned());
        for _ in 1..levels {
            let mut components = NbtCompound::new();
            components.put_list(
                "minecraft:charged_projectiles",
                vec![pumpkin_nbt::tag::NbtTag::Compound(stack)],
            );
            let mut outer = NbtCompound::new();
            outer.put_string("id", "minecraft:crossbow".to_owned());
            outer.put_compound("components", components);
            stack = outer;
        }
        stack
    }

    /// A saved crossbow loads with the levels within the nesting limit. The client gets these,
    /// and its hash of them matches the hash of the loaded stack.
    #[test]
    fn charged_projectiles_count_in_the_nesting_limit() {
        use crate::codec::data_component::{deserialize, serialize};
        use pumpkin_data::data_component_impl::ChargedProjectilesImpl;
        use pumpkin_data::item_stack::nesting::MAX_ITEM_NESTING;
        let crossbow =
            ItemStack::read_item_stack(&saved_crossbow_chain(MAX_ITEM_NESTING as usize + 8))
                .unwrap();
        let charged = crossbow
            .get_data_component::<ChargedProjectilesImpl>()
            .unwrap();
        let mut bytes = Vec::new();
        serialize(
            DataComponent::ChargedProjectiles,
            charged,
            &mut bytes,
            ContentIds::Display,
        )
        .unwrap();
        let decoded = deserialize(DataComponent::ChargedProjectiles, &mut bytes.as_slice())
            .expect("the levels within the limit decode");
        assert_eq!(decoded.get_hash(), charged.get_hash());
    }

    /// A var int id above the id type is an error, not a truncated id of another entry.
    #[test]
    fn out_of_range_ids_fail_to_decode() {
        let unbreakable = i32::from(DataComponent::Unbreakable.to_id());
        let sword = i32::from(Item::DIAMOND_SWORD.id);
        // A non-length-prefixed stack with the component id `unbreakable + 256`.
        let bytes = var_ints(&[1, sword, 1, 0, unbreakable + 256]);
        assert!(ItemStackSerializer::read(&mut bytes.as_slice()).is_err());
        // A bundle template with the item id `diamond + 65536`.
        let bytes = var_ints(&[1, i32::from(Item::DIAMOND.id) + 65_536, 1, 0, 0]);
        assert!(
            crate::codec::data_component::deserialize(
                DataComponent::BundleContents,
                &mut bytes.as_slice()
            )
            .is_err()
        );
    }

    /// The ids of a holder set and of an effect fail the same way.
    #[test]
    fn out_of_range_set_and_effect_ids_fail_to_decode() {
        use crate::codec::data_component::deserialize;
        // `repairable` with one item id, `stick + 65536`.
        let bytes = var_ints(&[2, i32::from(Item::STICK.id) + 65_536]);
        assert!(deserialize(DataComponent::Repairable, &mut bytes.as_slice()).is_err());
        // `potion_contents` with no potion, no color and the effect id `speed + 65536`.
        let speed = i32::from(pumpkin_data::effect::StatusEffect::SPEED.id);
        let bytes = [var_ints(&[0, 0, 1, speed + 65_536]), vec![0; 8]].concat();
        assert!(deserialize(DataComponent::PotionContents, &mut bytes.as_slice()).is_err());
    }

    /// `ItemStack.OPTIONAL_STREAM_CODEC` returns `EMPTY` for a count of 0 or less and reads
    /// nothing after the count.
    #[test]
    fn a_negative_count_reads_as_an_empty_stack() {
        let rest = [0xff; 6];
        let bytes = [var_ints(&[-1]), rest.to_vec()].concat();
        let mut read = bytes.as_slice();
        assert!(ItemStackSerializer::read(&mut read).unwrap().0.is_empty());
        assert_eq!(read, rest);
        let mut read = bytes.as_slice();
        let stack = ItemStackSerializer::read_length_prefixed_optional(&mut read).unwrap();
        assert!(stack.0.is_empty());
        assert_eq!(read, rest);
    }

    /// `HashedPatchMap.STREAM_CODEC` reads the added hashes into a map and the removed types
    /// into a set, so a repeated entry counts once.
    #[test]
    fn repeated_click_hash_entries_count_once() {
        let damage = i32::from(DataComponent::Damage.to_id());
        let sword = i32::from(Item::DIAMOND_SWORD.id);
        let stack = ItemStack::new_with_component(
            1,
            &Item::DIAMOND_SWORD,
            vec![(DataComponent::Damage, None)],
        );
        // Item, count, no added hash, then `damage` removed twice.
        let bytes = [vec![1], var_ints(&[sword, 1, 0, 2, damage, damage])].concat();
        let hash = OptionalItemStackHash::read(&mut bytes.as_slice()).unwrap();
        assert!(hash.hash_equals(&stack, ContentIds::Display));
    }

    /// The last added hash of a repeated component type is the one that counts.
    #[test]
    fn a_repeated_added_click_hash_keeps_the_last_value() {
        let damage = DataComponent::Damage;
        let sword = i32::from(Item::DIAMOND_SWORD.id);
        let value = pumpkin_data::data_component_impl::DamageImpl { damage: 5 };
        let hash = value.get_hash();
        let stack = ItemStack::new_with_component(
            1,
            &Item::DIAMOND_SWORD,
            vec![(damage, Some(value.to_dyn()))],
        );
        let damage = i32::from(damage.to_id());
        let entry = |value: i32| [var_ints(&[damage]), value.to_be_bytes().to_vec()].concat();
        let bytes = |first: i32, last: i32| {
            [
                vec![1],
                var_ints(&[sword, 1, 2]),
                entry(first),
                entry(last),
                var_ints(&[0]),
            ]
            .concat()
        };
        let read = |bytes: Vec<u8>| OptionalItemStackHash::read(&mut bytes.as_slice()).unwrap();
        assert!(read(bytes(hash ^ 1, hash)).hash_equals(&stack, ContentIds::Display));
        assert!(!read(bytes(hash, hash ^ 1)).hash_equals(&stack, ContentIds::Display));
    }

    /// A block predicate decodes with its ids in a list. `ExtraCodecs.compactListCodec` hashes
    /// a list of one predicate and a list of one id as the element, so the hash survives the
    /// round trip through the wire.
    #[test]
    fn a_predicate_list_of_one_keeps_its_hash_on_the_wire() {
        use crate::codec::data_component::{deserialize, serialize};
        use pumpkin_data::data_component_impl::CanPlaceOnImpl;
        use pumpkin_nbt::compound::NbtCompound;
        let mut block = NbtCompound::new();
        block.put_string("blocks", "minecraft:stone".to_owned());
        let sent = CanPlaceOnImpl::read_data(&NbtTag::Compound(block)).unwrap();
        let mut bytes = Vec::new();
        serialize(
            DataComponent::CanPlaceOn,
            &sent,
            &mut bytes,
            ContentIds::Display,
        )
        .unwrap();
        let received = deserialize(DataComponent::CanPlaceOn, &mut bytes.as_slice()).unwrap();
        assert_eq!(received.get_hash(), sent.get_hash());
    }

    /// `MobEffectInstance.Details.STREAM_CODEC` writes each hidden effect after an optional
    /// flag, and `TeleportRandomlyConsumeEffect.STREAM_CODEC` writes the diameter and the
    /// `directional_particles` flag.
    #[test]
    fn hidden_effects_and_teleport_flags_reach_the_wire() {
        use crate::codec::data_component::{deserialize, serialize};
        use pumpkin_data::data_component_impl::{
            ConsumableImpl, ConsumeAnimation, ConsumeEffect, PotionContentsImpl,
            StatusEffectInstance,
        };
        use pumpkin_data::effect::StatusEffect;
        let details = |amplifier, duration, hidden_effect| StatusEffectInstance {
            effect_id: std::borrow::Cow::Borrowed("minecraft:speed"),
            amplifier,
            duration,
            ambient: false,
            show_particles: true,
            show_icon: true,
            hidden_effect,
        };
        let potion = PotionContentsImpl {
            potion_id: None,
            custom_color: None,
            custom_effects: vec![details(1, 200, Some(Box::new(details(0, 1000, None))))],
            custom_name: None,
        };
        let mut bytes = Vec::new();
        let ids = pumpkin_data::dynamic::ContentIds::Display;
        serialize(DataComponent::PotionContents, &potion, &mut bytes, ids).unwrap();
        let speed = i32::from(StatusEffect::SPEED.id);
        // No potion, no color, one effect: id, then amplifier, duration and three flags per
        // level, each followed by the hidden effect flag; then no custom name.
        let expected = [
            vec![0, 0],
            var_ints(&[1, speed, 1, 200]),
            vec![0, 1, 1, 1],
            var_ints(&[0, 1000]),
            vec![0, 1, 1, 0],
            vec![0],
        ]
        .concat();
        assert_eq!(bytes, expected);
        let decoded = deserialize(DataComponent::PotionContents, &mut bytes.as_slice()).unwrap();
        let decoded = decoded
            .as_any()
            .downcast_ref::<PotionContentsImpl>()
            .unwrap();
        assert_eq!(decoded.custom_effects, potion.custom_effects);

        let consumable = ConsumableImpl {
            consume_seconds: 1.6,
            animation: ConsumeAnimation::Eat,
            sound_event: Some(pumpkin_data::data_component_impl::IdOr::Id(
                pumpkin_data::sound::Sound::EntityGenericEat,
            )),
            consume_particles: true,
            effects: std::borrow::Cow::Owned(vec![ConsumeEffect::TeleportRandomly {
                diameter: 8.0,
                directional_particles: false,
            }]),
        };
        let mut bytes = Vec::new();
        serialize(DataComponent::Consumable, &consumable, &mut bytes, ids).unwrap();
        let tail = [var_ints(&[1, 3]), 8.0f32.to_be_bytes().to_vec(), vec![0]].concat();
        assert!(bytes.ends_with(&tail));
        let decoded = deserialize(DataComponent::Consumable, &mut bytes.as_slice()).unwrap();
        let decoded = decoded.as_any().downcast_ref::<ConsumableImpl>().unwrap();
        assert_eq!(decoded.effects, consumable.effects);
    }

    /// The versions whose item stack encoding carries a component patch.
    const COMPONENT_VERSIONS: [JavaMinecraftVersion; 6] = [
        JavaMinecraftVersion::V_1_20_5,
        JavaMinecraftVersion::V_1_21_4,
        JavaMinecraftVersion::V_1_21_5,
        JavaMinecraftVersion::V_26_1,
        JavaMinecraftVersion::V_26_3,
        JavaMinecraftVersion::V_26_4,
    ];

    fn component_body(id: DataComponent, value: &dyn DataComponentImpl) -> Vec<u8> {
        let mut bytes = Vec::new();
        serialize(id, value, &mut bytes, ContentIds::Display).unwrap();
        bytes
    }

    fn write_patch(bytes: &mut Vec<u8>, added: &[(i32, Vec<u8>)], removed: &[i32], prefixed: bool) {
        bytes.put_var_int(&VarInt(added.len() as i32)).unwrap();
        bytes.put_var_int(&VarInt(removed.len() as i32)).unwrap();
        for (id, body) in added {
            bytes.put_var_int(&VarInt(*id)).unwrap();
            if prefixed {
                bytes.put_var_int(&VarInt(body.len() as i32)).unwrap();
            }
            bytes.write_slice(body).unwrap();
        }
        for id in removed {
            bytes.put_var_int(&VarInt(*id)).unwrap();
        }
    }

    /// Builds the 1.20.5+ encoding from raw wire values, so a test can use counts
    /// and ids the writer would never produce.
    fn stack_bytes(count: i32, item_id: u16, added: &[(i32, Vec<u8>)], removed: &[i32]) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.put_var_int(&VarInt(count)).unwrap();
        bytes.put_var_int(&VarInt::from(item_id)).unwrap();
        write_patch(&mut bytes, added, removed, false);
        bytes
    }

    /// The 1.21.5+ shape, where every added component carries its own length.
    fn length_prefixed_stack_bytes(
        count: i32,
        item_id: u16,
        added: &[(i32, Vec<u8>)],
        removed: &[i32],
    ) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.put_var_int(&VarInt(count)).unwrap();
        bytes.put_var_int(&VarInt::from(item_id)).unwrap();
        write_patch(&mut bytes, added, removed, true);
        bytes
    }

    /// The 26.1+ template shape, which leads with the item id instead of the count.
    fn template_bytes(
        item_id: u16,
        count: i32,
        added: &[(i32, Vec<u8>)],
        removed: &[i32],
    ) -> Vec<u8> {
        let mut bytes = Vec::new();
        bytes.put_var_int(&VarInt::from(item_id)).unwrap();
        bytes.put_var_int(&VarInt(count)).unwrap();
        write_patch(&mut bytes, added, removed, false);
        bytes
    }

    fn sword_with_ten_components() -> ItemStack {
        ItemStack::new_with_component(
            7,
            &Item::DIAMOND_SWORD,
            vec![
                (
                    DataComponent::MaxStackSize,
                    Some(MaxStackSizeImpl { size: 16 }.to_dyn()),
                ),
                (
                    DataComponent::Damage,
                    Some(DamageImpl { damage: 42 }.to_dyn()),
                ),
                (
                    DataComponent::RepairCost,
                    Some(RepairCostImpl { cost: 3 }.to_dyn()),
                ),
                (DataComponent::Unbreakable, Some(UnbreakableImpl.to_dyn())),
                (
                    DataComponent::ItemModel,
                    Some(
                        ItemModelImpl {
                            id: Cow::Borrowed("minecraft:other"),
                        }
                        .to_dyn(),
                    ),
                ),
                (DataComponent::Lore, None),
                (DataComponent::Rarity, None),
                (DataComponent::Enchantments, None),
                (DataComponent::Tool, None),
                (DataComponent::MaxDamage, None),
            ],
        )
    }

    #[test]
    fn a_patch_round_trips_through_every_item_stack_encoding() {
        let serializer = ItemStackSerializer::from(sword_with_ten_components());

        for version in COMPONENT_VERSIONS {
            let mut written = Vec::new();
            serializer
                .write_with_version(&mut written, &version.into())
                .unwrap();
            let mut rest = written.as_slice();
            let back = ItemStackSerializer::read_with_version(&mut rest, &version).unwrap();
            assert!(rest.is_empty(), "{version}");
            assert_eq!(back.0.patch.len(), 10, "{version}");
            assert_eq!(back.0.item_count, 7, "{version}");
            let mut rewritten = Vec::new();
            back.write_with_version(&mut rewritten, &version.into())
                .unwrap();
            assert_eq!(rewritten, written, "{version}");

            let mut written = Vec::new();
            serializer
                .write_untrusted_with_version(&mut written, &version.into())
                .unwrap();
            let mut rest = written.as_slice();
            let back =
                ItemStackSerializer::read_untrusted_with_version(&mut rest, &version).unwrap();
            assert!(rest.is_empty(), "{version}");
            assert_eq!(back.0.patch.len(), 10, "{version}");
            let mut rewritten = Vec::new();
            back.write_untrusted_with_version(&mut rewritten, &version.into())
                .unwrap();
            assert_eq!(rewritten, written, "{version}");

            let mut written = Vec::new();
            serializer
                .write_template_with_version(&mut written, &version.into())
                .unwrap();
            let mut rest = written.as_slice();
            let back =
                ItemStackSerializer::read_template_with_version(&mut rest, &version).unwrap();
            assert!(rest.is_empty(), "{version}");
            assert_eq!(back.0.patch.len(), 10, "{version}");
            let mut rewritten = Vec::new();
            back.write_template_with_version(&mut rewritten, &version.into())
                .unwrap();
            assert_eq!(rewritten, written, "{version}");
        }
    }

    /// The lowest byte value the component enum does not use. It moves as the
    /// generated enum grows, so no test may spell it out.
    fn unknown_component_id() -> i32 {
        let id = (0..=255u8)
            .find(|id| DataComponent::try_from_id(*id).is_none())
            .expect("the component enum cannot cover every byte");
        i32::from(id)
    }

    fn assert_component_id_is_rejected(wire_id: i32) {
        let body = component_body(
            DataComponent::MaxStackSize,
            MaxStackSizeImpl { size: 64 }.to_dyn().as_ref(),
        );

        let bytes = stack_bytes(1, Item::DIAMOND_SWORD.id, &[(wire_id, body.clone())], &[]);
        assert!(
            ItemStackSerializer::read(&mut bytes.as_slice()).is_err(),
            "component id {wire_id} must not decode"
        );

        let bytes = template_bytes(Item::DIAMOND_SWORD.id, 1, &[(wire_id, body)], &[]);
        assert!(
            ItemStackSerializer::read_template0(
                &mut bytes.as_slice(),
                &JavaMinecraftVersion::V_26_4
            )
            .is_err(),
            "component id {wire_id} must not decode as a template"
        );
    }

    #[test]
    fn a_component_id_outside_a_byte_is_rejected() {
        let body = component_body(
            DataComponent::MaxStackSize,
            MaxStackSizeImpl { size: 64 }.to_dyn().as_ref(),
        );

        // 1 is MaxStackSize, which is what 257 becomes once truncated to a byte
        let sane = stack_bytes(1, Item::DIAMOND_SWORD.id, &[(1, body)], &[]);
        let stack = ItemStackSerializer::read(&mut sane.as_slice())
            .unwrap()
            .to_stack();
        assert_eq!(stack.patch.len(), 1);
        assert_eq!(stack.patch[0].0, DataComponent::MaxStackSize);

        for wire_id in [-1, 256, 257, 100_000] {
            assert_component_id_is_rejected(wire_id);
        }
    }

    #[test]
    fn a_component_id_that_no_component_uses_is_rejected() {
        assert_component_id_is_rejected(unknown_component_id());
    }

    #[test]
    fn an_item_count_that_does_not_fit_a_byte_is_rejected() {
        // Vanilla `ItemStack.OPTIONAL_STREAM_CODEC` reads any count <= 0 as the empty stack.
        let bytes = stack_bytes(-1, Item::DIAMOND_SWORD.id, &[], &[]);
        assert!(
            ItemStackSerializer::read(&mut bytes.as_slice())
                .unwrap()
                .to_stack()
                .is_empty()
        );

        for count in [256, 257, 100_000] {
            let bytes = stack_bytes(count, Item::DIAMOND_SWORD.id, &[], &[]);
            assert!(
                ItemStackSerializer::read(&mut bytes.as_slice()).is_err(),
                "item count {count} must not decode"
            );
        }

        let bytes = stack_bytes(255, Item::DIAMOND_SWORD.id, &[], &[]);
        let stack = ItemStackSerializer::read(&mut bytes.as_slice())
            .unwrap()
            .to_stack();
        assert_eq!(stack.item_count, 255);
    }

    #[test]
    fn a_patch_naming_a_component_twice_keeps_the_last_entry() {
        let damage = i32::from(DataComponent::Damage.to_id());
        let first = component_body(
            DataComponent::Damage,
            DamageImpl { damage: 42 }.to_dyn().as_ref(),
        );
        let last = component_body(
            DataComponent::Damage,
            DamageImpl { damage: 7 }.to_dyn().as_ref(),
        );
        let sword = Item::DIAMOND_SWORD.id;
        let added = [(damage, first), (damage, last.clone())];

        let assert_last_wins = |stack: &ItemStack| {
            assert_eq!(stack.patch.len(), 1);
            assert_eq!(
                stack
                    .get_data_component::<DamageImpl>()
                    .map(|damage| damage.damage),
                Some(7)
            );
        };

        let bytes = stack_bytes(1, sword, &added, &[]);
        assert_last_wins(
            &ItemStackSerializer::read(&mut bytes.as_slice())
                .unwrap()
                .to_stack(),
        );

        let bytes = template_bytes(sword, 1, &added, &[]);
        assert_last_wins(
            &ItemStackSerializer::read_template0(
                &mut bytes.as_slice(),
                &JavaMinecraftVersion::V_26_4,
            )
            .unwrap()
            .to_stack(),
        );

        // the creative slot packet decodes through the length prefixed reader
        let bytes = length_prefixed_stack_bytes(1, sword, &added, &[]);
        assert_last_wins(
            &ItemStackSerializer::read_length_prefixed_optional(&mut bytes.as_slice())
                .unwrap()
                .to_stack(),
        );

        // an id named in both lists ends up as the removal, which comes last
        let bytes = stack_bytes(1, sword, &[(damage, last)], &[damage]);
        let stack = ItemStackSerializer::read(&mut bytes.as_slice())
            .unwrap()
            .to_stack();
        assert_eq!(stack.patch.len(), 1);
        assert!(stack.patch[0].1.is_none());
    }

    #[test]
    fn a_patch_above_the_component_count_limit_is_refused_instead_of_wrapping() {
        let oversized: Vec<_> = (0..300)
            .map(|_| {
                (
                    DataComponent::Damage,
                    Some(DamageImpl { damage: 1 }.to_dyn()),
                )
            })
            .collect();
        // The constructor cleans a patch to one entry per type, so set the field directly.
        let mut stack = ItemStack::new(1, &Item::DIAMOND_SWORD);
        stack.patch = oversized;
        let serializer = ItemStackSerializer::from(stack);

        for version in COMPONENT_VERSIONS {
            let mut bytes = Vec::new();
            assert!(
                serializer
                    .write_with_version(&mut bytes, &version.into())
                    .is_err(),
                "{version}"
            );

            let mut bytes = Vec::new();
            assert!(
                serializer
                    .write_untrusted_with_version(&mut bytes, &version.into())
                    .is_err(),
                "{version}"
            );

            let mut bytes = Vec::new();
            assert!(
                serializer
                    .write_template_with_version(&mut bytes, &version.into())
                    .is_err(),
                "{version}"
            );
        }
    }

    #[test]
    fn a_hash_entry_stands_in_for_at_most_one_patch_entry() {
        let damage = DamageImpl { damage: 1 };
        let damage_id = VarInt::from(DataComponent::Damage.to_id());
        let max_damage_id = VarInt::from(DataComponent::MaxDamage.to_id());

        let hash_of = |added: Vec<(VarInt, i32)>, removed: Vec<VarInt>| {
            OptionalItemStackHash(Some(ItemStackHash {
                item_id: VarInt::from(Item::DIAMOND_SWORD.id),
                count: VarInt(1),
                components: ItemComponentHash {
                    added: added.into_iter().map(|(id, hash)| (id.0, hash)).collect(),
                    removed: removed.into_iter().map(|id| id.0).collect(),
                },
            }))
        };
        let stack_of = |patch| ItemStack::new_with_component(1, &Item::DIAMOND_SWORD, patch);

        let added_twice = stack_of(vec![
            (DataComponent::Damage, Some(damage.clone().to_dyn())),
            (DataComponent::Damage, Some(damage.clone().to_dyn())),
        ]);
        assert!(
            !hash_of(
                vec![
                    (damage_id, damage.get_hash()),
                    (max_damage_id, MaxDamageImpl { max_damage: 9 }.get_hash()),
                ],
                Vec::new(),
            )
            .hash_equals(&added_twice, ContentIds::Display)
        );
        assert!(
            hash_of(
                vec![
                    (damage_id, damage.get_hash()),
                    (damage_id, damage.get_hash())
                ],
                Vec::new(),
            )
            .hash_equals(&added_twice, ContentIds::Display)
        );

        let removed_twice = stack_of(vec![
            (DataComponent::Damage, None),
            (DataComponent::Damage, None),
        ]);
        assert!(
            !hash_of(Vec::new(), vec![damage_id, max_damage_id])
                .hash_equals(&removed_twice, ContentIds::Display)
        );
        assert!(
            hash_of(Vec::new(), vec![damage_id, damage_id])
                .hash_equals(&removed_twice, ContentIds::Display)
        );
    }

    #[test]
    fn a_hash_naming_another_component_does_not_match() {
        let component = DamageImpl { damage: 1 };
        let stack = ItemStack::new_with_component(
            1,
            &Item::DIAMOND_SWORD,
            vec![(DataComponent::Damage, Some(component.clone().to_dyn()))],
        );

        let hash = OptionalItemStackHash(Some(ItemStackHash {
            item_id: VarInt::from(Item::DIAMOND_SWORD.id),
            count: VarInt(1),
            components: ItemComponentHash {
                added: BTreeMap::from([(
                    i32::from(DataComponent::MaxDamage.to_id()),
                    component.get_hash(),
                )]),
                removed: BTreeSet::new(),
            },
        }));

        assert!(!hash.hash_equals(&stack, ContentIds::Display));
    }

    #[test]
    fn a_patch_longer_than_a_byte_matches_the_hash_of_its_distinct_components() {
        let component = DamageImpl { damage: 1 };
        let patch: Vec<_> = (0..257)
            .map(|_| (DataComponent::Damage, Some(component.clone().to_dyn())))
            .collect();
        let stack = ItemStack::new_with_component(1, &Item::DIAMOND_SWORD, patch);

        let hash = OptionalItemStackHash(Some(ItemStackHash {
            item_id: VarInt::from(Item::DIAMOND_SWORD.id),
            count: VarInt(1),
            components: ItemComponentHash {
                added: BTreeMap::from([(
                    i32::from(DataComponent::Damage.to_id()),
                    component.get_hash(),
                )]),
                removed: BTreeSet::new(),
            },
        }));

        // The client decodes the patch into a map, so the 257 entries reach it as one.
        assert!(hash.hash_equals(&stack, ContentIds::Display));
    }

    // The writer bounds the number of entries, not their distinctness.
    #[test]
    fn a_patch_at_the_component_count_limit_still_writes() {
        let at_limit: Vec<_> = (0..MAX_COMPONENTS)
            .map(|_| {
                (
                    DataComponent::Damage,
                    Some(DamageImpl { damage: 1 }.to_dyn()),
                )
            })
            .collect();
        let serializer = ItemStackSerializer::from(ItemStack::new_with_component(
            1,
            &Item::DIAMOND_SWORD,
            at_limit,
        ));

        let mut bytes = Vec::new();
        serializer
            .write_with_version(&mut bytes, &JavaMinecraftVersion::V_26_4.into())
            .unwrap();

        let stack = ItemStackSerializer::read(&mut bytes.as_slice())
            .unwrap()
            .to_stack();
        assert_eq!(stack.patch.len(), 1);
    }
}
