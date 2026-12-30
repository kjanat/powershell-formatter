use super::*;
use compile::Relation;
use compile::Unary;
use data::Argument;
use rust_decimal::Decimal;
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
    // Negation and subtraction from zero share the same lossless promotion.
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

// Character equality can fold case for text operands. Relational
// operators compare UTF-16 units, even with an insensitive spelling.
fn compare_char(
    unit: u16,
    r: &Value,
    relation: Relation,
    ignore_case: bool,
    span: Span,
) -> Result<bool, Error> {
    let equality = matches!(relation, Relation::Eq | Relation::Ne);
    let other = match r.code_unit() {
        Ok(value) => value,
        Err(_) if equality => return Ok(relation == Relation::Ne),
        Err(reason) => {
            let left = data::scalar_string(&Value::Char(unit)).ok_or(Error::Unsupported(span))?;
            let right = data::scalar_string(r).ok_or(Error::Unsupported(span))?;
            return Err(Error::Invocation {
                span,
                id: "ComparisonFailure",
                message: format!(
                    r#"Could not compare "{left}" to "{right}". Error: "Cannot convert value "{right}" to type "System.Char". Error: "{reason}""#
                ),
            });
        }
    };
    let fold = |c: u16| {
        char::from_u32(u32::from(c)).map_or(u32::from(c), |ch| u32::from(ordinal_uppercase(ch)))
    };
    let order = if equality
        && ignore_case
        && matches!(r, Value::String(_) | Value::Utf16(_) | Value::Char(_))
    {
        fold(unit).cmp(&fold(other))
    } else {
        unit.cmp(&other)
    };
    Ok(relation_result(relation, order))
}

fn nan(value: &Value) -> bool {
    matches!(value,Value::Double(n) if n.is_nan()) || matches!(value,Value::Single(n) if n.is_nan())
}

pub(super) fn compare(
    frame: &mut Frame<'_>,
    relation: Relation,
    ignore_case: bool,
    l: &Value,
    r: &Value,
    span: Span,
) -> Result<Value, Error> {
    let Some(mut stream) = Stream::collection(frame, l, span)? else {
        return compare_scalar(frame, relation, ignore_case, l, r, span).map(Value::Boolean);
    };
    // Always return an array, even for zero or one match. Compare just
    // one level so nested, possibly cyclic arrays retain their identity.
    let mut matched = Vec::new();
    while let Some(item) = stream.next(frame)? {
        if compare_scalar(frame, relation, ignore_case, &item, r, span)? {
            if matched.len() >= data::MAX_ARRAY_ITEMS {
                return Err(Error::Unsupported(span));
            }
            matched.push(item);
        }
    }
    Ok(Value::Object(
        frame
            .array(matched)
            .map_err(|_| Error::InvalidArgumentHandle)?,
    ))
}

fn compare_scalar(
    frame: &mut Frame<'_>,
    relation: Relation,
    ignore_case: bool,
    l: &Value,
    r: &Value,
    span: Span,
) -> Result<bool, Error> {
    let unsupported = || Error::Unsupported(span);
    let null = |v: &Value| matches!(v, Value::Null | Value::AutomationNull);
    if let Value::Char(unit) = l
        && !null(r)
    {
        return compare_char(*unit, r, relation, ignore_case, span);
    }
    if matches!(relation, Relation::Eq | Relation::Ne)
        && (matches!(l, Value::Object(_)) || matches!(r, Value::Object(_)))
        && !matches!(l, Value::String(_) | Value::Utf16(_) | Value::Boolean(_))
    {
        return Ok(frame.equals(l, r) == (relation == Relation::Eq));
    }
    let number;
    let r = if matches!(r, Value::String(_) | Value::Utf16(_))
        && !matches!(l, Value::String(_) | Value::Utf16(_) | Value::Boolean(_))
        && !null(l)
    {
        // Enum names bind even for case-sensitive equality. Numeric text
        // can also compare outside the enum's named domain.
        let conversion_error = if let Value::Enum(left) = l {
            match members::types::cast(frame, left.type_name(), r, span) {
                Some(Ok(Value::Enum(right))) => {
                    return Ok(relation_result(relation, left.bits().cmp(&right.bits())));
                }
                Some(Err(error @ Error::Invocation { .. })) => Some(error),
                Some(Err(error)) => return Err(error),
                _ => return Err(unsupported()),
            }
        } else {
            None
        };
        let parsed = match r {
            Value::String(text) => data::numeric_string(text),
            Value::Utf16(text) => String::from_utf16(text)
                .ok()
                .and_then(|s| data::numeric_string(&s)),
            _ => unreachable!(),
        };
        let Some(parsed) = parsed else {
            return match relation {
                Relation::Eq | Relation::Ne => Ok(relation == Relation::Ne),
                _ => Err(conversion_error.unwrap_or_else(unsupported)),
            };
        };
        number = parsed;
        &number
    } else {
        r
    };
    // NaN is unordered. Its only true numeric comparison is inequality.
    if (nan(l) || nan(r)) && !matches!(l, Value::String(_) | Value::Utf16(_) | Value::Boolean(_)) {
        return Ok(relation == Relation::Ne);
    }
    let order = if null(l) || null(r) {
        // Null compares above negative numbers and below zero.
        let rank = |v: &Value| {
            if null(v) {
                0
            } else if !matches!(v, Value::String(_) | Value::Utf16(_))
                && data::real(v).is_some_and(|n| n < 0.0)
            {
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
    } else if matches!(l, Value::Decimal(_)) || matches!(r, Value::Decimal(_)) {
        decimal(l, span)?.cmp(&decimal(r, span)?)
    } else if matches!(l, Value::Double(_) | Value::Single(_))
        || matches!(r, Value::Double(_) | Value::Single(_))
    {
        data::real(l)
            .and_then(|a| a.partial_cmp(&data::real(r)?))
            .ok_or_else(unsupported)?
    } else {
        data::integer(l)
            .ok_or_else(unsupported)?
            .cmp(&data::integer(r).ok_or_else(unsupported)?)
    };
    Ok(relation_result(relation, order))
}

fn relation_result(relation: Relation, order: Ordering) -> bool {
    match relation {
        Relation::Eq => order == Ordering::Equal,
        Relation::Ne => order != Ordering::Equal,
        Relation::Lt => order.is_lt(),
        Relation::Le => order.is_le(),
        Relation::Gt => order.is_gt(),
        Relation::Ge => order.is_ge(),
    }
}

fn decimal(value: &Value, span: Span) -> Result<Decimal, Error> {
    let d = match value {
        Value::Decimal(d) => Some(*d),
        Value::Double(n) => Some(data::float_decimal(*n).ok_or_else(|| overflow(span))?),
        Value::Single(n) => Some(data::float_decimal((*n).into()).ok_or_else(|| overflow(span))?),
        _ => None,
    };
    if let Some(d) = d {
        let [lo, mid, hi] = d.coefficient;
        return Ok(Decimal::from_parts(
            lo,
            mid,
            hi,
            d.negative,
            d.scale().into(),
        ));
    }
    let n = data::integer(value).ok_or(Error::Unsupported(span))?;
    Decimal::try_from_i128_with_scale(n, 0).map_err(|_| overflow(span))
}

fn decimal_value(value: Decimal) -> Value {
    let d = value.unpack();
    Value::Decimal(
        pwsh_runtime::Decimal::new([d.lo, d.mid, d.hi], d.negative, d.scale as u8)
            .expect("96-bit decimal with scale <= 28"),
    )
}

fn divide_by_zero(span: Span) -> Error {
    Error::Invocation {
        span,
        id: "RuntimeException",
        message: "Attempted to divide by zero.".into(),
    }
}

fn decimal_arithmetic(op: Binary, a: Decimal, b: Decimal, span: Span) -> Result<Value, Error> {
    let result = match op {
        Binary::Add => a.checked_add(b),
        Binary::Subtract => a.checked_sub(b),
        Binary::Multiply => a.checked_mul(b),
        Binary::Divide | Binary::Remainder if b.is_zero() => return Err(divide_by_zero(span)),
        Binary::Divide => a.checked_div(b).map(|q| {
            // Discard padding introduced by long division, keeping the
            // scale supplied by the operands (1.00 / 2 is 0.50).
            let mut result = q.normalize();
            let scale = a.scale().saturating_sub(b.scale());
            if result.scale() < scale {
                result.rescale(scale);
            }
            result
        }),
        Binary::Remainder => a.checked_rem(b),
        _ => return Err(Error::Unsupported(span)),
    }
    .ok_or_else(|| overflow(span))?;
    Ok(decimal_value(result))
}

fn overflow(span: Span) -> Error {
    Error::Invocation {
        span,
        id: "System.OverflowException",
        message: "Arithmetic result cannot be represented exactly.".into(),
    }
}

// Preserve the shell's overflow type wherever its 53 significant bits
// suffice. Test the exact integer before converting, including when rounding
// would cross a power of two and a saturating cast could hide the loss.
fn promote(magnitude: u128, negative: bool, span: Span) -> Result<Value, Error> {
    let significant =
        (u128::BITS - magnitude.leading_zeros()).saturating_sub(magnitude.trailing_zeros());
    if significant <= f64::MANTISSA_DIGITS {
        let value = magnitude as f64;
        return Ok(Value::Double(if negative { -value } else { value }));
    }
    if magnitude >> 96 != 0 {
        return Err(overflow(span));
    }
    let words = [
        magnitude as u32,
        (magnitude >> 32) as u32,
        (magnitude >> 64) as u32,
    ];
    Ok(Value::Decimal(
        pwsh_runtime::Decimal::new(words, negative, 0).unwrap(),
    ))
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
        return decimal_arithmetic(op, decimal(l, span)?, decimal(r, span)?, span);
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
    let unsigned64 = either(|v| matches!(v, Value::UInt64(_)));
    // A negative signed operand promotes the pair before division, including
    // fractional quotients. Neither input should pass through a float.
    if unsigned64 && (a < 0 || b < 0) {
        return decimal_arithmetic(op, decimal(l, span)?, decimal(r, span)?, span);
    }
    let n = match op {
        Binary::Add => a + b,
        Binary::Subtract => a - b,
        Binary::Multiply => match a.checked_mul(b) {
            Some(n) => n,
            None => {
                let magnitude = a
                    .unsigned_abs()
                    .checked_mul(b.unsigned_abs())
                    .ok_or_else(|| overflow(span))?;
                return promote(magnitude, (a < 0) != (b < 0), span);
            }
        },
        Binary::Divide | Binary::Remainder if b == 0 => return Err(divide_by_zero(span)),
        Binary::Divide if a % b != 0 => return Ok(Value::Double(a as f64 / b as f64)),
        Binary::Divide => a / b,
        Binary::Remainder => a % b,
        _ => return Err(unsupported()),
    };
    let result = if unsigned64 {
        u64::try_from(n).map(Value::UInt64)
    } else if either(|v| matches!(v, Value::Int64(_)))
        || ((a < 0 || b < 0) && either(|v| matches!(v, Value::UInt32(_))))
    {
        i64::try_from(n).map(Value::Int64)
    } else if either(|v| matches!(v, Value::UInt32(_))) {
        u32::try_from(n).map(Value::UInt32)
    } else {
        i32::try_from(n).map(Value::Int32)
    };
    result.or_else(|_| promote(n.unsigned_abs(), n < 0, span))
}
