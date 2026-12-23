//! SNBT in commands: the shared grammar of `pumpkin_nbt::snbt`, with its errors reported as
//! command syntax errors and its suggestions offered to the client.

#[cfg(test)]
mod tests;

use pumpkin_data::translation;
use pumpkin_nbt::snbt::{SnbtError, SnbtErrorKind, SnbtParser as Grammar};
use pumpkin_nbt::tag::NbtTag;
use pumpkin_util::text::TextComponent;

use crate::argument_types::nbt_path::ERROR_DATA_TOO_DEEP;
use crate::errors::command_syntax_error::{CommandSyntaxError, CommandSyntaxErrorContext};
use crate::errors::error_types::{AnyCommandErrorType, CommandErrorType, LITERAL_INCORRECT};
use crate::string_reader::StringReader;
use crate::suggestion::suggestions::{Suggestions, SuggestionsBuilder};

pub const NUMBER_PARSE_FAILURE: CommandErrorType<1> = CommandErrorType::new(
    translation::java::SNBT_PARSER_NUMBER_PARSE_FAILURE,
    translation::java::SNBT_PARSER_NUMBER_PARSE_FAILURE,
);
pub const UNDERSCORE_NOT_ALLOWED: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_UNDESCORE_NOT_ALLOWED,
    translation::java::SNBT_PARSER_UNDESCORE_NOT_ALLOWED,
);
pub const EXPECTED_HEX_ESCAPE: CommandErrorType<1> = CommandErrorType::new(
    translation::java::SNBT_PARSER_EXPECTED_HEX_ESCAPE,
    translation::java::SNBT_PARSER_EXPECTED_HEX_ESCAPE,
);
pub const EXPECTED_NON_NEGATIVE_NUMBER: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_EXPECTED_NON_NEGATIVE_NUMBER,
    translation::java::SNBT_PARSER_EXPECTED_NON_NEGATIVE_NUMBER,
);
pub const INVALID_ARRAY_ELEMENT_TYPE: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_INVALID_ARRAY_ELEMENT_TYPE,
    translation::java::SNBT_PARSER_INVALID_ARRAY_ELEMENT_TYPE,
);
pub const EXPECTED_INTEGER_TYPE: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_EXPECTED_INTEGER_TYPE,
    translation::java::SNBT_PARSER_EXPECTED_INTEGER_TYPE,
);
pub const INVALID_CODEPOINT: CommandErrorType<1> = CommandErrorType::new(
    translation::java::SNBT_PARSER_INVALID_CODEPOINT,
    translation::java::SNBT_PARSER_INVALID_CODEPOINT,
);
pub const NO_SUCH_OPERATION: CommandErrorType<1> = CommandErrorType::new(
    translation::java::SNBT_PARSER_NO_SUCH_OPERATION,
    translation::java::SNBT_PARSER_NO_SUCH_OPERATION,
);
pub const EXPECTED_FLOAT_TYPE: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_EXPECTED_FLOAT_TYPE,
    translation::java::SNBT_PARSER_EXPECTED_FLOAT_TYPE,
);
pub const INVALID_CHARACTER_NAME: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_INVALID_CHARACTER_NAME,
    translation::java::SNBT_PARSER_INVALID_CHARACTER_NAME,
);
pub const INVALID_UNQUOTED_START: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_INVALID_UNQUOTED_START,
    translation::java::SNBT_PARSER_INVALID_UNQUOTED_START,
);
pub const EXPECTED_UNQUOTED_STRING: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_EXPECTED_UNQUOTED_STRING,
    translation::java::SNBT_PARSER_EXPECTED_UNQUOTED_STRING,
);
pub const INVALID_STRING_CONTENTS: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_INVALID_STRING_CONTENTS,
    translation::java::SNBT_PARSER_INVALID_STRING_CONTENTS,
);
pub const EXPECTED_BINARY_NUMERAL: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_EXPECTED_BINARY_NUMERAL,
    translation::java::SNBT_PARSER_EXPECTED_BINARY_NUMERAL,
);
pub const EXPECTED_DECIMAL_NUMERAL: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_EXPECTED_DECIMAL_NUMERAL,
    translation::java::SNBT_PARSER_EXPECTED_DECIMAL_NUMERAL,
);
pub const EXPECTED_HEX_NUMERAL: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_EXPECTED_HEX_NUMERAL,
    translation::java::SNBT_PARSER_EXPECTED_HEX_NUMERAL,
);
pub const EMPTY_KEY: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_EMPTY_KEY,
    translation::java::SNBT_PARSER_EMPTY_KEY,
);
pub const LEADING_ZERO_NOT_ALLOWED: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_LEADING_ZERO_NOT_ALLOWED,
    translation::java::SNBT_PARSER_LEADING_ZERO_NOT_ALLOWED,
);
pub const INFINITY_NOT_ALLOWED: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_INFINITY_NOT_ALLOWED,
    translation::java::SNBT_PARSER_INFINITY_NOT_ALLOWED,
);
pub const EXPECTED_NUMBER_OR_BOOLEAN: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_EXPECTED_NUMBER_OR_BOOLEAN,
    translation::java::SNBT_PARSER_EXPECTED_NUMBER_OR_BOOLEAN,
);
pub const EXPECTED_STRING_UUID: CommandErrorType<0> = CommandErrorType::new(
    translation::java::SNBT_PARSER_EXPECTED_STRING_UUID,
    translation::java::SNBT_PARSER_EXPECTED_STRING_UUID,
);

/// A failed parse that the grammar gave no error for, which it should never do.
const PARSING_FAILED_WITHOUT_ERRORS: CommandErrorType<0> = CommandErrorType::new(
    translation::java::COMMAND_FAILED,
    translation::java::COMMAND_FAILED,
);

/// Parses SNBT for commands.
pub struct SnbtParser;

impl SnbtParser {
    /// Parses one tag from the cursor of the reader and moves the cursor after it.
    pub fn parse_for_commands(reader: &mut StringReader) -> Result<NbtTag, CommandSyntaxError> {
        let mut grammar = Grammar::new(reader.string(), reader.cursor());
        let tag = grammar.parse();
        let cursor = grammar.cursor();
        let errors = grammar.into_errors();
        if let Some(tag) = tag {
            reader.set_cursor(cursor);
            return Ok(tag);
        }
        let context = CommandSyntaxErrorContext {
            input: reader.string().to_string(),
            cursor: errors.cursor,
        };
        Err(errors.error.map_or_else(
            || {
                tracing::error!(
                    "Failed to parse SNBT, while having zero errors to report (report this to Pumpkin): {}",
                    reader.string()
                );
                PARSING_FAILED_WITHOUT_ERRORS.create(reader)
            },
            |error| command_error(error, context),
        ))
    }

    /// Parses SNBT from the start of the builder, giving the suggestions that fix its errors.
    #[must_use]
    pub fn parse_for_suggestions(mut builder: SuggestionsBuilder) -> Suggestions {
        let mut grammar = Grammar::new(&builder.input, builder.start);
        let _ = grammar.parse();
        let errors = grammar.into_errors();
        if !errors.suggestions.is_empty() {
            builder = builder.create_offset(errors.cursor);
            for suggestion in &errors.suggestions {
                builder = builder.filter_and_suggest_one(suggestion.to_string());
            }
        }
        builder.build()
    }
}

#[expect(
    deprecated,
    reason = "the translation key comes from the grammar at run time"
)]
fn command_error(error: SnbtError, context: CommandSyntaxErrorContext) -> CommandSyntaxError {
    macro_rules! error_type {
        ($error:expr) => {
            (
                $error.java_translation_key,
                $error.bedrock_translation_key,
                &$error as &'static dyn AnyCommandErrorType,
            )
        };
    }
    let (java, bedrock, error_type) = match error.kind {
        SnbtErrorKind::LiteralIncorrect => error_type!(LITERAL_INCORRECT),
        SnbtErrorKind::TooDeep => error_type!(ERROR_DATA_TOO_DEEP),
        SnbtErrorKind::NumberParseFailure => error_type!(NUMBER_PARSE_FAILURE),
        SnbtErrorKind::UnderscoreNotAllowed => error_type!(UNDERSCORE_NOT_ALLOWED),
        SnbtErrorKind::ExpectedHexEscape => error_type!(EXPECTED_HEX_ESCAPE),
        SnbtErrorKind::ExpectedNonNegativeNumber => error_type!(EXPECTED_NON_NEGATIVE_NUMBER),
        SnbtErrorKind::InvalidArrayElementType => error_type!(INVALID_ARRAY_ELEMENT_TYPE),
        SnbtErrorKind::ExpectedIntegerType => error_type!(EXPECTED_INTEGER_TYPE),
        SnbtErrorKind::InvalidCodepoint => error_type!(INVALID_CODEPOINT),
        SnbtErrorKind::NoSuchOperation => error_type!(NO_SUCH_OPERATION),
        SnbtErrorKind::ExpectedFloatType => error_type!(EXPECTED_FLOAT_TYPE),
        SnbtErrorKind::InvalidCharacterName => error_type!(INVALID_CHARACTER_NAME),
        SnbtErrorKind::InvalidUnquotedStart => error_type!(INVALID_UNQUOTED_START),
        SnbtErrorKind::ExpectedUnquotedString => error_type!(EXPECTED_UNQUOTED_STRING),
        SnbtErrorKind::InvalidStringContents => error_type!(INVALID_STRING_CONTENTS),
        SnbtErrorKind::ExpectedBinaryNumeral => error_type!(EXPECTED_BINARY_NUMERAL),
        SnbtErrorKind::ExpectedDecimalNumeral => error_type!(EXPECTED_DECIMAL_NUMERAL),
        SnbtErrorKind::ExpectedHexNumeral => error_type!(EXPECTED_HEX_NUMERAL),
        SnbtErrorKind::EmptyKey => error_type!(EMPTY_KEY),
        SnbtErrorKind::LeadingZeroNotAllowed => error_type!(LEADING_ZERO_NOT_ALLOWED),
        SnbtErrorKind::InfinityNotAllowed => error_type!(INFINITY_NOT_ALLOWED),
        SnbtErrorKind::ExpectedNumberOrBoolean => error_type!(EXPECTED_NUMBER_OR_BOOLEAN),
        SnbtErrorKind::ExpectedStringUuid => error_type!(EXPECTED_STRING_UUID),
    };
    CommandSyntaxError {
        error_type,
        message: TextComponent::translate_cross(
            java,
            bedrock,
            error
                .arguments
                .into_iter()
                .map(TextComponent::text)
                .collect::<Vec<_>>(),
        ),
        context: Some(context),
    }
}
