use std::cell::Cell;
use std::fmt::{Display, Formatter, LowerExp};

use pumpkin_nbt::tag::NbtTag;
use serde::{Serialize, Serializer};

thread_local! {
    static FROM_NBT: Cell<bool> = const { Cell::new(false) };
}

/// Runs `read` for a text that comes from NBT, where each number has its type.
pub(super) fn from_nbt<T>(read: impl FnOnce() -> T) -> T {
    struct Restore(bool);
    impl Drop for Restore {
        fn drop(&mut self) {
            FROM_NBT.set(self.0);
        }
    }
    let _outer = Restore(FROM_NBT.replace(true));
    read()
}

/// A number or a flag as a translation argument (`TranslatableContents.isAllowedPrimitiveArgument`).
/// It keeps its type, which is part of the saved form and of the component hash.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum TextNumber {
    Boolean(bool),
    Byte(i8),
    Short(i16),
    Int(i32),
    Long(i64),
    /// The bits of the value, as `Float.equals` compares them.
    Float(u32),
    /// The bits of the value, as `Double.equals` compares them.
    Double(u64),
}

impl TextNumber {
    /// An integer of an NBT `long`, or of JSON, where `JsonOps` takes the smallest type.
    pub(super) fn integer(value: i64) -> Self {
        if FROM_NBT.get() {
            return Self::Long(value);
        }
        i8::try_from(value)
            .map(Self::Byte)
            .or_else(|_| i16::try_from(value).map(Self::Short))
            .or_else(|_| i32::try_from(value).map(Self::Int))
            .unwrap_or(Self::Long(value))
    }

    /// A number of an NBT `double`, or of JSON, where `JsonOps` takes the smallest type that holds
    /// the value.
    pub(super) fn decimal(value: f64) -> Self {
        if FROM_NBT.get() {
            return Self::Double(value.to_bits());
        }
        #[expect(
            clippy::cast_possible_truncation,
            reason = "the round trip checks the value"
        )]
        let (integer, single) = (value as i64, value as f32);
        #[expect(
            clippy::cast_precision_loss,
            reason = "the round trip checks the value"
        )]
        if integer as f64 == value && integer != i64::MAX {
            Self::integer(integer)
        } else if f64::from(single) == value {
            Self::Float(single.to_bits())
        } else {
            Self::Double(value.to_bits())
        }
    }

    pub(super) const fn to_nbt(self) -> NbtTag {
        match self {
            Self::Boolean(value) => NbtTag::Byte(value as i8),
            Self::Byte(value) => NbtTag::Byte(value),
            Self::Short(value) => NbtTag::Short(value),
            Self::Int(value) => NbtTag::Int(value),
            Self::Long(value) => NbtTag::Long(value),
            Self::Float(bits) => NbtTag::Float(f32::from_bits(bits)),
            Self::Double(bits) => NbtTag::Double(f64::from_bits(bits)),
        }
    }

    pub(super) fn to_json(self) -> serde_json::Value {
        serde_json::to_value(self).unwrap_or_default()
    }
}

/// Java `Float.toString` and `Double.toString`: `6.0`, `1.0E21`.
fn java_decimal<F: Display + LowerExp>(v: F, value: f64) -> String {
    if value.is_nan() {
        return "NaN".to_owned();
    }
    if value.is_infinite() {
        return if value > 0.0 { "Infinity" } else { "-Infinity" }.to_owned();
    }
    let magnitude = value.abs();
    if magnitude == 0.0 || (1e-3..1e7).contains(&magnitude) {
        let plain = v.to_string();
        return if plain.contains('.') {
            plain
        } else {
            plain + ".0"
        };
    }
    let scientific = format!("{v:e}");
    let (mantissa, exponent) = scientific.split_once('e').unwrap_or((&scientific, "0"));
    let point = if mantissa.contains('.') { "" } else { ".0" };
    format!("{mantissa}{point}E{exponent}")
}

/// The text of the argument, as `TranslatableContents.getArgument` renders it.
impl Display for TextNumber {
    fn fmt(&self, f: &mut Formatter<'_>) -> std::fmt::Result {
        match *self {
            Self::Boolean(value) => write!(f, "{value}"),
            Self::Byte(value) => write!(f, "{value}"),
            Self::Short(value) => write!(f, "{value}"),
            Self::Int(value) => write!(f, "{value}"),
            Self::Long(value) => write!(f, "{value}"),
            Self::Float(bits) => {
                let value = f32::from_bits(bits);
                f.write_str(&java_decimal(value, value.into()))
            }
            Self::Double(bits) => {
                let value = f64::from_bits(bits);
                f.write_str(&java_decimal(value, value))
            }
        }
    }
}

impl Serialize for TextNumber {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        match *self {
            Self::Boolean(value) => serializer.serialize_bool(value),
            Self::Byte(value) => serializer.serialize_i8(value),
            Self::Short(value) => serializer.serialize_i16(value),
            Self::Int(value) => serializer.serialize_i32(value),
            Self::Long(value) => serializer.serialize_i64(value),
            Self::Float(bits) if f32::from_bits(bits).is_finite() => {
                serializer.serialize_f32(f32::from_bits(bits))
            }
            Self::Double(bits) if f64::from_bits(bits).is_finite() => {
                serializer.serialize_f64(f64::from_bits(bits))
            }
            // JSON has no such number.
            Self::Float(_) | Self::Double(_) => serializer.collect_str(self),
        }
    }
}
