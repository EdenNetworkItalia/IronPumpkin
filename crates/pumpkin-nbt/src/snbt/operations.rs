use pumpkin_codecs::DynamicOps;

use super::parser::{EXPECTED_NUMBER_OR_BOOLEAN, EXPECTED_STRING_UUID, SnbtParser};
use crate::{nbt_ops::NbtOps, tag::NbtTag, uuid::parse_uuid_array};

/// Represents an *operation* that can take *operands* and return a required *result*.
pub type SnbtOperation = fn(parser: &mut SnbtParser, args: &[NbtTag]) -> Option<NbtTag>;

/// A manager for SNBT operations baked at compile-time.
pub struct SnbtOperations;

impl SnbtOperations {
    pub const BUILTIN_IDS: &[&str] = &["true", "false", "bool", "uuid"];

    /// Searches for an operation to be run from the
    /// given identifier and argument count.
    pub fn search(id: &str, arg_count: usize) -> Option<SnbtOperation> {
        match (id, arg_count) {
            ("bool", 1) => Some(Self::bool),
            ("uuid", 1) => Some(Self::uuid),
            _ => None,
        }
    }

    /// Represents the `bool` unary operator in SNBT.
    ///
    /// Acts like an identity operation for booleans,
    /// and returns `true` for non-zero numbers.
    fn bool(parser: &mut SnbtParser, args: &[NbtTag]) -> Option<NbtTag> {
        NbtOps.get_bool(&args[0]).into_result().map_or_else(
            || {
                parser.store_simple_error(&EXPECTED_NUMBER_OR_BOOLEAN);
                None
            },
            |result| Some(NbtTag::Byte(result as i8)),
        )
    }

    /// Represents the `uuid` unary operator in SNBT.
    ///
    /// Parses a UUID in a string to an array of 4 integers.
    fn uuid(parser: &mut SnbtParser, args: &[NbtTag]) -> Option<NbtTag> {
        if let NbtTag::String(string) = &args[0]
            && let Some(ints) = parse_uuid_array(string)
        {
            Some(NbtTag::IntArray(ints.to_vec()))
        } else {
            parser.store_simple_error(&EXPECTED_STRING_UUID);
            None
        }
    }
}
