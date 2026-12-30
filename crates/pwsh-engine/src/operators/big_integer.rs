//! BigInteger overloads convert the other operand to an integer, truncating
//! fractional parts. A Decimal on the left selects Decimal's own overload.
use super::*;
use num_bigint::BigInt;
use num_traits::Zero;
use std::borrow::Cow;

const TYPE: &str = "Numerics.BigInteger";

fn convert<'a>(frame: &Frame<'_>, value: &'a Value, span: Span) -> Result<Cow<'a, BigInt>, String> {
    // Keep existing magnitudes shared, even when both operands are the same value.
    if let Value::BigInteger(n) = value {
        return Ok(Cow::Borrowed(n.as_ref()));
    }
    if let Some(n) = data::big_integer(value) {
        return Ok(Cow::Owned(n));
    }
    let text = members::diagnostic_text(frame, value, span);
    if matches!(value, Value::Object(_)) {
        return match object_conversion(frame, value, &text, TYPE, span) {
            Some(detail) => Err(detail),
            None => Ok(Cow::Owned(BigInt::ZERO)),
        };
    }
    let reason = match value {
        v if nan(v) => "The value is not a number.",
        Value::Single(_) | Value::Double(_) => "BigInteger cannot represent infinity.",
        _ => "The value could not be parsed.",
    };
    Err(format!(
        r#"Cannot convert value "{text}" to type "System.{TYPE}". Error: "{reason}""#
    ))
}

pub(super) fn compare(
    frame: &mut Frame<'_>,
    relation: Relation,
    l: &Value,
    r: &Value,
    span: Span,
) -> Result<bool, Error> {
    let order = if let Value::BigInteger(a) = l {
        convert(frame, r, span).map(|b| a.as_ref().cmp(b.as_ref()))
    } else {
        let target = l.scalar_type().ok_or(Error::Unsupported(span))?;
        let order = match l {
            Value::Single(a) => data::real(r).and_then(|b| a.partial_cmp(&(b as f32))),
            Value::Double(a) => data::real(r).and_then(|b| a.partial_cmp(&b)),
            Value::Decimal(_) => {
                let left = decimal(l, span)?;
                decimal(r, span).ok().map(|b| left.cmp(&b))
            }
            _ => data::integer(r)
                .and_then(|b| data::integral(target, b))
                .and_then(|b| Some(data::integer(l)?.cmp(&data::integer(&b)?))),
        };
        // Equality does not surface a failed conversion. Formatting a large
        // integer in decimal just to discard the diagnostic can dominate it.
        if order.is_none() && matches!(relation, Relation::Eq | Relation::Ne) {
            return Ok(relation == Relation::Ne);
        }
        order.ok_or_else(|| overflow_message(r, target))
    };
    match order {
        Ok(order) => Ok(relation_result(relation, order)),
        Err(_) if matches!(relation, Relation::Eq | Relation::Ne) => Ok(relation == Relation::Ne),
        Err(detail) => {
            let left = members::diagnostic_text(frame, l, span);
            let right = data::join_string(frame, r, span)?
                .unwrap_or_else(|| members::diagnostic_text(frame, r, span));
            Err(Error::Invocation {
                span,
                id: "ComparisonFailure",
                message: format!(r#"Could not compare "{left}" to "{right}". Error: "{detail}""#),
            })
        }
    }
}

pub(super) fn overflow_message(value: &Value, target: &str) -> String {
    let Value::BigInteger(n) = value else {
        unreachable!()
    };
    // BigInteger first converts the magnitude, then checks the target
    // width. These two failure paths have different CLR diagnostics.
    let small = data::integer(value).is_some_and(|v| {
        let minimum = if matches!(target, "UInt32" | "UInt64") {
            -i128::from(i32::MAX)
        } else {
            i128::from(i32::MIN)
        };
        (minimum..=i128::from(u64::MAX)).contains(&v)
    });
    let reason = match target {
        "Decimal" if data::integer(value).is_none() => {
            "Value was either too large or too small for an Int128."
        }
        "Decimal" => "Value was either too large or too small for a Decimal.",
        "Int64" => "Value was either too large or too small for an Int64.",
        _ if small => "Arithmetic operation resulted in an overflow.",
        "UInt32" => "Value was either too large or too small for a UInt32.",
        "UInt64" => "Value was either too large or too small for a UInt64.",
        _ => "Value was either too large or too small for an Int32.",
    };
    format!(r#"Cannot convert value "{n}" to type "System.{target}". Error: "{reason}""#)
}

pub(super) fn arithmetic(
    frame: &Frame<'_>,
    op: Binary,
    l: &Value,
    r: &Value,
    span: Span,
) -> Result<Value, Error> {
    let method = operator_name(op);
    let argument = |index: usize, value: &Value, target: &str, detail: String| {
        let text = members::diagnostic_text(frame, value, span);
        Error::Invocation {
            span,
            id: "MethodArgumentConversionInvalidCastArgument",
            message: format!(
                r#"Cannot convert argument "{index}", with value: "{text}", for "{method}" to type "System.{target}": "{detail}""#
            ),
        }
    };
    let exception = |detail: &str| Error::Invocation {
        span,
        id: "DotNetMethodException",
        message: format!(r#"Exception calling "{method}" with "2" argument(s): "{detail}""#),
    };
    if matches!(l, Value::Decimal(_)) {
        let rhs = decimal(r, span)
            .map_err(|_| argument(1, r, "Decimal", overflow_message(r, "Decimal")))?;
        return decimal_arithmetic(op, decimal(l, span)?, rhs, span).map_err(|error| match error {
            Error::Invocation { message, .. } => exception(&message),
            other => other,
        });
    }
    let a = convert(frame, l, span).map_err(|detail| argument(0, l, TYPE, detail))?;
    let b = convert(frame, r, span).map_err(|detail| argument(1, r, TYPE, detail))?;
    let (a, b) = (a.as_ref(), b.as_ref());
    let result = match op {
        Binary::Add => a + b,
        Binary::Subtract => a - b,
        Binary::Multiply => {
            // A nonzero product has either m + n - 1 or m + n bits. Reject
            // guaranteed overflows before multiplying, then check the exact
            // result for the one-bit boundary and for the other operators.
            if frame.execution_limits().big_integer_bits.is_some() && !a.is_zero() && !b.is_zero() {
                crate::limits::big_integer(frame, (a.bits() - 1).saturating_add(b.bits()), span)?;
            }
            a * b
        }
        Binary::Divide | Binary::Remainder if b.is_zero() => {
            return Err(exception("Attempted to divide by zero."));
        }
        Binary::Divide => a / b,
        Binary::Remainder => a % b,
        _ => unreachable!(),
    };
    crate::limits::big_integer(frame, result.bits(), span)?;
    Ok(Value::BigInteger(result.into()))
}
