//! Scalar members use CLR type identity for comparisons, and IConvertible
//! semantics (which differ from PowerShell casts) for explicit conversions.
use super::invoke::compare;
use super::invoke::conversion_error;
use super::invoke::integer_format;
use super::invoke::integer_width;
use super::*;
use crate::data;
use pwsh_runtime::DateTime;
use pwsh_runtime::DateTimeKind;
use pwsh_runtime::Output;

mod conversion;
mod date;
mod format;
pub(super) use format::Culture;

struct Call<'a> {
    method: &'a str,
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

pub(crate) fn member_string(value: &Value) -> Option<String> {
    member(value).map(member_text)
}

const PS_MEMBER: &str = "System.Management.Automation.PSMemberTypes";
fn member(value: &Value) -> Option<i32> {
    Some(match value {
        Value::MemberType(MemberKind::Method) => 64,
        Value::MemberType(MemberKind::ParameterizedProperty) => 512,
        Value::Enum(PS_MEMBER, n) => *n,
        _ => return None,
    })
}

fn member_text(bits: i32) -> String {
    // Enum flags are decomposed greedily, including composite names.
    const FLAGS: &[(i32, &str)] = &[
        (1, "AliasProperty"),
        (2, "CodeProperty"),
        (4, "Property"),
        (8, "NoteProperty"),
        (16, "ScriptProperty"),
        (32, "PropertySet"),
        (64, "Method"),
        (128, "CodeMethod"),
        (256, "ScriptMethod"),
        (448, "Methods"),
        (512, "ParameterizedProperty"),
        (1024, "MemberSet"),
        (2048, "Event"),
        (4096, "Dynamic"),
        (8192, "InferredProperty"),
        (8223, "Properties"),
        (16383, "All"),
    ];
    let mut left = bits;
    let mut names = Vec::new();
    for &(flag, name) in FLAGS.iter().rev() {
        if left & flag == flag {
            names.push(name);
            left &= !flag;
        }
    }
    if left != 0 || names.is_empty() {
        return bits.to_string();
    }
    names.reverse();
    names.join(", ")
}

fn code(value: &Value) -> Option<u8> {
    Some(match value {
        Value::Boolean(_) => 3,
        Value::Char(_) => 4,
        Value::SByte(_) => 5,
        Value::Byte(_) => 6,
        Value::Int16(_) => 7,
        Value::UInt16(_) => 8,
        Value::Int32(_) | Value::MemberType(_) | Value::Enum(PS_MEMBER, _) => 9,
        Value::UInt32(_) => 10,
        Value::Int64(_) => 11,
        Value::UInt64(_) => 12,
        Value::Single(_) => 13,
        Value::Double(_) => 14,
        Value::Decimal(_) => 15,
        Value::DateTime(_) => 16,
        Value::String(_) | Value::Utf16(_) => 18,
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

pub(super) fn write_bytes(receiver: &Value, method: &str) -> Option<Vec<u8>> {
    let (bits, width) = if let Some(p) = parts(receiver) {
        if method.contains("Exponent") {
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
    if method.ends_with("BigEndian") {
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
    const NAMES: [&str; 6] = [
        "CurrentCulture",
        "CurrentCultureIgnoreCase",
        "InvariantCulture",
        "InvariantCultureIgnoreCase",
        "Ordinal",
        "OrdinalIgnoreCase",
    ];
    let mode = match comparison {
        Value::Enum(_, n) => Some(*n),
        Value::String(s) => NAMES
            .iter()
            .position(|name| name.eq_ignore_ascii_case(s))
            .map(|n| n as i32)
            .or_else(|| s.parse().ok()),
        _ => data::integer(comparison).and_then(|n| i32::try_from(n).ok()),
    };
    let Some(mode @ 0..=5) = mode else {
        let text = data::scalar_string(comparison).unwrap_or_default();
        let reason = if mode.is_some() {
            format!(
                r#"Cannot convert value "{text}" to type "System.StringComparison" due to enumeration values that are not valid. Specify one of the following enumeration values and try again. The possible enumeration values are "{}"."#,
                NAMES.join(",")
            )
        } else {
            format!(
                "Cannot convert value \"{text}\" to type \"System.StringComparison\". Error: \"Unable to match the identifier name {text} to a valid enumerator name. Specify one of the following enumerator names and try again:\n{}\"",
                NAMES.join(", ")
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
    method: &str,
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
        ("GetTypeCode", []) => Value::TypeCode(code(receiver).ok_or_else(missing)?),
        ("GetHashCode", []) => Value::Int32(hash(receiver).ok_or_else(missing)?),
        ("Equals", [other]) => Value::Boolean(receiver.clr_equals(other)),
        ("Equals", [other, mode]) if let Value::Char(c) = receiver => {
            Value::Boolean(char_equals(frame, *c, other, mode, &call)?)
        }
        ("HasFlag", [other]) if let Some(bits) = member(receiver) => match other {
            _ if let Some(flag) = member(other) => Value::Boolean(bits & flag == flag),
            Value::TypeCode(_) | Value::Enum(..) => {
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
        ("CompareTo", [Value::Null]) => Value::Int32(1),
        ("CompareTo", [other]) if let Some(a) = member(receiver) => {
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
        ("CompareTo", [other]) => {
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
        ("GetByteCount", []) => Value::Int32(integer_width(receiver).ok_or_else(missing)?),
        ("GetShortestBitLength", []) => {
            Value::Int32(shortest(data::integer(receiver).ok_or_else(missing)?))
        }
        ("get_Scale", []) if let Value::Decimal(d) = receiver => Value::Byte(d.scale()),
        (
            "GetExponentByteCount"
            | "GetExponentShortestBitLength"
            | "GetSignificandByteCount"
            | "GetSignificandBitLength",
            [],
        ) => {
            let p = parts(receiver).ok_or_else(missing)?;
            Value::Int32(match method {
                "GetExponentByteCount" => p.exponent_bytes as i32,
                "GetExponentShortestBitLength" => shortest(i128::from(p.exponent)),
                "GetSignificandByteCount" => p.bytes as i32,
                _ => p.bits as i32,
            })
        }
        ("ToString", _) => format::to_string(frame, receiver, args, &call)?,
        (m, _) if m.starts_with("To") => conversion::convert(frame, receiver, args, &call)?,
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
    use catalog::Operation as Op;
    let bits = |v: &Value| match v {
        Value::TypeCode(n) => Some(i32::from(*n)),
        Value::Enum(_, n) => Some(*n),
        _ => member(v),
    };
    let n = bits(receiver).ok_or_else(|| call.missing())?;
    let result = match (call.method.operation, call.args) {
        (Op::GetTypeCode, []) => Value::TypeCode(9),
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
                call.method.name,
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
