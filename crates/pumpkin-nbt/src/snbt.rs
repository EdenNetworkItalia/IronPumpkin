//! SNBT text of a tag: the writer of vanilla `StringTagVisitor` (`Tag.toString`) and a reader for
//! its output and the usual hand-written forms.
//!
//! The reader does not accept hex and binary numerals, the `u` and `s` signedness suffixes,
//! builtin operations such as `bool(..)` and `\N{..}` string escapes. [`parse_snbt`] returns
//! `None` for them.

use std::fmt::Write;

use crate::compound::NbtCompound;
use crate::tag::NbtTag;

/// Deepest nesting that [`parse_snbt`] reads. It matches the NBT accounter depth of vanilla.
const MAX_DEPTH: usize = 512;

/// The text of a tag as `StringTagVisitor` writes it: compound keys sorted, no spaces.
#[must_use]
pub fn to_snbt(tag: &NbtTag) -> String {
    let mut out = String::new();
    write_tag(tag, &mut out);
    out
}

fn write_tag(tag: &NbtTag, out: &mut String) {
    // Writing to a `String` cannot fail.
    match tag {
        NbtTag::End => out.push_str("END"),
        NbtTag::Byte(value) => {
            let _ = write!(out, "{value}b");
        }
        NbtTag::Short(value) => {
            let _ = write!(out, "{value}s");
        }
        NbtTag::Int(value) => {
            let _ = write!(out, "{value}");
        }
        NbtTag::Long(value) => {
            let _ = write!(out, "{value}L");
        }
        NbtTag::Float(value) => {
            out.push_str(&java_float_string(*value));
            out.push('f');
        }
        NbtTag::Double(value) => {
            out.push_str(&java_double_string(*value));
            out.push('d');
        }
        NbtTag::ByteArray(values) => write_array(out, "B", values.iter(), "B"),
        NbtTag::IntArray(values) => write_array(out, "I", values.iter(), ""),
        NbtTag::LongArray(values) => write_array(out, "L", values.iter(), "L"),
        NbtTag::String(value) => quote_and_escape(value, out),
        NbtTag::List(values) => {
            out.push('[');
            for (index, value) in values.iter().enumerate() {
                if index != 0 {
                    out.push(',');
                }
                write_tag(value, out);
            }
            out.push(']');
        }
        NbtTag::Compound(compound) => write_compound(compound, out),
    }
}

fn write_array<T: std::fmt::Display>(
    out: &mut String,
    prefix: &str,
    values: impl Iterator<Item = T>,
    suffix: &str,
) {
    let _ = write!(out, "[{prefix};");
    for (index, value) in values.enumerate() {
        if index != 0 {
            out.push(',');
        }
        let _ = write!(out, "{value}{suffix}");
    }
    out.push(']');
}

fn write_compound(compound: &NbtCompound, out: &mut String) {
    let mut entries: Vec<_> = compound.child_tags.iter().collect();
    // Java compares strings by UTF-16 code unit.
    entries.sort_by(|a, b| a.0.encode_utf16().cmp(b.0.encode_utf16()));
    out.push('{');
    for (index, (key, value)) in entries.into_iter().enumerate() {
        if index != 0 {
            out.push(',');
        }
        if is_unquoted_key(key) {
            out.push_str(key);
        } else {
            quote_and_escape(key, out);
        }
        out.push(':');
        write_tag(value, out);
    }
    out.push('}');
}

/// `StringTagVisitor.UNQUOTED_KEY_MATCH`, and not a boolean literal.
fn is_unquoted_key(key: &str) -> bool {
    if key.eq_ignore_ascii_case("true") || key.eq_ignore_ascii_case("false") {
        return false;
    }
    let mut chars = key.chars().peekable();
    let mut first = 0;
    while chars
        .next_if(|c| c.is_ascii_alphabetic() || matches!(c, '.' | '_'))
        .is_some()
    {
        first += 1;
    }
    first > 0 && chars.all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
}

/// `StringTag.quoteAndEscape`: the quote is the one that the text does not hold, and `"` when
/// it holds none or both.
fn quote_and_escape(text: &str, out: &mut String) {
    let mut quote = None;
    let mut body = String::with_capacity(text.len());
    for c in text.chars() {
        match c {
            '\\' => body.push_str("\\\\"),
            '"' | '\'' => {
                let quote = *quote.get_or_insert(if c == '"' { '\'' } else { '"' });
                if quote == c {
                    body.push('\\');
                }
                body.push(c);
            }
            '\u{8}' => body.push_str("\\b"),
            '\t' => body.push_str("\\t"),
            '\n' => body.push_str("\\n"),
            '\u{c}' => body.push_str("\\f"),
            '\r' => body.push_str("\\r"),
            c if c < ' ' => {
                let _ = write!(body, "\\x{:02X}", c as u32);
            }
            c => body.push(c),
        }
    }
    let quote = quote.unwrap_or('"');
    out.push(quote);
    out.push_str(&body);
    out.push(quote);
}

/// `Double.toString`.
fn java_double_string(value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value < 0.0 { "-Infinity" } else { "Infinity" }.to_owned();
    }
    let (digits, exponent) = java_digits(&format!("{:e}", value.abs()), value, |text| {
        text.parse::<f64>().is_ok_and(|parsed| parsed == value.abs())
    });
    java_decimal(&digits, exponent, value == 0.0, value.is_sign_negative())
}

/// `Float.toString`.
fn java_float_string(value: f32) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value < 0.0 { "-Infinity" } else { "Infinity" }.to_owned();
    }
    let (digits, exponent) = java_digits(
        &format!("{:e}", value.abs()),
        f64::from(value),
        |text| text.parse::<f32>().is_ok_and(|parsed| parsed == value.abs()),
    );
    java_decimal(&digits, exponent, value == 0.0, value.is_sign_negative())
}

/// The digits and the exponent of the decimal that `Double.toString` and `Float.toString` select
/// (JDK 19 and later): of the decimals with the fewest digits that read back as the value, and
/// with at least two digits, the one closest to the exact value, a tie going to the even digit.
/// `shortest` is the `{:e}` text of the value, which has the fewest digits but not always the
/// closest or the even ones.
fn java_digits(shortest: &str, value: f64, reads_back: impl Fn(&str) -> bool) -> (String, i32) {
    let (digits, exponent) = split_scientific(shortest);
    if value == 0.0 {
        return (digits, exponent);
    }
    let len = digits.len().max(2);
    // 800 digits hold the exact value of every double.
    let (exact, exact_exponent) = split_scientific(&format!("{:.800e}", value.abs()));
    let (floor, rest) = exact.split_at(len);
    let ceil = increment(floor);
    let ceil_exponent = exact_exponent + i32::from(ceil.len() > len);
    let floor = (floor.to_owned(), exact_exponent);
    let ceil = (ceil[..len].to_owned(), ceil_exponent);
    let half = rest.as_bytes()[0].cmp(&b'5').then_with(|| {
        if rest[1..].bytes().any(|digit| digit != b'0') {
            std::cmp::Ordering::Greater
        } else {
            std::cmp::Ordering::Equal
        }
    });
    let floor_is_even = (floor.0.as_bytes()[len - 1] - b'0') % 2 == 0;
    let candidates = match half {
        std::cmp::Ordering::Less => [floor, ceil],
        std::cmp::Ordering::Greater => [ceil, floor],
        std::cmp::Ordering::Equal if floor_is_even => [floor, ceil],
        std::cmp::Ordering::Equal => [ceil, floor],
    };
    candidates
        .into_iter()
        .find(|(digits, exponent)| reads_back(&format!("0.{digits}e{}", exponent + 1)))
        .unwrap_or((digits, exponent))
}

/// The digits and the exponent of a `{:e}` text, without its sign.
fn split_scientific(text: &str) -> (String, i32) {
    let unsigned = text.trim_start_matches('-');
    let (mantissa, exponent) = unsigned.split_once('e').unwrap_or((unsigned, "0"));
    let digits = mantissa.chars().filter(char::is_ascii_digit).collect();
    (digits, exponent.parse().unwrap_or(0))
}

/// A string of decimal digits plus one in its last place, one digit longer on a carry out.
fn increment(digits: &str) -> String {
    let mut bytes = digits.as_bytes().to_vec();
    for digit in bytes.iter_mut().rev() {
        if *digit == b'9' {
            *digit = b'0';
        } else {
            *digit += 1;
            return String::from_utf8(bytes).unwrap_or_default();
        }
    }
    bytes.insert(0, b'1');
    String::from_utf8(bytes).unwrap_or_default()
}

/// Lays out the digits of a finite number as Java does: plain decimal from 1e-3 up to 1e7,
/// computerized scientific notation outside.
fn java_decimal(digits: &str, exponent: i32, zero: bool, negative: bool) -> String {
    let sign = if negative { "-" } else { "" };
    if zero {
        return format!("{sign}0.0");
    }
    let digits = digits.trim_end_matches('0');
    let digits = if digits.is_empty() { "0" } else { digits };
    if (-3..7).contains(&exponent) {
        if exponent >= 0 {
            let whole_len = exponent as usize + 1;
            let padded = format!("{digits:0<whole_len$}");
            let (whole, fraction) = padded.split_at(whole_len);
            let fraction = if fraction.is_empty() { "0" } else { fraction };
            format!("{sign}{whole}.{fraction}")
        } else {
            let zeros = "0".repeat(exponent.unsigned_abs() as usize - 1);
            format!("{sign}0.{zeros}{digits}")
        }
    } else {
        let (first, rest) = digits.split_at(1);
        let rest = if rest.is_empty() { "0" } else { rest };
        format!("{sign}{first}.{rest}E{exponent}")
    }
}

/// Reads the SNBT text of one tag, or `None` for text that is not SNBT or uses syntax that this
/// reader does not support.
#[must_use]
pub fn parse_snbt(text: &str) -> Option<NbtTag> {
    let mut reader = Reader { text, pos: 0 };
    let tag = reader.value(0)?;
    reader.skip_whitespace();
    (reader.pos == text.len()).then_some(tag)
}

struct Reader<'a> {
    text: &'a str,
    pos: usize,
}

impl Reader<'_> {
    fn peek(&self) -> Option<char> {
        self.text[self.pos..].chars().next()
    }

    fn bump(&mut self) -> Option<char> {
        let c = self.peek()?;
        self.pos += c.len_utf8();
        Some(c)
    }

    fn skip_whitespace(&mut self) {
        while self.peek().is_some_and(char::is_whitespace) {
            self.bump();
        }
    }

    fn eat(&mut self, expected: char) -> bool {
        self.skip_whitespace();
        if self.peek() == Some(expected) {
            self.bump();
            true
        } else {
            false
        }
    }

    fn value(&mut self, depth: usize) -> Option<NbtTag> {
        if depth > MAX_DEPTH {
            return None;
        }
        self.skip_whitespace();
        match self.peek()? {
            '{' => {
                self.bump();
                self.compound(depth)
            }
            '[' => {
                self.bump();
                self.list(depth)
            }
            '"' | '\'' => self.quoted().map(|text| NbtTag::String(text.into())),
            _ => {
                let token = self.unquoted()?;
                atom(token)
            }
        }
    }

    fn compound(&mut self, depth: usize) -> Option<NbtTag> {
        let mut compound = NbtCompound::new();
        loop {
            if self.eat('}') {
                return Some(NbtTag::Compound(compound));
            }
            self.skip_whitespace();
            let key = match self.peek()? {
                '"' | '\'' => self.quoted()?,
                _ => self.unquoted()?.to_owned(),
            };
            if key.is_empty() || !self.eat(':') {
                return None;
            }
            let value = self.value(depth + 1)?;
            compound.put(&key, value);
            if !self.eat(',') {
                return self.eat('}').then_some(NbtTag::Compound(compound));
            }
        }
    }

    fn list(&mut self, depth: usize) -> Option<NbtTag> {
        self.skip_whitespace();
        let rest = &self.text[self.pos..];
        for (prefix, kind) in [("B;", b'B'), ("I;", b'I'), ("L;", b'L')] {
            if rest.starts_with(prefix) {
                self.pos += prefix.len();
                return self.array(kind);
            }
        }
        let mut values = Vec::new();
        loop {
            if self.eat(']') {
                return Some(NbtTag::List(values));
            }
            values.push(self.value(depth + 1)?);
            if !self.eat(',') {
                return self.eat(']').then_some(NbtTag::List(values));
            }
        }
    }

    fn array(&mut self, kind: u8) -> Option<NbtTag> {
        let mut values = Vec::new();
        loop {
            if self.eat(']') {
                break;
            }
            self.skip_whitespace();
            let token = self.unquoted()?;
            values.push(array_element(token, kind)?);
            if !self.eat(',') {
                if self.eat(']') {
                    break;
                }
                return None;
            }
        }
        Some(match kind {
            b'B' => NbtTag::ByteArray(values.iter().map(|v| *v as i8).collect()),
            b'I' => NbtTag::IntArray(values.iter().map(|v| *v as i32).collect()),
            _ => NbtTag::LongArray(values),
        })
    }

    /// A run of the characters that SNBT allows in an unquoted string.
    fn unquoted(&mut self) -> Option<&str> {
        let start = self.pos;
        while self
            .peek()
            .is_some_and(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | '+' | '-'))
        {
            self.bump();
        }
        (self.pos > start).then(|| &self.text[start..self.pos])
    }

    fn quoted(&mut self) -> Option<String> {
        let quote = self.bump()?;
        let mut out = String::new();
        loop {
            let c = self.bump()?;
            if c == quote {
                return Some(out);
            }
            if c != '\\' {
                out.push(c);
                continue;
            }
            match self.bump()? {
                'b' => out.push('\u{8}'),
                's' => out.push(' '),
                't' => out.push('\t'),
                'n' => out.push('\n'),
                'f' => out.push('\u{c}'),
                'r' => out.push('\r'),
                escaped @ ('\\' | '\'' | '"') => out.push(escaped),
                'x' => out.push(self.hex_escape(2)?),
                'u' => out.push(self.hex_escape(4)?),
                'U' => out.push(self.hex_escape(8)?),
                _ => return None,
            }
        }
    }

    fn hex_escape(&mut self, len: usize) -> Option<char> {
        let digits = self.text.get(self.pos..self.pos + len)?;
        self.pos += len;
        char::from_u32(u32::from_str_radix(digits, 16).ok()?)
    }
}

/// An unquoted token: a number, a boolean or a string.
fn atom(token: &str) -> Option<NbtTag> {
    if token.starts_with(|c: char| c.is_ascii_digit() || matches!(c, '+' | '-' | '.')) {
        return number(token);
    }
    Some(if token.eq_ignore_ascii_case("true") {
        NbtTag::Byte(1)
    } else if token.eq_ignore_ascii_case("false") {
        NbtTag::Byte(0)
    } else {
        NbtTag::String(token.into())
    })
}

fn number(token: &str) -> Option<NbtTag> {
    let last = token.chars().next_back()?;
    let has_float_syntax = token.contains(['.', 'e', 'E']);
    if has_float_syntax || matches!(last, 'f' | 'F' | 'd' | 'D') {
        let (body, double) = match last {
            'f' | 'F' => (&token[..token.len() - 1], false),
            'd' | 'D' => (&token[..token.len() - 1], true),
            _ => (token, true),
        };
        if !is_decimal_float(body) {
            return None;
        }
        return if double {
            let value: f64 = body.parse().ok()?;
            value.is_finite().then_some(NbtTag::Double(value))
        } else {
            let value: f32 = body.parse().ok()?;
            value.is_finite().then_some(NbtTag::Float(value))
        };
    }
    let (digits, kind) = match last {
        'b' | 'B' => (&token[..token.len() - 1], b'b'),
        's' | 'S' => (&token[..token.len() - 1], b's'),
        'l' | 'L' => (&token[..token.len() - 1], b'l'),
        _ => (token, b'i'),
    };
    if !is_decimal_integer(digits) {
        return None;
    }
    let value: i64 = digits.parse().ok()?;
    match kind {
        b'b' => i8::try_from(value).ok().map(NbtTag::Byte),
        b's' => i16::try_from(value).ok().map(NbtTag::Short),
        b'l' => Some(NbtTag::Long(value)),
        _ => i32::try_from(value).ok().map(NbtTag::Int),
    }
}

/// An array element: an integer with no suffix or the suffix of the array, in its range.
fn array_element(token: &str, kind: u8) -> Option<i64> {
    let (digits, range) = match (kind, token.chars().next_back()?) {
        (b'B', 'b' | 'B') => (
            &token[..token.len() - 1],
            i64::from(i8::MIN)..=i64::from(i8::MAX),
        ),
        (b'L', 'l' | 'L') => (&token[..token.len() - 1], i64::MIN..=i64::MAX),
        (b'I', 'i' | 'I') => (
            &token[..token.len() - 1],
            i64::from(i32::MIN)..=i64::from(i32::MAX),
        ),
        (b'B', _) => (token, i64::from(i8::MIN)..=i64::from(i8::MAX)),
        (b'I', _) => (token, i64::from(i32::MIN)..=i64::from(i32::MAX)),
        _ => (token, i64::MIN..=i64::MAX),
    };
    if !is_decimal_integer(digits) {
        return None;
    }
    let value: i64 = digits.parse().ok()?;
    range.contains(&value).then_some(value)
}

fn is_decimal_integer(text: &str) -> bool {
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    !digits.is_empty() && digits.bytes().all(|b| b.is_ascii_digit())
}

/// `[+-]? (digits '.' digits? | '.' digits | digits) ([eE] [+-]? digits)?`
fn is_decimal_float(text: &str) -> bool {
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let (mantissa, exponent) = match unsigned.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => (mantissa, Some(exponent)),
        None => (unsigned, None),
    };
    if exponent.is_some_and(|exponent| !is_decimal_integer(exponent)) {
        return false;
    }
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = |part: &str| part.bytes().all(|b| b.is_ascii_digit());
    digits(whole) && digits(fraction) && !(whole.is_empty() && fraction.is_empty())
}

#[cfg(test)]
mod tests {
    use super::*;

    fn compound(entries: Vec<(&str, NbtTag)>) -> NbtTag {
        let mut compound = NbtCompound::new();
        for (key, value) in entries {
            compound.put(key, value);
        }
        NbtTag::Compound(compound)
    }

    /// The expected text follows `StringTagVisitor` and `Double.toString`/`Float.toString`.
    #[test]
    fn writes_what_string_tag_visitor_writes() {
        let tag = compound(vec![
            ("b", NbtTag::Byte(-3)),
            ("s", NbtTag::Short(300)),
            ("i", NbtTag::Int(7)),
            ("l", NbtTag::Long(1 << 40)),
            ("f", NbtTag::Float(1.5)),
            ("d", NbtTag::Double(0.25)),
            ("bytes", NbtTag::ByteArray(vec![1, -2].into())),
            ("ints", NbtTag::IntArray(vec![1, 2])),
            ("longs", NbtTag::LongArray(vec![5])),
            ("list", NbtTag::List(vec![NbtTag::Int(1), NbtTag::Int(2)])),
            ("text", NbtTag::String("it's".into())),
            ("minecraft:key", NbtTag::Byte(1)),
            ("true", NbtTag::Byte(0)),
            ("a.b_c-d", compound(vec![])),
        ]);
        assert_eq!(
            to_snbt(&tag),
            concat!(
                r#"{a.b_c-d:{},b:-3b,bytes:[B;1B,-2B],d:0.25d,f:1.5f,i:7,ints:[I;1,2],"#,
                r#"l:1099511627776L,list:[1,2],longs:[L;5L],"minecraft:key":1b,s:300s,"#,
                r#"text:"it's","true":0b}"#
            )
        );
    }

    #[test]
    fn writes_numbers_like_java() {
        let double = |value: f64| to_snbt(&NbtTag::Double(value));
        assert_eq!(double(1.0), "1.0d");
        assert_eq!(double(-0.0), "-0.0d");
        assert_eq!(double(0.001), "0.001d");
        assert_eq!(double(0.000_123), "1.23E-4d");
        assert_eq!(double(1234567.0), "1234567.0d");
        assert_eq!(double(12_345_678.0), "1.2345678E7d");
        assert_eq!(double(1e21), "1.0E21d");
        assert_eq!(double(100.0), "100.0d");
        assert!(double(f64::NAN).starts_with("NaN"));
        let float = |value: f32| to_snbt(&NbtTag::Float(value));
        assert_eq!(float(0.1), "0.1f");
        assert_eq!(float(3.0e10), "3.0E10f");
        assert_eq!(float(-2.5), "-2.5f");
    }

    /// Each line of the fixture is a float (`f`) or a double (`d`) by its bits in hex, then the
    /// text of `Float.toString` or `Double.toString` as the JVM of the vanilla 26.3 server
    /// (Java 25) prints it. The values cover subnormals, decimal ties, the range limits, powers
    /// of ten, `Infinity`, `NaN` and random bits. A finite value reads back as the same bits.
    #[test]
    fn writes_numbers_like_java_to_string() {
        for line in include_str!("snbt_java_numbers.txt").lines() {
            let mut fields = line.split(' ');
            let (kind, bits, java) = (fields.next(), fields.next(), fields.next());
            let (Some(kind), Some(bits), Some(java)) = (kind, bits, java) else {
                panic!("bad fixture line {line}");
            };
            let (tag, suffix) = if kind == "f" {
                let bits = u32::from_str_radix(bits, 16).unwrap();
                (NbtTag::Float(f32::from_bits(bits)), 'f')
            } else {
                let bits = u64::from_str_radix(bits, 16).unwrap();
                (NbtTag::Double(f64::from_bits(bits)), 'd')
            };
            let text = to_snbt(&tag);
            assert_eq!(text, format!("{java}{suffix}"), "{line}");
            let finite = match tag {
                NbtTag::Float(value) => value.is_finite(),
                NbtTag::Double(value) => value.is_finite(),
                _ => false,
            };
            if finite {
                let read = parse_snbt(&text);
                let same_bits = match (&read, &tag) {
                    (Some(NbtTag::Float(a)), NbtTag::Float(b)) => a.to_bits() == b.to_bits(),
                    (Some(NbtTag::Double(a)), NbtTag::Double(b)) => a.to_bits() == b.to_bits(),
                    _ => false,
                };
                assert!(same_bits, "{line} read back as {read:?}");
            }
        }
    }

    #[test]
    fn quotes_with_the_quote_that_the_text_lacks() {
        let text = |value: &str| to_snbt(&NbtTag::String(value.into()));
        assert_eq!(text("plain"), r#""plain""#);
        assert_eq!(text(r#"say "hi""#), r#"'say "hi"'"#);
        assert_eq!(text("it's"), r#""it's""#);
        assert_eq!(text(r#"both ' and ""#), r#""both ' and \"""#);
        assert_eq!(text("a\\b\n\u{1}"), r#""a\\b\n\x01""#);
    }

    #[test]
    fn reads_what_it_writes() {
        let tag = compound(vec![
            ("b", NbtTag::Byte(-3)),
            ("f", NbtTag::Float(0.1)),
            ("d", NbtTag::Double(1.0e-7)),
            ("l", NbtTag::Long(-9)),
            ("bytes", NbtTag::ByteArray(vec![1, -2].into())),
            ("ints", NbtTag::IntArray(vec![-1, 2])),
            ("longs", NbtTag::LongArray(vec![5, 6])),
            (
                "list",
                NbtTag::List(vec![compound(vec![("x", NbtTag::Int(1))])]),
            ),
            ("text", NbtTag::String("it's \"q\"\n".into())),
            ("empty", NbtTag::String("".into())),
            ("minecraft:key", NbtTag::Short(2)),
        ]);
        assert_eq!(parse_snbt(&to_snbt(&tag)), Some(tag));
    }

    #[test]
    fn reads_hand_written_forms() {
        let expected = compound(vec![
            ("a", NbtTag::Byte(1)),
            ("b", NbtTag::Int(5)),
            ("c", NbtTag::Double(2.5)),
            ("d", NbtTag::String("word".into())),
            ("e", NbtTag::List(vec![NbtTag::Long(1), NbtTag::Long(2)])),
        ]);
        assert_eq!(
            parse_snbt(" { a : TRUE , b:5, \"c\": 2.5, d: word, e: [1L, 2l,], } "),
            Some(expected)
        );
    }

    #[test]
    fn rejects_what_it_does_not_read() {
        for text in [
            "",
            "{",
            "{a}",
            "{a:}",
            "{:1}",
            "{a:1}x",
            "[1,",
            "{a:0x10}",
            "{a:300b}",
            "{a:99999999999}",
            "{a:1.5l}",
            "[B;1.5]",
            "{a:'x}",
        ] {
            assert_eq!(parse_snbt(text), None, "{text}");
        }
    }
}
