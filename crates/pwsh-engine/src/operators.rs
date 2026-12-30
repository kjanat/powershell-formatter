use super::*;
use compile::Relation;
use compile::Unary;
use data::Argument;
use std::cmp::Ordering;

pub(super) fn unary(
    frame: &mut Frame<'_>,
    op: Unary,
    value: Value,
    span: Span,
) -> Result<Value, Error> {
    if let Value::Decimal(mut decimal) = value {
        match op {
            Unary::Minus => decimal.negative = !decimal.negative,
            Unary::Plus => {}
            Unary::Not => return Ok(Value::Boolean(decimal.magnitude() == 0)),
        }
        return Ok(Value::Decimal(decimal));
    }
    // The unsigned cases use the same promotion as 0 - value, including
    // Double for an unsigned underflow. See the operator-types recording.
    match op {
        Unary::Not => Ok(Value::Boolean(!value.boolean(frame, span)?)),
        Unary::Plus => arithmetic(Binary::Add, &Value::Int32(0), &value, span),
        Unary::Minus => arithmetic(Binary::Subtract, &Value::Int32(0), &value, span),
    }
}

// PowerShell binds the count to Int32 before repeating even an empty string.
// Keep the UTF-16 code units intact, including unpaired surrogates.
pub(super) fn repeat(text: &Value, times: &Value, span: Span) -> Result<Value, Error> {
    let count: i32 = times.integer_as().ok_or_else(|| {
        let (id, detail) = match times {
            Value::String(s) if data::numeric_string(s).is_none() => (
                "InvalidCastFromStringToInteger",
                format!("The input string '{s}' was not in a correct format."),
            ),
            _ => (
                "InvalidCastIConvertible",
                "Value was either too large or too small for an Int32.".into(),
            ),
        };
        let Some(value) = data::scalar_string(times) else {
            return Error::Unsupported(span);
        };
        Error::Invocation {
            span,
            id,
            message: format!(
                r#"Cannot convert value "{value}" to type "System.Int32". Error: "{detail}""#
            ),
        }
    })?;
    let count = usize::try_from(count).map_err(|_| Error::Invocation {
        span,
        id: "System.ArgumentOutOfRangeException",
        message: format!(
            "times ('{count}') must be a non-negative value. (Parameter 'times')\nActual value was {count}."
        ),
    })?;
    let len = match text {
        Value::String(s) => s.encode_utf16().count(),
        Value::Utf16(units) => units.len(),
        _ => return Err(Error::Unsupported(span)),
    };
    if count == 0 || len == 0 {
        return Ok(Value::String("".into()));
    }
    if count == 1 {
        return Ok(text.clone());
    }
    if len.saturating_mul(count) > data::MAX_ARRAY_ITEMS {
        return Err(Error::Unsupported(span));
    }
    match text {
        Value::String(s) => Ok(Value::String(s.repeat(count).into())),
        Value::Utf16(units) => Ok(Value::from_utf16(&units.repeat(count))),
        _ => unreachable!(),
    }
}

pub(super) fn compare(
    frame: &mut Frame<'_>,
    relation: Relation,
    ignore_case: bool,
    l: &Value,
    r: &Value,
    span: Span,
) -> Result<Value, Error> {
    let unsupported = || Error::Unsupported(span);
    let null = |v: &Value| matches!(v, Value::Null | Value::AutomationNull);
    let number;
    let r = if let Value::String(text) = r
        && !matches!(l, Value::String(_) | Value::Utf16(_) | Value::Boolean(_))
        && !null(l)
    {
        let Some(parsed) = data::numeric_string(text) else {
            return match relation {
                Relation::Eq | Relation::Ne => Ok(Value::Boolean(relation == Relation::Ne)),
                _ => Err(unsupported()),
            };
        };
        number = parsed;
        &number
    } else {
        r
    };
    let order = if null(l) || null(r) {
        // Null compares above negative numbers and below zero.
        let rank = |v: &Value| {
            if null(v) {
                0
            } else if data::real(v).is_some_and(|n| n < 0.0) {
                -1
            } else {
                1
            }
        };
        rank(l).cmp(&rank(r))
    } else if matches!(l, Value::String(_) | Value::Utf16(_)) {
        let left = data::bind_utf16(frame, l, span).ok_or_else(unsupported)?;
        let right = data::bind_utf16(frame, r, span).ok_or_else(unsupported)?;
        let collator = pwsh_runtime::Collator::new("", ignore_case).ok_or_else(unsupported)?;
        collator.compare_utf16(&left, &right)
    } else if let Value::Boolean(b) = l {
        b.cmp(&r.boolean(frame, span)?)
    } else if matches!(l, Value::Double(_) | Value::Single(_))
        || matches!(r, Value::Double(_) | Value::Single(_))
    {
        data::real(l)
            .and_then(|a| a.partial_cmp(&data::real(r)?))
            .ok_or_else(unsupported)?
    } else if matches!(l, Value::Decimal(_)) || matches!(r, Value::Decimal(_)) {
        return Err(unsupported());
    } else {
        data::integer(l)
            .ok_or_else(unsupported)?
            .cmp(&data::integer(r).ok_or_else(unsupported)?)
    };
    Ok(Value::Boolean(match relation {
        Relation::Eq => order == Ordering::Equal,
        Relation::Ne => order != Ordering::Equal,
        Relation::Lt => order.is_lt(),
        Relation::Le => order.is_le(),
        Relation::Gt => order.is_gt(),
        Relation::Ge => order.is_ge(),
    }))
}

// Widen before operating so MIN / -1 and MIN % -1 never trap. Restore the
// operand width for exact results, promoting overflow and fractional quotients.
pub(super) fn arithmetic(op: Binary, l: &Value, r: &Value, span: Span) -> Result<Value, Error> {
    let unsupported = || Error::Unsupported(span);
    let numeric = |v: &Value| match v {
        Value::String(text) => data::numeric_string(text).map(Some).ok_or_else(unsupported),
        _ => Ok(None),
    };
    let (left, right) = (numeric(l)?, numeric(r)?);
    let (l, r) = (left.as_ref().unwrap_or(l), right.as_ref().unwrap_or(r));
    let either = |predicate: fn(&Value) -> bool| predicate(l) || predicate(r);
    if either(|v| matches!(v, Value::Decimal(_))) {
        return Err(unsupported());
    }
    if either(|v| matches!(v, Value::Double(_) | Value::Single(_))) {
        let a = data::real(l).ok_or_else(unsupported)?;
        let b = data::real(r).ok_or_else(unsupported)?;
        return Ok(Value::Double(match op {
            Binary::Add => a + b,
            Binary::Subtract => a - b,
            Binary::Multiply => a * b,
            Binary::Divide => a / b,
            Binary::Remainder => a % b,
            _ => return Err(unsupported()),
        }));
    }
    let a = data::integer(l).ok_or_else(unsupported)?;
    let b = data::integer(r).ok_or_else(unsupported)?;
    let n = match op {
        Binary::Add => a + b,
        Binary::Subtract => a - b,
        Binary::Multiply => match a.checked_mul(b) {
            Some(n) => n,
            None => return Ok(Value::Double(a as f64 * b as f64)),
        },
        Binary::Divide | Binary::Remainder if b == 0 => {
            return Err(Error::Invocation {
                span,
                id: "RuntimeException",
                message: "Attempted to divide by zero.".into(),
            });
        }
        Binary::Divide if a % b != 0 => return Ok(Value::Double(a as f64 / b as f64)),
        Binary::Divide => a / b,
        Binary::Remainder => a % b,
        _ => return Err(unsupported()),
    };
    let fallback = |_| Value::Double(n as f64);
    Ok(if either(|v| matches!(v, Value::UInt64(_))) {
        if a < 0 || b < 0 {
            let magnitude = n.unsigned_abs();
            if magnitude >> 96 != 0 {
                return Err(unsupported());
            }
            let words = [
                magnitude as u32,
                (magnitude >> 32) as u32,
                (magnitude >> 64) as u32,
            ];
            Value::Decimal(pwsh_runtime::Decimal::new(words, n < 0, 0).unwrap())
        } else {
            u64::try_from(n).map_or_else(fallback, Value::UInt64)
        }
    } else if either(|v| matches!(v, Value::Int64(_)))
        || ((a < 0 || b < 0) && either(|v| matches!(v, Value::UInt32(_))))
    {
        i64::try_from(n).map_or_else(fallback, Value::Int64)
    } else if either(|v| matches!(v, Value::UInt32(_))) {
        u32::try_from(n).map_or_else(fallback, Value::UInt32)
    } else {
        i32::try_from(n).map_or_else(fallback, Value::Int32)
    })
}
