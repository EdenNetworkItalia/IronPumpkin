//! The SNBT reader of vanilla `TagParser` (`SnbtGrammar`): the grammar that commands, saved
//! data and data packs use. It records the furthest error and the suggestions that would fix
//! it, so a command can report the error and suggest the next characters.

use std::borrow::Cow;

use pumpkin_codecs::Number;

use super::markers::{ArrayPrefix, Base, IntegerLiteral, Sign, SignedPrefix, TypeSuffix};
use crate::MAX_NBT_DEPTH;
use crate::tag::NbtTag;

/// What went wrong in a parse. Each kind has one translation key of vanilla
/// (`snbt.parser.*`, `argument.literal.incorrect` and `nbt_path.too_deep`); the kinds with an
/// argument carry it in [`SnbtError::arguments`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SnbtErrorKind {
    LiteralIncorrect,
    NumberParseFailure,
    UnderscoreNotAllowed,
    ExpectedHexEscape,
    ExpectedNonNegativeNumber,
    InvalidArrayElementType,
    ExpectedIntegerType,
    InvalidCodepoint,
    NoSuchOperation,
    ExpectedFloatType,
    InvalidCharacterName,
    InvalidUnquotedStart,
    ExpectedUnquotedString,
    InvalidStringContents,
    ExpectedBinaryNumeral,
    ExpectedDecimalNumeral,
    ExpectedHexNumeral,
    EmptyKey,
    LeadingZeroNotAllowed,
    InfinityNotAllowed,
    ExpectedNumberOrBoolean,
    ExpectedStringUuid,
    TooDeep,
}

pub(super) const LITERAL_INCORRECT: SnbtErrorKind = SnbtErrorKind::LiteralIncorrect;
pub(super) const NUMBER_PARSE_FAILURE: SnbtErrorKind = SnbtErrorKind::NumberParseFailure;
pub(super) const UNDERSCORE_NOT_ALLOWED: SnbtErrorKind = SnbtErrorKind::UnderscoreNotAllowed;
pub(super) const EXPECTED_HEX_ESCAPE: SnbtErrorKind = SnbtErrorKind::ExpectedHexEscape;
pub(super) const EXPECTED_NON_NEGATIVE_NUMBER: SnbtErrorKind =
    SnbtErrorKind::ExpectedNonNegativeNumber;
pub(super) const INVALID_ARRAY_ELEMENT_TYPE: SnbtErrorKind = SnbtErrorKind::InvalidArrayElementType;
pub(super) const EXPECTED_INTEGER_TYPE: SnbtErrorKind = SnbtErrorKind::ExpectedIntegerType;
pub(super) const INVALID_CODEPOINT: SnbtErrorKind = SnbtErrorKind::InvalidCodepoint;
pub(super) const NO_SUCH_OPERATION: SnbtErrorKind = SnbtErrorKind::NoSuchOperation;
pub(super) const EXPECTED_FLOAT_TYPE: SnbtErrorKind = SnbtErrorKind::ExpectedFloatType;
pub(super) const INVALID_CHARACTER_NAME: SnbtErrorKind = SnbtErrorKind::InvalidCharacterName;
pub(super) const INVALID_UNQUOTED_START: SnbtErrorKind = SnbtErrorKind::InvalidUnquotedStart;
pub(super) const EXPECTED_UNQUOTED_STRING: SnbtErrorKind = SnbtErrorKind::ExpectedUnquotedString;
pub(super) const INVALID_STRING_CONTENTS: SnbtErrorKind = SnbtErrorKind::InvalidStringContents;
pub(super) const EXPECTED_BINARY_NUMERAL: SnbtErrorKind = SnbtErrorKind::ExpectedBinaryNumeral;
pub(super) const EXPECTED_DECIMAL_NUMERAL: SnbtErrorKind = SnbtErrorKind::ExpectedDecimalNumeral;
pub(super) const EXPECTED_HEX_NUMERAL: SnbtErrorKind = SnbtErrorKind::ExpectedHexNumeral;
pub(super) const EMPTY_KEY: SnbtErrorKind = SnbtErrorKind::EmptyKey;
pub(super) const LEADING_ZERO_NOT_ALLOWED: SnbtErrorKind = SnbtErrorKind::LeadingZeroNotAllowed;
pub(super) const INFINITY_NOT_ALLOWED: SnbtErrorKind = SnbtErrorKind::InfinityNotAllowed;
pub(super) const EXPECTED_NUMBER_OR_BOOLEAN: SnbtErrorKind = SnbtErrorKind::ExpectedNumberOrBoolean;
pub(super) const EXPECTED_STRING_UUID: SnbtErrorKind = SnbtErrorKind::ExpectedStringUuid;
pub(super) const TOO_DEEP: SnbtErrorKind = SnbtErrorKind::TooDeep;

/// The error of a parse: its kind and its arguments.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SnbtError {
    pub kind: SnbtErrorKind,
    pub arguments: Vec<Cow<'static, str>>,
}

/// The furthest error of a parse, where it is, and the suggestions at that place.
#[derive(Debug, Default)]
pub struct SnbtErrors {
    pub cursor: usize,
    pub error: Option<SnbtError>,
    pub suggestions: Vec<Cow<'static, str>>,
}

impl SnbtErrors {
    pub(super) fn store(
        &mut self,
        cursor: usize,
        error: impl FnOnce() -> SnbtError,
        suggestions: &[&'static str],
    ) {
        if self.error.is_none() || cursor > self.cursor {
            self.error = Some(error());
            self.cursor = cursor;
            self.suggestions.clear();
            self.suggestions
                .extend(suggestions.iter().map(|s| Cow::Borrowed(*s)));
        } else if cursor == self.cursor {
            self.suggestions
                .extend(suggestions.iter().map(|s| Cow::Borrowed(*s)));
        }
    }
}

/// A cursor over the text, with the subset of Brigadier's `StringReader` that the grammar uses.
pub struct SnbtReader<'s> {
    string: &'s str,
    cursor: usize,
}

impl<'s> SnbtReader<'s> {
    pub(super) const fn string(&self) -> &'s str {
        self.string
    }

    pub(super) const fn cursor(&self) -> usize {
        self.cursor
    }

    pub(super) const fn set_cursor(&mut self, cursor: usize) {
        self.cursor = cursor;
    }

    pub(super) fn peek(&self) -> Option<char> {
        self.string[self.cursor..].chars().next()
    }

    pub(super) fn read(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.cursor += c.len_utf8();
        Some(c)
    }

    pub(super) fn skip(&mut self) {
        if let Some(c) = self.peek() {
            self.cursor += c.len_utf8();
        }
    }

    pub(super) fn skip_whitespace(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.skip();
        }
    }

    pub(super) fn read_unquoted_string(&mut self) -> String {
        let start = self.cursor;
        while self
            .peek()
            .is_some_and(|c| matches!(c, '0'..='9' | 'A'..='Z' | 'a'..='z' | '_' | '-' | '.' | '+'))
        {
            self.skip();
        }
        self.string[start..self.cursor].to_string()
    }
}

/// A parse of one SNBT value from a place in a text.
pub struct SnbtParser<'s> {
    pub(super) reader: SnbtReader<'s>,
    errors: SnbtErrors,
    depth: usize,
    pub(super) too_deep: bool,
}

impl<'s> SnbtParser<'s> {
    /// A parser that starts at byte `cursor` of `text`.
    #[must_use]
    pub const fn new(text: &'s str, cursor: usize) -> Self {
        Self {
            reader: SnbtReader {
                string: text,
                cursor,
            },
            errors: SnbtErrors {
                cursor: 0,
                error: None,
                suggestions: Vec::new(),
            },
            depth: 0,
            too_deep: false,
        }
    }

    /// The byte where the parse stopped.
    #[must_use]
    pub const fn cursor(&self) -> usize {
        self.reader.cursor
    }

    /// The furthest error and its suggestions. A parse that succeeds can have them too: they
    /// are the alternatives that the grammar tried.
    #[must_use]
    pub fn into_errors(self) -> SnbtErrors {
        self.errors
    }

    pub(super) fn store_simple_error_and_suggest(
        &mut self,
        kind: &SnbtErrorKind,
        suggestions: &[&'static str],
    ) {
        self.store(kind, None, suggestions);
    }

    pub(super) fn store_dynamic_error_and_suggest(
        &mut self,
        kind: &SnbtErrorKind,
        argument: impl Into<Cow<'static, str>>,
        suggestions: &[&'static str],
    ) {
        self.store(kind, Some(argument.into()), suggestions);
    }

    pub(super) fn store_simple_error(&mut self, kind: &SnbtErrorKind) {
        self.store(kind, None, &[]);
    }

    pub(super) fn store_dynamic_error(
        &mut self,
        kind: &SnbtErrorKind,
        argument: impl Into<Cow<'static, str>>,
    ) {
        self.store(kind, Some(argument.into()), &[]);
    }

    pub(super) fn store(
        &mut self,
        kind: &SnbtErrorKind,
        argument: Option<Cow<'static, str>>,
        suggestions: &[&'static str],
    ) {
        let kind = *kind;
        self.errors.store(
            self.reader.cursor,
            || SnbtError {
                kind,
                arguments: argument.into_iter().collect(),
            },
            suggestions,
        );
    }

    /// Utility method that parses a type suffix of an integer.
    pub(super) fn integer_type_suffix(&mut self) -> Option<TypeSuffix> {
        self.reader.skip_whitespace();
        match self.reader.peek() {
            Some('b' | 'B') => {
                self.reader.skip();
                Some(TypeSuffix::Byte)
            }
            Some('s' | 'S') => {
                self.reader.skip();
                Some(TypeSuffix::Short)
            }
            Some('i' | 'I') => {
                self.reader.skip();
                Some(TypeSuffix::Int)
            }
            Some('l' | 'L') => {
                self.reader.skip();
                Some(TypeSuffix::Long)
            }
            _ => {
                // Only b|B is given as the error, being the first errored choice.
                self.store_dynamic_error_and_suggest(
                    &LITERAL_INCORRECT,
                    "b|B",
                    &["b", "B", "s", "S", "i", "I", "l", "L"],
                );
                None
            }
        }
    }

    /// General method that parses an integer of a specific base.
    pub(super) fn parse_numeral(&mut self, base: Base) -> Option<String> {
        self.parse_or_revert(|parser| {
            parser.reader.skip_whitespace();
            let slice = parser.reader.string();

            let start = parser.reader.cursor();

            let mut end = start;
            for (i, c) in slice[start..].char_indices() {
                if !base.should_allow(c) {
                    break;
                }
                end = start + i + c.len_utf8();
            }

            if start == end {
                parser.store_simple_error(base.no_value_error_type());
                None
            } else if slice.as_bytes()[start] == b'_' || slice.as_bytes()[end - 1] == b'_' {
                parser.store_simple_error(&UNDERSCORE_NOT_ALLOWED);
                None
            } else {
                parser.reader.set_cursor(end);
                Some(parser.reader.string()[start..end].to_string())
            }
        })
    }

    /// Parses a nested value one level deeper, failing the whole parse past [`MAX_NBT_DEPTH`].
    pub(super) fn nested<T>(&mut self, rule: impl FnOnce(&mut Self) -> Option<T>) -> Option<T> {
        if self.depth >= MAX_NBT_DEPTH {
            // The depth error ends the parse, so it replaces an error stored at the same cursor.
            self.too_deep = true;
            self.errors.error = None;
            self.store_simple_error(&TOO_DEEP);
            return None;
        }
        self.depth += 1;
        let result = rule(self);
        self.depth -= 1;
        result
    }

    /// Parses a value, and if unsuccessful, reverts back to what the state initially was.
    #[inline]
    pub(super) fn parse_or_revert<T>(
        &mut self,
        closure: impl FnOnce(&mut Self) -> Option<T>,
    ) -> Option<T> {
        let start = self.reader.cursor();
        let result = closure(self);
        if result.is_none() {
            self.reader.set_cursor(start);
        }
        result
    }

    /// Appends every character given in the `reference` slice except `_` in the provided `buffer`.
    pub(super) fn clean_and_append(buffer: &mut String, reference: &str) {
        // This could really be optimized further
        // with bytes instead of chars, but that
        // probably requires unsafe code. Is that worth it?
        // TODO
        for c in reference.chars() {
            if c != '_' {
                buffer.push(c);
            }
        }
    }

    /// General method to parse a specific number of hexadecimal digits greedily (no underscores are allowed).
    pub(super) fn hex_literal(&mut self, digits: usize) -> Option<String> {
        self.parse_or_revert(|parser| {
            parser.reader.skip_whitespace();
            let slice = parser.reader.string();

            let start = parser.reader.cursor();

            let mut end = start;
            for (count, (i, c)) in slice[start..].char_indices().enumerate() {
                if count == digits || !c.is_ascii_hexdigit() {
                    break;
                }
                end = start + i + c.len_utf8();
            }

            if end - start < digits {
                parser.store_dynamic_error(&EXPECTED_HEX_ESCAPE, digits.to_string());
                None
            } else {
                parser.reader.set_cursor(end);
                Some(parser.reader.string()[start..end].to_string())
            }
        })
    }

    pub(super) fn repeated_with_trailing_comma<T, S>(
        &mut self,
        rule: impl Fn(&mut Self) -> Option<T>,
        new: S,
        insert: impl Fn(&mut S, T),
    ) -> S {
        let mut elements = new;
        let mut first = true;

        loop {
            if !first {
                let parse_comma = self.parse_or_revert(|parser| {
                    parser.reader.skip_whitespace();
                    if parser.reader.peek() == Some(',') {
                        parser.reader.skip();
                        Some(())
                    } else {
                        parser.store_dynamic_error_and_suggest(&LITERAL_INCORRECT, ",", &[","]);
                        None
                    }
                });
                if parse_comma.is_none() {
                    break;
                }
            }

            if let Some(parsed) = self.parse_or_revert(&rule) {
                insert(&mut elements, parsed);
            } else {
                break;
            }

            first = false;
        }

        elements
    }

    pub(super) fn repeated_with_trailing_comma_vec<T>(
        &mut self,
        rule: impl Fn(&mut Self) -> Option<T>,
    ) -> Vec<T> {
        self.repeated_with_trailing_comma(rule, Vec::new(), Vec::push)
    }

    pub(super) fn parse_integer_literal(
        &mut self,
        literal: &IntegerLiteral,
        suffix: TypeSuffix,
    ) -> Option<Number> {
        let signed = literal.get_signed_prefix_or_default() == SignedPrefix::Signed;
        if !signed && literal.sign == Sign::Minus {
            self.store_simple_error(&EXPECTED_NON_NEGATIVE_NUMBER);
            return None;
        }

        let mut number =
            String::with_capacity(literal.digits.len() + literal.sign.minimum_size_parsable());

        literal.sign.append_minimum_str_parsable(&mut number);
        Self::clean_and_append(&mut number, &literal.digits);

        let radix = literal.base.radix();

        // The error messages vary by a lot to match the error messages in Java.
        match (signed, suffix) {
            (true, TypeSuffix::Byte) => {
                let integer = self.parse_int_or_error(&number, radix)?;

                integer.try_into().map_or_else(
                    |_| {
                        self.store_dynamic_error(
                            &NUMBER_PARSE_FAILURE,
                            format!("Value out of range. Value:\"{number}\" Radix:{radix}"),
                        );
                        None
                    },
                    |byte| Some(Number::Byte(byte)),
                )
            }
            (true, TypeSuffix::Short) => {
                let integer = self.parse_int_or_error(&number, radix)?;

                integer.try_into().map_or_else(
                    |_| {
                        self.store_dynamic_error(
                            &NUMBER_PARSE_FAILURE,
                            format!("Value out of range. Value:\"{number}\" Radix:{radix}"),
                        );
                        None
                    },
                    |short| Some(Number::Short(short)),
                )
            }
            (true, TypeSuffix::Int) => Some(Number::Int(self.parse_int_or_error(&number, radix)?)),
            (true, TypeSuffix::Long) => i64::from_str_radix(&number, radix).map_or_else(
                |_| {
                    self.store_dynamic_error(
                        &NUMBER_PARSE_FAILURE,
                        format!("For input string: \"{number}\""),
                    );
                    None
                },
                |long| Some(Number::Long(long)),
            ),
            (false, TypeSuffix::Byte) => {
                let integer = self.parse_int_or_error(&number, radix)?;

                TryInto::<u8>::try_into(integer).map_or_else(
                    |_| {
                        self.store_dynamic_error(
                            &NUMBER_PARSE_FAILURE,
                            format!("out of range: {number}"),
                        );
                        None
                    },
                    |byte| Some(Number::Byte(byte as i8)),
                )
            }
            (false, TypeSuffix::Short) => {
                let integer = self.parse_int_or_error(&number, radix)?;

                TryInto::<u16>::try_into(integer).map_or_else(
                    |_| {
                        self.store_dynamic_error(
                            &NUMBER_PARSE_FAILURE,
                            format!("out of range: {number}"),
                        );
                        None
                    },
                    |short| Some(Number::Short(short as i16)),
                )
            }
            (false, TypeSuffix::Int) => u32::from_str_radix(&number, radix).map_or_else(
                |_| {
                    self.store_dynamic_error(
                        &NUMBER_PARSE_FAILURE,
                        format!("String value {number} exceeds range of unsigned int."),
                    );
                    None
                },
                |int| Some(Number::Int(int as i32)),
            ),
            (false, TypeSuffix::Long) => u64::from_str_radix(&number, radix).map_or_else(
                |_| {
                    self.store_dynamic_error(
                        &NUMBER_PARSE_FAILURE,
                        format!("String value {number} exceeds range of unsigned long."),
                    );
                    None
                },
                |long| Some(Number::Long(long as i64)),
            ),
            _ => {
                self.store_simple_error(&EXPECTED_INTEGER_TYPE);
                None
            }
        }
    }

    pub(super) fn parse_int_or_error(&mut self, number: &str, radix: u32) -> Option<i32> {
        i32::from_str_radix(number, radix).map_or_else(
            |_| {
                self.store_dynamic_error(
                    &NUMBER_PARSE_FAILURE,
                    format!("For input string: \"{number}\""),
                );
                None
            },
            Some,
        )
    }

    pub(super) fn create_prefixed_array(
        &mut self,
        values: &[IntegerLiteral],
        prefix: ArrayPrefix,
    ) -> Option<NbtTag> {
        match prefix {
            ArrayPrefix::Byte => self.create_byte_array(values),
            ArrayPrefix::Int => self.create_int_array(values),
            ArrayPrefix::Long => self.create_long_array(values),
        }
    }

    pub(super) fn create_byte_array(&mut self, values: &[IntegerLiteral]) -> Option<NbtTag> {
        let mut bytes = Vec::with_capacity(values.len());
        for value in values {
            if !matches!(value.suffix.1, TypeSuffix::None | TypeSuffix::Byte) {
                self.store_simple_error(&INVALID_ARRAY_ELEMENT_TYPE);
                return None;
            }
            bytes.push(self.parse_integer_literal(value, TypeSuffix::Byte)?.into());
        }
        Some(NbtTag::ByteArray(bytes.into()))
    }

    pub(super) fn create_int_array(&mut self, values: &[IntegerLiteral]) -> Option<NbtTag> {
        let mut ints = Vec::with_capacity(values.len());
        for value in values {
            let suffix = value.suffix.1.or(TypeSuffix::Int);
            if !matches!(
                suffix,
                TypeSuffix::Byte | TypeSuffix::Short | TypeSuffix::Int
            ) {
                self.store_simple_error(&INVALID_ARRAY_ELEMENT_TYPE);
                return None;
            }
            ints.push(self.parse_integer_literal(value, suffix)?.into());
        }
        Some(NbtTag::IntArray(ints))
    }

    pub(super) fn create_long_array(&mut self, values: &[IntegerLiteral]) -> Option<NbtTag> {
        let mut longs = Vec::with_capacity(values.len());
        for value in values {
            let suffix = value.suffix.1.or(TypeSuffix::Long);
            if !matches!(
                suffix,
                TypeSuffix::Byte | TypeSuffix::Short | TypeSuffix::Int | TypeSuffix::Long
            ) {
                self.store_simple_error(&INVALID_ARRAY_ELEMENT_TYPE);
                return None;
            }
            longs.push(self.parse_integer_literal(value, suffix)?.into());
        }
        Some(NbtTag::LongArray(longs))
    }
}
