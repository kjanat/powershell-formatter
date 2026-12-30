//! PowerShell parses numeric literals before falling back to the type of
//! the other operand. Keep this distinct from explicit casts and indexers.
use super::*;
use std::borrow::Cow;

pub(super) fn operator_name(op: Binary) -> &'static str {
    match op {
        Binary::Add => "op_Addition",
        Binary::Subtract => "op_Subtraction",
        Binary::Multiply => "op_Multiply",
        Binary::Divide => "op_Division",
        Binary::Remainder => "op_Modulus",
        Binary::Compare(..) | Binary::Range => unreachable!(),
    }
}

pub(super) fn missing_operator(
    frame: &Frame<'_>,
    op: Binary,
    receiver: &Value,
    span: Span,
) -> Result<Value, Error> {
    let ty = members::type_name(frame, receiver, span)?;
    let method = operator_name(op);
    Err(Error::Invocation {
        span,
        id: "MethodNotFound",
        message: format!(
            "Method invocation failed because [{ty}] does not contain a method named '{method}'."
        ),
    })
}

pub(super) fn numeric_operand(
    value: &Value,
    peer: &Value,
    span: Span,
) -> Result<Option<Value>, Error> {
    let text = match value {
        Value::String(s) => Cow::Borrowed(s.as_ref()),
        Value::Utf16(s) => Cow::Owned(String::from_utf16_lossy(s)),
        _ => return Ok(None),
    };
    let text = text.trim();
    let (target, id) = match peer {
        Value::Decimal(_) => ("Decimal", "InvalidCastFromStringToDecimal"),
        Value::Single(_) | Value::Double(_) => (
            peer.scalar_type().unwrap(),
            "InvalidCastFromStringToDoubleOrSingle",
        ),
        Value::SByte(_)
        | Value::Byte(_)
        | Value::Int16(_)
        | Value::UInt16(_)
        | Value::UInt32(_)
        | Value::Int64(_)
        | Value::UInt64(_) => (
            peer.scalar_type().unwrap(),
            "InvalidCastFromStringToInteger",
        ),
        _ => ("Int32", "InvalidCastFromStringToInteger"),
    };
    let unsigned = text.strip_prefix(['+', '-']).unwrap_or(text);
    let named_float =
        unsigned.eq_ignore_ascii_case("nan") || unsigned.eq_ignore_ascii_case("infinity");
    if (!named_float || matches!(peer, Value::Single(_) | Value::Double(_)))
        && let Some(number) = data::numeric_string(text)
    {
        return Ok(Some(number));
    }
    let mut reason = format!("The input string '{text}' was not in a correct format.");
    if let Some(hex) = text
        .strip_prefix('#')
        .or_else(|| text.strip_prefix("&h"))
        .or_else(|| text.strip_prefix("&H"))
        .or_else(|| text.strip_prefix("0x"))
        .or_else(|| text.strip_prefix("0X"))
        && !matches!(
            peer,
            Value::Single(_) | Value::Double(_) | Value::Decimal(_)
        )
    {
        let digits = hex.strip_prefix('+').unwrap_or(hex);
        let digits = digits
            .strip_prefix("0x")
            .or_else(|| digits.strip_prefix("0X"))
            .unwrap_or(digits);
        let starts_with_digit = digits.as_bytes().first().is_some_and(u8::is_ascii_hexdigit);
        if starts_with_digit && let Some(number) = data::hex_integer(target, &format!("0x{digits}"))
        {
            return Ok(Some(number));
        }
        if hex.is_empty() {
            reason = "Specified argument was out of the range of valid values. (Parameter 'Index was out of range. Must be non-negative and less than the size of the collection.')".into();
        } else if hex.starts_with('-') {
            reason = "String cannot contain a minus sign if the base is not 10.".into();
        } else if !starts_with_digit {
            reason = "Could not find any recognizable digits.".into();
        } else if !digits.bytes().all(|c| c.is_ascii_hexdigit()) {
            reason = "Additional non-parsable characters are at the end of the string.".into();
        } else {
            let width = match target {
                "Int64" | "UInt64" => "a UInt64",
                _ if u32::from_str_radix(digits, 16).is_err() => "a UInt32",
                "SByte" => "a signed byte",
                "Byte" => "an unsigned byte",
                "Int16" => "an Int16",
                "UInt16" => "a UInt16",
                _ => "a UInt32",
            };
            reason = format!("Value was either too large or too small for {width}.");
        }
    } else if text.contains(',')
        && let Some(whole) = text.split(['.', 'e', 'E']).next()
        && data::grouped_digits(whole)
    {
        let grouped = whole.replace(',', "") + &text[whole.len()..];
        if let Ok(n) = grouped.parse::<f64>()
            && (n.is_finite() || matches!(peer, Value::Single(_) | Value::Double(_)))
        {
            let parsed = match target {
                "Single" => Some(Value::Single(n as f32)),
                "Double" => Some(Value::Double(n)),
                "Decimal" => {
                    pwsh_ast::parse_decimal(&grouped).and_then(|v| data::constant(&v, span).ok())
                }
                _ => data::integral(target, n.round_ties_even() as i128),
            };
            if parsed.is_some() {
                return Ok(parsed);
            }
        }
    }
    Err(Error::Invocation {
        span,
        id,
        message: format!(
            r#"Cannot convert value "{text}" to type "System.{target}". Error: "{reason}""#
        ),
    })
}

pub(super) fn invalid_cast(source: &str, target: &str) -> String {
    format!(r#"Cannot convert the "{source}" value of type "{source}" to type "System.{target}"."#)
}

// Decimal and BigInteger have public conversions from property bags. An empty dictionary
// constructs zero. There are no writable properties for a nonempty one.
pub(super) fn object_conversion(
    frame: &Frame<'_>,
    value: &Value,
    ty: &str,
    target: &str,
    span: Span,
) -> Option<String> {
    if matches!(target, "Decimal" | "Numerics.BigInteger")
        && let Value::Object(h) = value
        && let Ok(Object::Dictionary(d)) = frame.inspect(*h)
    {
        let (key, _) = d.entries().next()?;
        let key = members::diagnostic_text(frame, key, span);
        return Some(format!(
            r#"Cannot create object of type "System.{target}". The property '{key}' was not found for the 'System.{target}' object. There is no settable property available."#
        ));
    }
    Some(invalid_cast(ty, target))
}

// String repetition binds an Int32, whereas collection repetition
// binds a UInt32. Bind once and retain the width through conversion.
pub(super) trait RepetitionCount: TryFrom<i128> {
    const NAME: &'static str;
    const ARTICLE: &'static str;
}
impl RepetitionCount for u32 {
    const NAME: &'static str = "UInt32";
    const ARTICLE: &'static str = "a";
}
impl RepetitionCount for i32 {
    const NAME: &'static str = "Int32";
    const ARTICLE: &'static str = "an";
}

pub(super) fn repeat_count<T: RepetitionCount>(
    frame: &Frame<'_>,
    times: &Value,
    span: Span,
) -> Result<T, Error> {
    let target = T::NAME;
    let parsed = numeric_operand(times, &Value::Int32(0), span)?;
    let n = parsed.as_ref().unwrap_or(times);
    if let Some(count) = n.integer_as::<T>() {
        return Ok(count);
    }
    if matches!(n, Value::BigInteger(_)) {
        return Err(Error::Invocation {
            span,
            id: "InvalidCastTargetInvocationExceptionop_Explicit",
            message: big_integer::overflow_message(n, target),
        });
    }
    let text = members::diagnostic_text(frame, n, span);
    let reason = match n {
        Value::DateTime(_) => format!("Invalid cast from 'DateTime' to '{target}'."),
        value if value.scalar_type().is_some() || matches!(value, Value::Enum(_)) => {
            format!(
                "Value was either too large or too small for {} {target}.",
                T::ARTICLE
            )
        }
        _ => {
            let source = members::type_name(frame, n, span)?;
            return Err(Error::Invocation {
                span,
                id: "ConvertToFinalInvalidCastException",
                message: format!(
                    r#"Cannot convert the "{text}" value of type "{source}" to type "System.{target}"."#
                ),
            });
        }
    };
    Err(Error::Invocation {
        span,
        id: "InvalidCastIConvertible",
        message: format!(
            r#"Cannot convert value "{text}" to type "System.{target}". Error: "{reason}""#
        ),
    })
}
