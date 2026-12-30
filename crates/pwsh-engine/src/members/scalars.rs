//! Scalar members use CLR type identity for comparisons, and IConvertible
//! semantics (which differ from PowerShell casts) for explicit conversions.
use super::invoke::compare;
use super::invoke::conversion_error;
use super::invoke::integer_format;
use super::invoke::integer_width;
use super::*;
use crate::data;
use crate::data::Argument as _;
use crate::members::catalog::Operation as Op;
use pwsh_runtime::DateTime;
use pwsh_runtime::DateTimeKind;
use pwsh_runtime::Output;

mod conversion;
mod date;
mod format;
pub(super) use format::Culture;

struct Call<'a> {
    method: Op,
    span: Span,
    bound: bool,
    exception: &'a dyn Fn(&'static str, String) -> Error,
}

impl Call<'_> {
    fn parameter<'a>(&self, index: usize, name: &'a str) -> &'a str {
        if !self.bound {
            name
        } else if index == 0 {
            "0"
        } else {
            "1"
        }
    }
    fn count_error(&self, count: usize) -> Error {
        Error::Invocation {
            span: self.span,
            id: "MethodCountCouldNotFindBest",
            message: format!(
                r#"Cannot find an overload for "{}" and the argument count: "{count}"."#,
                self.method
            ),
        }
    }
    fn invalid_argument(&self, name: &str, text: &str, target: &str, reason: &str) -> Error {
        Error::Invocation {
            span: self.span,
            id: "MethodArgumentConversionInvalidCastArgument",
            message: format!(
                r#"Cannot convert argument "{name}", with value: "{text}", for "{}" to type "System.{target}": "{reason}""#,
                self.method
            ),
        }
    }
}

/// Implicit PowerShell conversion uses the invariant general pattern
/// (Gregorian MM/dd/yyyy HH:mm:ss) regardless of the current culture.
pub(crate) fn date_string(date: DateTime) -> Option<String> {
    let seconds = date.ticks() / 10_000_000;
    let (year, month, day) = format::Culture::lookup("", 'N')?
        .calendar
        .components(seconds / 86400)?;
    let hour = seconds / 3600 % 24;
    let minute = seconds / 60 % 60;
    let second = seconds % 60;
    Some(format!(
        "{month:02}/{day:02}/{year:04} {hour:02}:{minute:02}:{second:02}"
    ))
}

fn member(value: &Value) -> Option<i32> {
    match value {
        Value::Enum(n @ EnumValue::PSMemberTypes(_)) => Some(n.bits()),
        _ => None,
    }
}

fn code(value: &Value) -> Option<pwsh_runtime::enums::TypeCode> {
    use pwsh_runtime::enums::TypeCode;
    Some(match value {
        Value::Boolean(_) => TypeCode::Boolean,
        Value::Char(_) => TypeCode::Char,
        Value::SByte(_) => TypeCode::SByte,
        Value::Byte(_) => TypeCode::Byte,
        Value::Int16(_) => TypeCode::Int16,
        Value::UInt16(_) => TypeCode::UInt16,
        Value::Int32(_) | Value::Enum(EnumValue::PSMemberTypes(_)) => TypeCode::Int32,
        Value::UInt32(_) => TypeCode::UInt32,
        Value::Int64(_) => TypeCode::Int64,
        Value::UInt64(_) => TypeCode::UInt64,
        Value::Single(_) => TypeCode::Single,
        Value::Double(_) => TypeCode::Double,
        Value::Decimal(_) => TypeCode::Decimal,
        Value::DateTime(_) => TypeCode::DateTime,
        Value::String(_) | Value::Utf16(_) => TypeCode::String,
        _ => return None,
    })
}

pub(super) fn hash(value: &Value) -> Option<i32> {
    Some(match value {
        Value::Boolean(b) => i32::from(*b),
        _ if let Some(bits) = member(value) => bits,
        Value::Char(n) => (u32::from(*n) * 65537) as i32,
        Value::Single(f) => {
            if f.is_nan() {
                f32::INFINITY.to_bits() as i32
            } else if *f == 0.0 {
                0
            } else {
                f.to_bits() as i32
            }
        }
        Value::Double(f) => {
            let bits = if f.is_nan() {
                f64::INFINITY.to_bits()
            } else if *f == 0.0 {
                0
            } else {
                f.to_bits()
            };
            (bits ^ (bits >> 32)) as i32
        }
        Value::Decimal(d) => {
            let mut n = d.magnitude();
            if n == 0 {
                return Some(0);
            }
            let mut scale = d.scale();
            while scale != 0 && n.is_multiple_of(10) {
                n /= 10;
                scale -= 1;
            }
            let flags = (u32::from(d.negative) << 31) | (u32::from(scale) << 16);
            ((n as u32) ^ ((n >> 32) as u32) ^ ((n >> 64) as u32) ^ flags) as i32
        }
        _ => {
            let n = data::integer(value)?;
            if integer_width(value)? == 8 {
                (n ^ (n >> 32)) as i32
            } else {
                n as i32
            }
        }
    })
}

// The binary floating-point interfaces expose the unbiased exponent and
// unsigned significand, including the implicit leading bit of normal values.
struct Parts {
    exponent: i16,
    exponent_bytes: usize,
    significand: u128,
    bits: usize,
    bytes: usize,
}
fn parts(value: &Value) -> Option<Parts> {
    Some(match value {
        Value::Single(f) => {
            let n = f.to_bits();
            let biased = (n >> 23) & 255;
            Parts {
                exponent: (biased as i16 - 127) as i8 as i16,
                exponent_bytes: 1,
                significand: u128::from(n & 0x7fffff | (u32::from(biased != 0) << 23)),
                bits: 24,
                bytes: 4,
            }
        }
        Value::Double(f) => {
            let n = f.to_bits();
            let biased = (n >> 52) & 2047;
            Parts {
                exponent: biased as i16 - 1023,
                exponent_bytes: 2,
                significand: u128::from(n & ((1 << 52) - 1) | (u64::from(biased != 0) << 52)),
                bits: 53,
                bytes: 8,
            }
        }
        Value::Decimal(d) => Parts {
            exponent: 95 - i16::from(d.scale()),
            exponent_bytes: 1,
            significand: d.magnitude(),
            bits: 96,
            bytes: 12,
        },
        _ => return None,
    })
}
fn shortest(n: i128) -> i32 {
    if n < 0 {
        129 - n.leading_ones() as i32
    } else {
        128 - n.leading_zeros() as i32
    }
}

pub(super) fn write_bytes(receiver: &Value, method: Op) -> Option<Vec<u8>> {
    let (bits, width) = if let Some(p) = parts(receiver) {
        if matches!(
            method,
            Op::WriteExponentBigEndian
                | Op::WriteExponentLittleEndian
                | Op::TryWriteExponentBigEndian
                | Op::TryWriteExponentLittleEndian
        ) {
            (p.exponent as u128, p.exponent_bytes)
        } else {
            (p.significand, p.bytes)
        }
    } else {
        (
            data::integer(receiver)? as u128,
            integer_width(receiver)? as usize,
        )
    };
    let mut bytes = bits.to_le_bytes()[..width].to_vec();
    if matches!(
        method,
        Op::WriteExponentBigEndian
            | Op::WriteSignificandBigEndian
            | Op::WriteBigEndian
            | Op::TryWriteExponentBigEndian
            | Op::TryWriteSignificandBigEndian
            | Op::TryWriteBigEndian
    ) {
        bytes.reverse()
    }
    Some(bytes)
}

fn char_equals(
    frame: &mut Frame<'_>,
    left: u16,
    other: &Value,
    comparison: &Value,
    call: &Call<'_>,
) -> Result<bool, Error> {
    let Ok(Value::Char(right)) = data::convert(frame, "Char", other.clone(), call.span) else {
        return Err(conversion_error(
            other,
            "Char",
            "Equals",
            call.parameter(0, "other"),
            call.span,
        ));
    };
    use pwsh_runtime::enums::NativeEnum;
    use pwsh_runtime::enums::StringComparison;
    let mode = match comparison {
        Value::String(s) => StringComparison::named(s)
            .map(NativeEnum::bits)
            .or_else(|| s.parse().ok()),
        _ => comparison.integer_as::<i32>(),
    };
    let Some(mode) = mode.and_then(|n| StringComparison::try_from(n).ok()) else {
        let text = data::scalar_string(comparison).unwrap_or_default();
        let reason = if mode.is_some() {
            format!(
                r#"Cannot convert value "{text}" to type "System.StringComparison" due to enumeration values that are not valid. Specify one of the following enumeration values and try again. The possible enumeration values are "{}"."#,
                StringComparison::NAMES.join(",")
            )
        } else {
            format!(
                "Cannot convert value \"{text}\" to type \"System.StringComparison\". Error: \"Unable to match the identifier name {text} to a valid enumerator name. Specify one of the following enumerator names and try again:\n{}\"",
                StringComparison::NAMES.join(", ")
            )
        };
        return Err(call.invalid_argument(
            call.parameter(1, "comparisonType"),
            &text,
            "StringComparison",
            &reason,
        ));
    };
    if left == right {
        return Ok(true);
    }
    let (Some(a), Some(b)) = (char::from_u32(left.into()), char::from_u32(right.into())) else {
        return Ok(false);
    };
    Ok(strings::compare_strings(&a.to_string(), &b.to_string(), mode).is_eq())
}

pub(super) fn invoke(
    frame: &mut Frame<'_>,
    receiver: &Value,
    method: Op,
    args: &[Value],
    span: Span,
    exception: &dyn Fn(&'static str, String) -> Error,
    bound: bool,
) -> Result<Output, Error> {
    let call = Call {
        method,
        span,
        bound,
        exception,
    };
    let missing = || call.count_error(args.len());
    let result = match (method, args) {
        (Op::GetTypeCode, []) => Value::from(code(receiver).ok_or_else(missing)?),
        (Op::GetHashCode, []) => Value::Int32(hash(receiver).ok_or_else(missing)?),
        (Op::Equals, [other]) => Value::Boolean(receiver.clr_equals(other)),
        (Op::Equals, [other, mode]) if let Value::Char(c) = receiver => {
            Value::Boolean(char_equals(frame, *c, other, mode, &call)?)
        }
        (Op::HasFlag, [other]) if let Some(bits) = member(receiver) => match other {
            _ if let Some(flag) = member(other) => Value::Boolean(bits & flag == flag),
            Value::Enum(..) => {
                return Err(exception(
                    "ArgumentException",
                    format!(
                        "The argument type, '{}', is not the same as the enum type 'System.Management.Automation.PSMemberTypes'.",
                        type_name(frame, other, span)?
                    ),
                ));
            }
            Value::Null => {
                return Err(exception(
                    "ArgumentNullException",
                    "Value cannot be null. (Parameter 'flag')".into(),
                ));
            }
            _ => {
                let text = data::scalar_string(other).unwrap_or_default();
                return Err(call.invalid_argument(call.parameter(0,"flag"),&text,"Enum",&format!(r#"Cannot convert value "{text}" to type "System.Enum". Error: "Late bound operations cannot be performed on types or methods for which ContainsGenericParameters is true.""#)));
            }
        },
        (Op::CompareTo, [Value::Null]) => Value::Int32(1),
        (Op::CompareTo, [other]) if let Some(a) = member(receiver) => {
            let b = match other {
                _ if let Some(b) = member(other) => b,
                _ => {
                    return Err(exception(
                        "ArgumentException",
                        format!(
                            "Object must be the same type as the enum. The type passed in was '{}'; the enum type was 'System.Management.Automation.PSMemberTypes'.",
                            type_name(frame, other, span)?
                        ),
                    ));
                }
            };
            Value::Int32(a.cmp(&b) as i32)
        }
        (Op::CompareTo, [other]) => {
            let order = compare(receiver, other).ok_or_else(|| {
                exception(
                    "ArgumentException",
                    format!(
                        "Object must be of type {}.",
                        receiver.scalar_type().unwrap_or("Object")
                    ),
                )
            })?;
            Value::Int32(if matches!(integer_width(receiver), Some(1 | 2)) {
                (data::integer(receiver).unwrap() - data::integer(other).unwrap()) as i32
            } else {
                order as i32
            })
        }
        (Op::GetByteCount, []) => Value::Int32(integer_width(receiver).ok_or_else(missing)?),
        (Op::GetShortestBitLength, []) => {
            Value::Int32(shortest(data::integer(receiver).ok_or_else(missing)?))
        }
        (Op::ReadScale, []) if let Value::Decimal(d) = receiver => Value::Byte(d.scale()),
        (
            Op::GetExponentByteCount
            | Op::GetExponentShortestBitLength
            | Op::GetSignificandByteCount
            | Op::GetSignificandBitLength,
            [],
        ) => {
            let p = parts(receiver).ok_or_else(missing)?;
            Value::Int32(match method {
                Op::GetExponentByteCount => p.exponent_bytes as i32,
                Op::GetExponentShortestBitLength => shortest(i128::from(p.exponent)),
                Op::GetSignificandByteCount => p.bytes as i32,
                _ => p.bits as i32,
            })
        }
        (Op::ToString, _) => format::to_string(frame, receiver, args, &call)?,
        (m, _) if auxiliary::convertible(m) => conversion::convert(frame, receiver, args, &call)?,
        // The byte[] Write... overloads are default interface methods. They
        // appear in PSMethod metadata but 7.7.1 does not bind them, even to
        // an exact Byte[] with an explicit Int32 offset. TryWrite... uses
        // the reference-aware span binder and write_bytes above instead.
        _ => return Err(missing()),
    };
    Ok(Some(result))
}

pub(super) fn enumeration(
    frame: &mut Frame<'_>,
    receiver: &Value,
    call: &binding::Call<'_>,
) -> Result<Output, Error> {
    let bits = |v: &Value| match v {
        Value::Enum(n) => Some(n.bits()),
        _ => None,
    };
    let n = bits(receiver).ok_or_else(|| call.missing())?;
    let result = match (call.method.operation, call.args) {
        (Op::GetTypeCode, []) => Value::from(pwsh_runtime::enums::TypeCode::Int32),
        (Op::GetHashCode, []) => Value::Int32(n),
        (Op::Equals, [v]) => Value::Boolean(v == receiver),
        (Op::CompareTo, [Value::Null]) => Value::Int32(1),
        (Op::HasFlag, [Value::Null]) => return Err(call.null("flag")),
        (op @ (Op::CompareTo | Op::HasFlag), [other]) => {
            let ty = type_name(frame, receiver, call.span)?;
            let other_ty = type_name(frame, other, call.span)?;
            if op == Op::HasFlag && bits(other).is_none() {
                let parameter = if call.bound { "0" } else { "flag" };
                let text = diagnostic_text(frame, other, call.span);
                return Err(Error::Invocation {
                    span: call.span,
                    id: "MethodArgumentConversionInvalidCastArgument",
                    message: format!(
                        r#"Cannot convert argument "{parameter}", with value: "{text}", for "HasFlag" to type "System.Enum": "Cannot convert value "{text}" to type "System.Enum". Error: "Late bound operations cannot be performed on types or methods for which ContainsGenericParameters is true."""#
                    ),
                });
            }
            if ty != other_ty {
                return Err((call.exception)(
                    "ArgumentException",
                    if op == Op::CompareTo {
                        format!(
                            "Object must be the same type as the enum. The type passed in was '{other_ty}'; the enum type was '{ty}'."
                        )
                    } else {
                        format!(
                            "The argument type, '{other_ty}', is not the same as the enum type '{ty}'."
                        )
                    },
                ));
            }
            let m = bits(other).ok_or_else(|| call.missing())?;
            if op == Op::CompareTo {
                Value::Int32(n.cmp(&m) as i32)
            } else {
                Value::Boolean(n & m == m)
            }
        }
        _ => {
            return invoke(
                frame,
                receiver,
                call.method.operation,
                call.args,
                call.span,
                call.exception,
                call.bound,
            );
        }
    };
    Ok(Some(result))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn implicit_dates_check_host_ticks_before_truncating_seconds() {
        let max = DateTime::MAX_TICKS;
        let date_string =
            |ticks| DateTime::new(ticks, DateTimeKind::Unspecified).and_then(super::date_string);
        assert_eq!(date_string(-1), None);
        assert_eq!(date_string(0).as_deref(), Some("01/01/0001 00:00:00"));
        assert_eq!(date_string(max).as_deref(), Some("12/31/9999 23:59:59"));
        assert_eq!(date_string(max + 1), None);
    }
}
