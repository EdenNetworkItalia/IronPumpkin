//! The in-memory representation of individual NBT tags.

use compound::NbtCompound;
use deserializer::NbtReadHelper;
use serializer::NbtWriteHelper;
use uuid::Uuid;

use crate::{
    BYTE_ARRAY_ID, BYTE_ID, COMPOUND_ID, DOUBLE_ID, END_ID, Error, FLOAT_ID, INT_ARRAY_ID, INT_ID,
    LIST_ID, LONG_ARRAY_ID, LONG_ID, SHORT_ID, STRING_ID, compound, deserializer, serializer,
};

/// Tests a partial compound match using vanilla's unordered list comparison.
#[must_use]
pub fn compare_compound(pattern: &NbtCompound, target: &NbtCompound) -> bool {
    pattern.child_tags.iter().all(|(key, expected)| {
        target
            .get(key)
            .is_some_and(|actual| compare_nbt(expected, actual))
    })
}

/// Recursively compares whether `target` satisfies the `pattern`.
#[must_use]
pub fn compare_nbt(pattern: &NbtTag, target: &NbtTag) -> bool {
    match (pattern, target) {
        (NbtTag::Compound(expected), NbtTag::Compound(actual)) => {
            compare_compound(expected, actual)
        }
        (NbtTag::List(expected), NbtTag::List(actual)) => {
            expected.is_empty() == actual.is_empty()
                && expected.len() <= actual.len()
                && expected
                    .iter()
                    .all(|entry| actual.iter().any(|value| compare_nbt(entry, value)))
        }
        _ => pattern == target,
    }
}

/// A value represented by one of the tag types defined by the NBT format.
#[derive(Clone, Debug, PartialEq)]
#[repr(u8)]
pub enum NbtTag {
    /// Marks the end of a compound.
    End = END_ID,
    /// An 8-bit signed integer.
    Byte(i8) = BYTE_ID,
    /// A 16-bit signed integer.
    Short(i16) = SHORT_ID,
    /// A 32-bit signed integer.
    Int(i32) = INT_ID,
    /// A 64-bit signed integer.
    Long(i64) = LONG_ID,
    /// A 32-bit floating-point number.
    Float(f32) = FLOAT_ID,
    /// A 64-bit floating-point number.
    Double(f64) = DOUBLE_ID,
    /// An array of 8-bit signed integers.
    ByteArray(Box<[i8]>) = BYTE_ARRAY_ID,
    /// A string.
    String(Box<str>) = STRING_ID,
    /// A sequence of tags.
    List(Vec<Self>) = LIST_ID,
    /// A map of named tags.
    Compound(NbtCompound) = COMPOUND_ID,
    /// An array of 32-bit signed integers.
    IntArray(Vec<i32>) = INT_ARRAY_ID,
    /// An array of 64-bit signed integers.
    LongArray(Vec<i64>) = LONG_ARRAY_ID,
}

impl NbtTag {
    /// Returns the numeric id associated with the data type.
    #[must_use]
    pub const fn get_type_id(&self) -> u8 {
        // SAFETY: Since Self is repr(u8), it is guaranteed to hold the discriminant in the first byte
        // See https://doc.rust-lang.org/reference/items/enumerations.html#pointer-casting
        unsafe { *std::ptr::from_ref::<Self>(self).cast::<u8>() }
    }

    /// Serializes the tag's type ID followed by its payload.
    pub fn serialize<W: NbtWriteHelper>(self, w: &mut W) -> serializer::Result<()> {
        w.write_u8(self.get_type_id())?;
        self.serialize_data(w)?;
        Ok(())
    }

    /// Gets the element type of [`NbtTag::List`] the provided `Vec`
    /// represents. If any elements in the `Vec` are found to be of
    /// different types, this returns [`COMPOUND_ID`].
    #[must_use]
    fn get_list_element_type_id(list: &[Self]) -> u8 {
        let mut element_id = END_ID;

        for tag in list {
            let id = tag.get_type_id();
            if element_id == END_ID {
                element_id = id;
            } else if element_id != id {
                return COMPOUND_ID;
            }
        }

        element_id
    }

    /// Tries to unwrap (flatten) a wrapped `NbtTag`. If there is a wrapped tag, it is returned.
    /// If no unwrap is possible, this returns the given tag.
    fn flatten(tag: Self) -> Self {
        if let Self::Compound(mut compound) = tag {
            // Try to get the wrapped tag, stored by "".
            if Self::is_wrapper_compound(&compound) {
                compound
                    .child_tags
                    .remove("")
                    .unwrap_or(Self::Compound(compound))
            } else {
                Self::Compound(compound)
            }
        } else {
            tag
        }
    }

    /// Returns whether an [`NbtCompound`] is a wrapper compound.
    ///
    /// A *wrapper compound* is a compound that stores exactly one
    /// key-value pair, an empty string key (`""`) and an `NbtTag`.
    fn is_wrapper_compound(compound: &NbtCompound) -> bool {
        compound.child_tags.len() == 1 && compound.child_tags.contains_key("")
    }

    /// Wraps the provided tag if needed with the provided element type of list
    /// the wrapped tag, if any, would be added to.
    fn wrap_tag_if_needed(element_type: u8, tag: Self) -> Self {
        if element_type == COMPOUND_ID {
            if let Self::Compound(compound) = &tag
                && !Self::is_wrapper_compound(compound)
            {
                tag
            } else {
                Self::wrap_tag(tag)
            }
        } else {
            tag
        }
    }

    fn wrap_tag(tag: Self) -> Self {
        let mut compound = NbtCompound::new();
        compound.put("", tag);
        Self::Compound(compound)
    }

    /// Serializes the tag payload without writing its type ID.
    pub fn serialize_data<W: NbtWriteHelper>(self, w: &mut W) -> serializer::Result<()> {
        // A nested list or compound writes through this function once per level, so the other
        // tags write in a frame of their own.
        match self {
            Self::List(list) => Self::serialize_list(list, w),
            Self::Compound(compound) => compound.serialize_content(w),
            leaf => leaf.serialize_leaf(w),
        }
    }

    /// Serializes the payload of a list.
    fn serialize_list<W: NbtWriteHelper>(list: Vec<Self>, w: &mut W) -> serializer::Result<()> {
        let len = list.len();
        if len > i32::MAX as usize {
            return Err(Error::LargeLength(len));
        }

        let list_element_id = Self::get_list_element_type_id(&list);

        w.write_u8(list_element_id)?;
        w.write_i32(len as i32)?;
        for nbt_tag in list {
            // Since tags in the same list tag must have the same type,
            // we need to handle those of different tag types by
            // wrapping them in `NbtCompound`s if needed.
            Self::wrap_tag_if_needed(list_element_id, nbt_tag).serialize_data(w)?;
        }
        Ok(())
    }

    /// Serializes the payload of a tag that holds no other tags.
    #[inline(never)]
    fn serialize_leaf<W: NbtWriteHelper>(self, w: &mut W) -> serializer::Result<()> {
        match self {
            Self::End => {}
            Self::Byte(byte) => w.write_i8(byte)?,
            Self::Short(short) => w.write_i16(short)?,
            Self::Int(int) => w.write_i32(int)?,
            Self::Long(long) => w.write_i64(long)?,
            Self::Float(float) => w.write_f32(float)?,
            Self::Double(double) => w.write_f64(double)?,
            Self::ByteArray(byte_array) => {
                let len = byte_array.len();
                if len > i32::MAX as usize {
                    return Err(Error::LargeLength(len));
                }

                w.write_i32(len as i32)?;
                // SAFETY: `i8` and `u8` have identical layouts, and the slice is only read.
                let bytes = unsafe {
                    std::slice::from_raw_parts(byte_array.as_ptr().cast::<u8>(), byte_array.len())
                };
                w.write_slice(bytes)?;
            }
            Self::String(string) => {
                w.write_string(&string)?;
            }
            Self::IntArray(int_array) => {
                let len = int_array.len();
                if len > i32::MAX as usize {
                    return Err(Error::LargeLength(len));
                }

                w.write_i32(len as i32)?;
                for int in int_array {
                    w.write_i32(int)?;
                }
            }
            Self::LongArray(long_array) => {
                let len = long_array.len();
                if len > i32::MAX as usize {
                    return Err(Error::LargeLength(len));
                }

                w.write_i32(len as i32)?;
                for long in long_array {
                    w.write_i64(long)?;
                }
            }
            nested @ (Self::List(_) | Self::Compound(_)) => nested.serialize_data(w)?,
        }
        Ok(())
    }

    /// The most lists and compounds inside each other in this tag, itself included.
    #[must_use]
    pub fn nesting_depth(&self) -> usize {
        // A loop, not recursion: the tag may come from an untrusted reader.
        let mut deepest = 0;
        let mut pending = vec![(self, 1)];
        while let Some((tag, depth)) = pending.pop() {
            match tag {
                Self::List(list) => {
                    deepest = deepest.max(depth);
                    pending.extend(list.iter().map(|child| (child, depth + 1)));
                }
                Self::Compound(compound) => {
                    deepest = deepest.max(depth);
                    pending.extend(compound.child_tags.values().map(|child| (child, depth + 1)));
                }
                _ => {}
            }
        }
        deepest
    }

    /// Deserializes a type ID and its following payload.
    pub fn deserialize<'a, R: NbtReadHelper<'a>>(reader: &mut R) -> Result<Self, Error> {
        let tag_id = reader.get_u8()?;
        Self::deserialize_data(reader, tag_id)
    }

    /// Advances a reader past the payload belonging to `tag_id`.
    pub fn skip_data<'a, R: NbtReadHelper<'a>>(reader: &mut R, tag_id: u8) -> Result<(), Error> {
        Self::skip_data_depth(reader, tag_id, 0)
    }

    /// Advances a reader past the payload belonging to `tag_id`. `depth` counts the lists and
    /// compounds around this tag.
    pub fn skip_data_depth<'a, R: NbtReadHelper<'a>>(
        reader: &mut R,
        tag_id: u8,
        depth: usize,
    ) -> Result<(), Error> {
        match tag_id {
            END_ID => Ok(()),
            BYTE_ID => reader.skip_i8(),
            SHORT_ID => reader.skip_i16(),
            INT_ID => reader.skip_i32(),
            LONG_ID => reader.skip_i64(),
            FLOAT_ID => reader.skip_f32(),
            DOUBLE_ID => reader.skip_f64(),
            BYTE_ARRAY_ID => {
                let len = reader.get_i32()?;
                if len < 0 {
                    return Err(Error::NegativeLength(len));
                }
                let len = len as usize;
                if len > reader.max_array_length() {
                    return Err(Error::LargeLength(len));
                }
                reader.skip_bytes(len as i64)
            }
            STRING_ID => reader.skip_string(),
            LIST_ID => {
                if depth >= crate::MAX_NBT_DEPTH {
                    return Err(Error::MaxDepthExceeded);
                }
                let tag_type_id = reader.get_u8()?;
                let len = reader.get_i32()?;
                if len < 0 {
                    return Err(Error::NegativeLength(len));
                }
                if tag_type_id == END_ID && len > 0 {
                    return Err(Error::InvalidListTag(tag_type_id));
                }

                let len = len as usize;
                if len > reader.max_array_length() {
                    return Err(Error::LargeLength(len));
                }

                for _ in 0..len {
                    Self::skip_data_depth(reader, tag_type_id, depth + 1)?;
                }

                Ok(())
            }
            COMPOUND_ID => NbtCompound::skip_content_depth(reader, depth),
            INT_ARRAY_ID => {
                let len = reader.get_i32()?;
                if len < 0 {
                    return Err(Error::NegativeLength(len));
                }

                let len = len as usize;
                if len > reader.max_array_length() {
                    return Err(Error::LargeLength(len));
                }

                for _ in 0..len {
                    reader.skip_i32()?;
                }

                Ok(())
            }
            LONG_ARRAY_ID => {
                let len = reader.get_i32()?;
                if len < 0 {
                    return Err(Error::NegativeLength(len));
                }

                let len = len as usize;
                if len > reader.max_array_length() {
                    return Err(Error::LargeLength(len));
                }

                for _ in 0..len {
                    reader.skip_i64()?;
                }

                Ok(())
            }
            _ => Err(Error::UnknownTagId(tag_id)),
        }
    }

    /// Deserializes a payload whose type is identified by `tag_id`.
    pub fn deserialize_data<'a, R: NbtReadHelper<'a>>(
        reader: &mut R,
        tag_id: u8,
    ) -> Result<Self, Error> {
        Self::deserialize_data_depth(reader, tag_id, 0)
    }

    /// Deserializes a payload whose type is identified by `tag_id`. `depth` counts the lists and
    /// compounds around this tag.
    ///
    /// As vanilla's `NbtAccounter`, each list and compound is one level, the root included, and
    /// [`crate::MAX_NBT_DEPTH`] levels read.
    pub fn deserialize_data_depth<'a, R: NbtReadHelper<'a>>(
        reader: &mut R,
        tag_id: u8,
        depth: usize,
    ) -> Result<Self, Error> {
        // A nested list or compound decodes through this function once per level, so the other
        // tags decode in a frame of their own.
        match tag_id {
            LIST_ID => Self::deserialize_list_depth(reader, depth),
            COMPOUND_ID => Ok(Self::Compound(NbtCompound::deserialize_content_depth(
                reader, depth,
            )?)),
            _ => Self::deserialize_leaf(reader, tag_id),
        }
    }

    /// Deserializes the payload of a list at `depth`.
    fn deserialize_list_depth<'a, R: NbtReadHelper<'a>>(
        reader: &mut R,
        depth: usize,
    ) -> Result<Self, Error> {
        if depth >= crate::MAX_NBT_DEPTH {
            return Err(Error::MaxDepthExceeded);
        }
        let tag_type_id = reader.get_u8()?;
        let len = reader.get_i32()?;
        if len < 0 {
            return Err(Error::NegativeLength(len));
        }
        if tag_type_id == END_ID && len > 0 {
            return Err(Error::InvalidListTag(tag_type_id));
        }

        let len = len as usize;
        if len > reader.max_array_length() {
            return Err(Error::LargeLength(len));
        }

        // The elements that are there make the list grow. The length can be false at each of the
        // nested levels.
        let mut list = Vec::with_capacity(len.min(64));
        for _ in 0..len {
            let tag = Self::deserialize_data_depth(reader, tag_type_id, depth + 1)?;
            if tag.get_type_id() != tag_type_id {
                return Err(Error::InvalidListTag(tag.get_type_id()));
            }
            // Try unwrapping the tag.
            list.push(Self::flatten(tag));
        }
        Ok(Self::List(list))
    }

    /// Deserializes the payload of a tag that holds no other tags.
    #[inline(never)]
    fn deserialize_leaf<'a, R: NbtReadHelper<'a>>(
        reader: &mut R,
        tag_id: u8,
    ) -> Result<Self, Error> {
        match tag_id {
            END_ID => Ok(Self::End),
            BYTE_ID => {
                let byte = reader.get_i8()?;
                Ok(Self::Byte(byte))
            }
            SHORT_ID => {
                let short = reader.get_i16()?;
                Ok(Self::Short(short))
            }
            INT_ID => {
                let int = reader.get_i32()?;
                Ok(Self::Int(int))
            }
            LONG_ID => {
                let long = reader.get_i64()?;
                Ok(Self::Long(long))
            }
            // `FloatTag.valueOf` and `DoubleTag.valueOf` load a signed zero as `0.0`.
            FLOAT_ID => {
                let float = reader.get_f32()?;
                Ok(Self::Float(if float == 0.0 { 0.0 } else { float }))
            }
            DOUBLE_ID => {
                let double = reader.get_f64()?;
                Ok(Self::Double(if double == 0.0 { 0.0 } else { double }))
            }
            BYTE_ARRAY_ID => {
                let len = reader.get_i32()?;
                if len < 0 {
                    return Err(Error::NegativeLength(len));
                }

                let len = len as usize;
                if len > reader.max_array_length() {
                    return Err(Error::LargeLength(len));
                }
                Ok(Self::ByteArray(reader.get_byte_array(len)?.into()))
            }
            STRING_ID => Ok(Self::String(reader.get_string()?.into_owned().into())),
            INT_ARRAY_ID => {
                let len = reader.get_i32()?;
                if len < 0 {
                    return Err(Error::NegativeLength(len));
                }

                let len = len as usize;
                if len > reader.max_array_length() {
                    return Err(Error::LargeLength(len));
                }

                Ok(Self::IntArray(reader.get_i32_array(len)?))
            }
            LONG_ARRAY_ID => {
                let len = reader.get_i32()?;
                if len < 0 {
                    return Err(Error::NegativeLength(len));
                }

                let len = len as usize;
                if len > reader.max_array_length() {
                    return Err(Error::LargeLength(len));
                }

                Ok(Self::LongArray(reader.get_i64_array(len)?))
            }
            _ => Err(Error::UnknownTagId(tag_id)),
        }
    }

    /// Returns the contained byte, if this is a byte tag.
    #[must_use]
    pub const fn extract_byte(&self) -> Option<i8> {
        match self {
            Self::Byte(byte) => Some(*byte),
            _ => None,
        }
    }

    /// Returns the contained short, if this is a short tag.
    #[must_use]
    pub const fn extract_short(&self) -> Option<i16> {
        match self {
            Self::Short(short) => Some(*short),
            _ => None,
        }
    }

    /// Returns the contained integer, if this is an integer tag.
    #[must_use]
    pub const fn extract_int(&self) -> Option<i32> {
        match self {
            Self::Int(int) => Some(*int),
            _ => None,
        }
    }

    /// Returns the contained long, if this is a long tag.
    #[must_use]
    pub const fn extract_long(&self) -> Option<i64> {
        match self {
            Self::Long(long) => Some(*long),
            _ => None,
        }
    }

    /// Returns the contained float, if this is a float tag.
    #[must_use]
    pub const fn extract_float(&self) -> Option<f32> {
        match self {
            Self::Float(float) => Some(*float),
            _ => None,
        }
    }

    /// Returns the contained double, if this is a double tag.
    #[must_use]
    pub const fn extract_double(&self) -> Option<f64> {
        match self {
            Self::Double(double) => Some(*double),
            _ => None,
        }
    }

    /// Converts any numeric tag to a byte, `NumericTag.byteValue`.
    #[must_use]
    #[expect(clippy::cast_possible_truncation)]
    pub const fn as_numeric_byte(&self) -> Option<i8> {
        match *self {
            Self::Byte(byte) => Some(byte),
            Self::Short(short) => Some(short as i8),
            Self::Int(int) => Some(int as i8),
            Self::Long(long) => Some(long as i8),
            Self::Float(float) => Some(float.floor() as i8),
            Self::Double(double) => Some(double.floor() as i8),
            _ => None,
        }
    }

    /// Converts any numeric tag to a long, `NumericTag.longValue`.
    #[must_use]
    #[expect(clippy::cast_possible_truncation)]
    pub fn as_numeric_long(&self) -> Option<i64> {
        match *self {
            Self::Byte(byte) => Some(byte.into()),
            Self::Short(short) => Some(short.into()),
            Self::Int(int) => Some(int.into()),
            Self::Long(long) => Some(long),
            Self::Float(float) => Some(float.floor() as i64),
            Self::Double(double) => Some(double.floor() as i64),
            _ => None,
        }
    }

    /// Converts any numeric tag to a double, `NumericTag.doubleValue`.
    #[must_use]
    #[expect(clippy::cast_precision_loss)]
    pub fn as_numeric_double(&self) -> Option<f64> {
        match *self {
            Self::Byte(byte) => Some(byte.into()),
            Self::Short(short) => Some(short.into()),
            Self::Int(int) => Some(int.into()),
            Self::Long(long) => Some(long as f64),
            Self::Float(float) => Some(float.into()),
            Self::Double(double) => Some(double),
            _ => None,
        }
    }

    /// Converts any numeric tag to a short, `NumericTag.shortValue`.
    #[must_use]
    #[expect(clippy::cast_possible_truncation)]
    pub fn as_numeric_short(&self) -> Option<i16> {
        match *self {
            Self::Byte(byte) => Some(byte.into()),
            Self::Short(short) => Some(short),
            Self::Int(int) => Some(int as i16),
            Self::Long(long) => Some(long as i16),
            Self::Float(float) => Some(float.floor() as i16),
            Self::Double(double) => Some(double.floor() as i16),
            _ => None,
        }
    }

    /// Converts any numeric tag to an int, `NumericTag.intValue`.
    #[must_use]
    #[expect(clippy::cast_possible_truncation)]
    pub fn as_numeric_int(&self) -> Option<i32> {
        match *self {
            Self::Byte(byte) => Some(byte.into()),
            Self::Short(short) => Some(short.into()),
            Self::Int(int) => Some(int),
            Self::Long(long) => Some(long as i32),
            Self::Float(float) => Some(float.floor() as i32),
            Self::Double(double) => Some(double.floor() as i32),
            _ => None,
        }
    }

    /// Converts any numeric tag to a float, `NumericTag.floatValue`.
    #[must_use]
    #[expect(clippy::cast_possible_truncation, clippy::cast_precision_loss)]
    pub fn as_numeric_float(&self) -> Option<f32> {
        match *self {
            Self::Byte(byte) => Some(byte.into()),
            Self::Short(short) => Some(short.into()),
            Self::Int(int) => Some(int as f32),
            Self::Long(long) => Some(long as f32),
            Self::Float(float) => Some(float),
            Self::Double(double) => Some(double as f32),
            _ => None,
        }
    }

    /// Returns the contained byte as a boolean, where zero is `false`.
    #[must_use]
    pub fn extract_bool(&self) -> Option<bool> {
        match self {
            Self::Byte(byte) => Some(byte != &0),
            _ => None,
        }
    }

    /// Returns the contained byte array, if this is a byte-array tag.
    #[must_use]
    pub fn extract_byte_array(&self) -> Option<&[i8]> {
        match self {
            Self::ByteArray(byte_array) => Some(byte_array),
            _ => None,
        }
    }

    /// Returns the contained string, if this is a string tag.
    #[must_use]
    pub fn extract_string(&self) -> Option<&str> {
        match self {
            Self::String(string) => Some(string),
            _ => None,
        }
    }

    /// Returns the contained list, if this is a list tag.
    #[must_use]
    pub fn extract_list(&self) -> Option<&[Self]> {
        match self {
            Self::List(list) => Some(list),
            _ => None,
        }
    }

    /// Returns the contained compound, if this is a compound tag.
    #[must_use]
    pub const fn extract_compound(&self) -> Option<&NbtCompound> {
        match self {
            Self::Compound(compound) => Some(compound),
            _ => None,
        }
    }

    /// Returns the contained integer array, if this is an integer-array tag.
    #[must_use]
    pub fn extract_int_array(&self) -> Option<&[i32]> {
        match self {
            Self::IntArray(int_array) => Some(int_array),
            _ => None,
        }
    }

    /// A UUID as a 4-element int array, most significant bits first (the vanilla `UUID` layout).
    #[must_use]
    pub fn uuid(value: Uuid) -> Self {
        let value = value.as_u128();
        Self::IntArray(vec![
            (value >> 96) as i32,
            ((value >> 64) & 0xFFFF_FFFF) as i32,
            ((value >> 32) & 0xFFFF_FFFF) as i32,
            (value & 0xFFFF_FFFF) as i32,
        ])
    }

    /// Reads a UUID written by [`Self::uuid`].
    #[must_use]
    pub fn extract_uuid(&self) -> Option<Uuid> {
        let &[a, b, c, d] = self.extract_int_array()? else {
            return None;
        };
        Some(Uuid::from_u128(
            ((a as u32 as u128) << 96)
                | ((b as u32 as u128) << 64)
                | ((c as u32 as u128) << 32)
                | (d as u32 as u128),
        ))
    }

    /// Returns the contained long array, if this is a long-array tag.
    #[must_use]
    pub fn extract_long_array(&self) -> Option<&[i64]> {
        match self {
            Self::LongArray(long_array) => Some(long_array),
            _ => None,
        }
    }
}

impl From<&str> for NbtTag {
    fn from(value: &str) -> Self {
        Self::String(value.into())
    }
}

impl From<&[i8]> for NbtTag {
    fn from(value: &[i8]) -> Self {
        Self::ByteArray(value.into())
    }
}

impl From<f32> for NbtTag {
    fn from(value: f32) -> Self {
        Self::Float(value)
    }
}

impl From<f64> for NbtTag {
    fn from(value: f64) -> Self {
        Self::Double(value)
    }
}

impl From<bool> for NbtTag {
    fn from(value: bool) -> Self {
        Self::Byte(i8::from(value))
    }
}

#[cfg(test)]
mod depth_tests {
    use std::io::Cursor;

    use super::NbtTag;
    use crate::compound::NbtCompound;
    use crate::deserializer::NbtReadHelperJava;
    use crate::nbt_compress::{read_gzip_compound_tag, write_gzip_compound_tag};
    use crate::{MAX_NBT_DEPTH, Nbt};

    /// A root compound and `containers - 1` lists and compounds inside each other. `list_at`
    /// says which levels below the root are lists; the innermost one holds an int.
    fn nested(containers: usize, list_at: fn(usize) -> bool) -> NbtCompound {
        let mut inner = None;
        for level in (1..containers).rev() {
            let child = inner.take();
            inner = Some(if list_at(level) {
                NbtTag::List(vec![child.unwrap_or(NbtTag::Int(1))])
            } else {
                let mut compound = NbtCompound::new();
                compound.put("a", child.unwrap_or(NbtTag::Int(1)));
                NbtTag::Compound(compound)
            });
        }
        let mut root = NbtCompound::new();
        root.put("a", inner.unwrap_or(NbtTag::Int(1)));
        root
    }

    /// A name and which levels below the root are lists.
    type Shape = (&'static str, fn(usize) -> bool);

    const SHAPES: [Shape; 3] = [
        ("compounds", |_| false),
        ("lists", |_| true),
        ("mixed", |level| level % 2 == 1),
    ];

    /// Whether each reader of the server accepts `root`: the disk readers of chunks and player
    /// files, and the network readers of a tag, of a compound payload and of a skipped tag.
    fn readers(root: &NbtCompound) -> [(&'static str, bool); 5] {
        let named = Nbt::new(String::new(), root.clone()).try_write().unwrap();
        // A named root: the compound id and an empty name, then the payload.
        let payload = &named[3..];
        let mut gzip = Vec::new();
        write_gzip_compound_tag(root.clone(), &mut gzip).unwrap();
        let mut tag = vec![crate::COMPOUND_ID];
        tag.extend_from_slice(payload);
        [
            (
                "Nbt::read",
                Nbt::read(&mut NbtReadHelperJava::new(Cursor::new(&named[..]))).is_ok(),
            ),
            (
                "read_gzip_compound_tag",
                read_gzip_compound_tag(Cursor::new(gzip)).is_ok(),
            ),
            (
                "NbtTag::deserialize",
                NbtTag::deserialize(&mut NbtReadHelperJava::new(Cursor::new(&tag[..]))).is_ok(),
            ),
            (
                "NbtCompound::deserialize_content",
                NbtCompound::deserialize_content(&mut NbtReadHelperJava::new(Cursor::new(payload)))
                    .is_ok(),
            ),
            (
                "NbtTag::skip_data",
                NbtTag::skip_data(
                    &mut NbtReadHelperJava::new(Cursor::new(payload)),
                    crate::COMPOUND_ID,
                )
                .is_ok(),
            ),
        ]
    }

    /// Vanilla `NbtAccounter.pushDepth` counts each list and compound once, the root included,
    /// in `CompoundTag.TYPE.load` and `ListTag.TYPE.load` (and their `skip`), and fails when
    /// a 513th level opens. Every reader agrees, so data that one path writes, another reads.
    #[test]
    fn every_reader_accepts_512_nested_lists_and_compounds_and_rejects_513() {
        for (shape, list_at) in SHAPES {
            for (reader, ok) in readers(&nested(MAX_NBT_DEPTH, list_at)) {
                assert!(ok, "{reader} rejects {MAX_NBT_DEPTH} nested {shape}");
            }
            for (reader, ok) in readers(&nested(MAX_NBT_DEPTH + 1, list_at)) {
                assert!(!ok, "{reader} accepts {} nested {shape}", MAX_NBT_DEPTH + 1);
            }
        }
    }

    #[test]
    fn nesting_depth_counts_lists_and_compounds() {
        assert_eq!(NbtTag::Int(1).nesting_depth(), 0);
        for (shape, list_at) in SHAPES {
            let root = NbtTag::Compound(nested(MAX_NBT_DEPTH, list_at));
            assert_eq!(root.nesting_depth(), MAX_NBT_DEPTH, "{shape}");
        }
    }

    /// A root compound and `containers - 1` lists or compounds inside each other, the innermost
    /// holding `leaf`, or nothing.
    fn with_leaf(containers: usize, lists: bool, leaf: Option<NbtTag>) -> NbtCompound {
        let mut inner = leaf;
        for _ in 1..containers {
            let child = inner.take();
            inner = Some(if lists {
                NbtTag::List(child.into_iter().collect())
            } else {
                let mut compound = NbtCompound::new();
                if let Some(child) = child {
                    compound.put("a", child);
                }
                NbtTag::Compound(compound)
            });
        }
        let mut root = NbtCompound::new();
        if let Some(child) = inner {
            root.put("a", child);
        }
        root
    }

    /// Vanilla 26.3 verdicts, measured on `NbtIo.read`, `NbtIo.readAnyTag` with
    /// `NbtAccounter.defaultQuota`, `CompoundTag.TYPE.skip` and `NbtIo.readCompressed`: a typed
    /// array (`ByteArrayTag`, `IntArrayTag` and `LongArrayTag` push no depth), a string or nothing
    /// in the innermost container changes no verdict.
    #[test]
    fn the_innermost_value_does_not_change_the_depth_verdict() {
        let leaves = [
            (
                "compounds, int array",
                false,
                Some(NbtTag::IntArray(vec![1, 2])),
            ),
            ("lists, long array", true, Some(NbtTag::LongArray(vec![1]))),
            (
                "lists, byte array",
                true,
                Some(NbtTag::ByteArray(vec![1].into())),
            ),
            ("lists, string", true, Some(NbtTag::String("x".into()))),
            ("compounds, empty", false, None),
            ("lists, empty", true, None),
        ];
        for (shape, lists, leaf) in leaves {
            for (containers, vanilla) in [(511, true), (512, true), (513, false)] {
                for (reader, ok) in readers(&with_leaf(containers, lists, leaf.clone())) {
                    assert_eq!(ok, vanilla, "{reader} on {containers} {shape}");
                }
            }
        }
    }

    /// Vanilla `ListTag` writes a list with mixed element types with a wrapper compound around
    /// each element, so a value 512 levels deep in memory writes 513, and no vanilla reader
    /// takes it back. The server writes and reads it the same way.
    #[test]
    fn a_list_with_mixed_types_writes_one_level_deeper() {
        let mut tag = NbtTag::List(vec![NbtTag::List(Vec::new()), NbtTag::Int(1)]);
        for _ in 3..MAX_NBT_DEPTH {
            let mut compound = NbtCompound::new();
            compound.put("a", tag);
            tag = NbtTag::Compound(compound);
        }
        let mut root = NbtCompound::new();
        root.put("a", tag);
        assert_eq!(
            NbtTag::Compound(root.clone()).nesting_depth(),
            MAX_NBT_DEPTH
        );
        for (reader, ok) in readers(&root) {
            assert!(
                !ok,
                "{reader} reads a list with mixed types {MAX_NBT_DEPTH} levels deep"
            );
        }
    }

    /// A Tokio worker has a 2 MiB stack. The deepest value reads, writes, clones and drops
    /// with a quarter of it free in a debug build.
    #[test]
    fn the_deepest_value_fits_three_quarters_of_a_worker_stack() {
        std::thread::Builder::new()
            .stack_size(3 * 512 * 1024)
            .spawn(|| {
                for (_, list_at) in SHAPES {
                    let bytes = Nbt::new(String::new(), nested(MAX_NBT_DEPTH, list_at))
                        .try_write()
                        .unwrap();
                    let read = Nbt::read(&mut NbtReadHelperJava::new(Cursor::new(&bytes[..])))
                        .unwrap()
                        .root_tag;
                    assert_eq!(Nbt::new(String::new(), read).try_write().unwrap(), bytes);
                }
            })
            .unwrap()
            .join()
            .unwrap();
    }
}
