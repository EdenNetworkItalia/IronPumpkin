//! Reading, writing, and manipulating Minecraft's Named Binary Tag (NBT) data.
//!
//! The crate supports the standard Java Edition representation, unnamed network
//! NBT, Bedrock network NBT, and gzip-compressed NBT. Data is handled directly
//! via [`Nbt`], [`NbtCompound`], and [`NbtTag`](tag::NbtTag).

#![deny(clippy::unwrap_used)]
#![cfg_attr(test, allow(clippy::unwrap_used, clippy::expect_used, clippy::panic))]

use std::{
    io::{self, Write},
    ops::Deref,
};

use bytes::Bytes;
use deserializer::NbtReadHelper;
use serializer::{NbtWriteHelper, NbtWriteHelperBedrock, NbtWriteHelperJava};
use thiserror::Error;

/// CESU-8 string conversion helpers.
pub mod cesu8;
/// Compound-tag storage and construction helpers.
pub mod compound;
/// Low-level NBT deserialization support.
pub mod deserializer;
/// Reading and writing gzip-compressed NBT.
pub mod nbt_compress;
/// Integration with Pumpkin's dynamic codec operations.
pub mod nbt_ops;
/// Low-level NBT serialization support.
pub mod serializer;
/// SNBT text of a tag.
pub mod snbt;
/// The individual NBT tag types.
pub mod tag;
/// Saved data that this server cannot use, kept for the next save.
pub mod unread;
/// The UUID text of Java `UUID.fromString`.
pub mod uuid;

pub use compound::NbtCompound;

// This NBT crate is inspired from CrabNBT

/// Numeric identifier for an end tag.
pub const END_ID: u8 = 0x00;
/// Numeric identifier for a byte tag.
pub const BYTE_ID: u8 = 0x01;
/// Numeric identifier for a short tag.
pub const SHORT_ID: u8 = 0x02;
/// Numeric identifier for an integer tag.
pub const INT_ID: u8 = 0x03;
/// Numeric identifier for a long tag.
pub const LONG_ID: u8 = 0x04;
/// Numeric identifier for a float tag.
pub const FLOAT_ID: u8 = 0x05;
/// Numeric identifier for a double tag.
pub const DOUBLE_ID: u8 = 0x06;
/// Numeric identifier for a byte-array tag.
pub const BYTE_ARRAY_ID: u8 = 0x07;
/// Numeric identifier for a string tag.
pub const STRING_ID: u8 = 0x08;
/// Numeric identifier for a list tag.
pub const LIST_ID: u8 = 0x09;
/// Numeric identifier for a compound tag.
pub const COMPOUND_ID: u8 = 0x0A;
/// Numeric identifier for an integer-array tag.
pub const INT_ARRAY_ID: u8 = 0x0B;
/// Numeric identifier for a long-array tag.
pub const LONG_ARRAY_ID: u8 = 0x0C;

/// Maximum number of elements accepted when decoding a list or array that can come from the
/// network. [`deserializer::NbtReadHelperJava::from_file`] has no such limit.
pub const MAX_ARRAY_LENGTH: usize = 512_000;
/// The most lists and compounds inside each other, the root included, that a reader accepts:
/// vanilla `NbtAccounter.MAX_STACK_DEPTH`.
pub const MAX_NBT_DEPTH: usize = 512;

/// Errors produced while reading, writing, or converting NBT data.
#[derive(Error, Debug)]
pub enum Error {
    /// The root tag was not a compound tag and contains the reported tag ID.
    #[error("The root tag of the NBT file is not a compound tag. Received tag id: {0}")]
    NoRootCompound(u8),
    /// A tag ID not defined by the NBT format was encountered.
    #[error("Encountered an unknown NBT tag id: {0}.")]
    UnknownTagId(u8),
    /// A Java CESU-8 string could not be decoded.
    #[error("Failed to Cesu 8 Decode")]
    Cesu8DecodingError,
    /// A string could not be decoded as UTF-8.
    #[error("Failed to UTF-8 Decode")]
    Utf8DecodingError,
    /// Serde reported an invalid value or serializer state.
    #[error("Serde error: {0}")]
    SerdeError(String),
    /// The requested Rust type has no NBT representation.
    #[error("NBT doesn't support this type: {0}")]
    UnsupportedType(String),
    /// The underlying reader or writer returned an I/O error.
    #[error("NBT reading was cut short: {0}")]
    Incomplete(io::Error),
    /// A list or array declared a negative element count.
    #[error("Negative list length: {0}")]
    NegativeLength(i32),
    /// A string, list, or array exceeded the supported length.
    #[error("Length too large: {0}")]
    LargeLength(usize),
    /// A Bedrock variable-length integer exceeded its maximum encoded size.
    #[error("Failed to decode varint - value too large")]
    VarIntTooLarge,
    /// A Bedrock variable-length long exceeded its maximum encoded size.
    #[error("Failed to decode varlong - value too large")]
    VarLongTooLarge,
    /// NBT nesting depth exceeded the maximum allowed limit.
    #[error("NBT depth exceeded maximum allowed limit")]
    MaxDepthExceeded,
    /// A list tag specified an invalid element tag type.
    #[error("Invalid element tag type for list: {0}")]
    InvalidListTag(u8),
}

/// A complete NBT document containing a named root compound.
#[derive(Clone, Debug, Default, PartialEq)]
pub struct Nbt {
    /// Name stored alongside the root compound.
    pub name: String,
    /// Root compound containing the document's tags.
    pub root_tag: NbtCompound,
}

impl Nbt {
    /// Creates a document from a root name and compound.
    #[must_use]
    pub const fn new(name: String, tag: NbtCompound) -> Self {
        Self {
            name,
            root_tag: tag,
        }
    }

    /// Reads a named NBT document from a format-specific reader.
    ///
    /// Returns [`Error::NoRootCompound`] when the first tag is not a compound.
    pub fn read<'a, R: NbtReadHelper<'a>>(reader: &mut R) -> Result<Self, Error> {
        let tag_type_id = reader.get_u8()?;

        if tag_type_id != COMPOUND_ID {
            return Err(Error::NoRootCompound(tag_type_id));
        }

        Ok(Self {
            name: reader.get_string()?.into_owned(),
            root_tag: NbtCompound::deserialize_content(reader)?,
        })
    }

    /// Reads an NBT document that omits the root compound's name.
    ///
    /// The returned document has an empty [`Self::name`].
    pub fn read_unnamed<'a, R: NbtReadHelper<'a>>(reader: &mut R) -> Result<Self, Error> {
        let tag_type_id = reader.get_u8()?;

        if tag_type_id != COMPOUND_ID {
            return Err(Error::NoRootCompound(tag_type_id));
        }

        Ok(Self {
            name: String::new(),
            root_tag: NbtCompound::deserialize_content(reader)?,
        })
    }

    /// Serializes this document using the Java Edition NBT representation.
    ///
    /// A string that does not fit the format is written as `""` and logged, as vanilla
    /// `NbtIo.write` does, so the rest of the document stays readable. Any other error is
    /// returned.
    pub fn write(self) -> Result<Bytes, Error> {
        let mut bytes = Vec::new();
        self.write_named(&mut NbtWriteHelperJava::with_string_fallback(&mut bytes))?;
        Ok(bytes.into())
    }

    /// Serializes this document using the Bedrock network NBT representation.
    pub fn write_bedrock(self) -> Result<Bytes, Error> {
        let mut bytes = Vec::new();
        self.write_named(&mut NbtWriteHelperBedrock::new(&mut bytes))?;
        Ok(bytes.into())
    }

    fn write_named<W: NbtWriteHelper>(self, writer: &mut W) -> Result<(), Error> {
        writer.write_u8(COMPOUND_ID)?;
        writer.write_string(&self.name)?;
        self.root_tag.serialize_content(writer)
    }

    /// Writes this document in the Java Edition representation.
    pub fn write_to_writer<W: Write>(self, mut writer: W) -> Result<(), io::Error> {
        writer.write_all(&self.write().map_err(into_io_error)?)
    }

    /// Writes this document in the Bedrock network representation.
    pub fn write_to_writer_bedrock<W: Write>(self, mut writer: W) -> Result<(), io::Error> {
        writer.write_all(&self.write_bedrock().map_err(into_io_error)?)
    }

    /// Serializes this document without the root compound's name. Strings follow [`Self::write`].
    pub fn write_unnamed(self) -> Result<Bytes, Error> {
        let mut bytes = Vec::new();
        let mut writer = NbtWriteHelperJava::with_string_fallback(&mut bytes);
        writer.write_u8(COMPOUND_ID)?;
        self.root_tag.serialize_content(&mut writer)?;
        Ok(bytes.into())
    }

    /// Writes this document without the root compound's name.
    pub fn write_unnamed_to_writer<W: Write>(self, mut writer: W) -> Result<(), io::Error> {
        writer.write_all(&self.write_unnamed().map_err(into_io_error)?)
    }
}

fn into_io_error(error: Error) -> io::Error {
    match error {
        Error::Incomplete(error) => error,
        error => io::Error::other(error),
    }
}

impl Deref for Nbt {
    type Target = NbtCompound;

    fn deref(&self) -> &Self::Target {
        &self.root_tag
    }
}

impl From<NbtCompound> for Nbt {
    fn from(value: NbtCompound) -> Self {
        Self::new(String::new(), value)
    }
}

impl<T> AsRef<T> for Nbt
where
    T: ?Sized,
    <Self as Deref>::Target: AsRef<T>,
{
    fn as_ref(&self) -> &T {
        self.deref().as_ref()
    }
}

impl AsMut<NbtCompound> for Nbt {
    fn as_mut(&mut self) -> &mut NbtCompound {
        &mut self.root_tag
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::deserializer::NbtReadHelperJava;
    use crate::tag::NbtTag;
    use std::io::Cursor;

    /// `NbtIo.StringFallbackDataOutput` writes `""` for a string or a key that `writeUTF`
    /// rejects, and the tags after it stay readable. 65535 bytes is the longest string.
    #[test]
    fn an_oversized_string_is_written_as_empty_and_the_rest_reads_back() {
        let document = |length: usize| {
            let mut root = NbtCompound::new();
            root.put_string("text", "x".repeat(length));
            root.put_int("after", 7);
            Nbt::new(String::new(), root)
        };
        for (length, kept) in [(65_535, 65_535), (65_536, 0)] {
            let named = document(length).write().unwrap();
            let read = Nbt::read(&mut NbtReadHelperJava::new(Cursor::new(&named[..]))).unwrap();
            assert_eq!(read.get_string("text").map(str::len), Some(kept));
            assert_eq!(read.get_int("after"), Some(7));
            let unnamed = document(length).write_unnamed().unwrap();
            let read =
                Nbt::read_unnamed(&mut NbtReadHelperJava::new(Cursor::new(&unnamed[..]))).unwrap();
            assert_eq!(read.get_string("text").map(str::len), Some(kept));
            assert_eq!(read.get_int("after"), Some(7));
        }
        // The network writer, vanilla `NbtIo.writeAnyTag`, fails on the same string.
        let tag = NbtTag::String("x".repeat(65_536).into());
        assert!(matches!(
            tag.serialize(&mut NbtWriteHelperJava::new(io::sink())),
            Err(Error::LargeLength(65_536))
        ));
    }
}
