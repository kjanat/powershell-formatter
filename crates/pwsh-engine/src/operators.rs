mod big_integer;
mod collections;
pub(super) use collections::ArrayBudget;
mod conversion;
use super::*;
use compile::Relation;
use compile::Unary;
use conversion::*;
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
        Unary::Plus => arithmetic(frame, Binary::Add, &Value::Int32(0), &value, span),
        Unary::Minus => arithmetic(frame, Binary::Subtract, &Value::Int32(0), &value, span),
    }
}

// PowerShell binds the count to Int32 before repeating even an empty string.
// Keep the UTF-16 code units intact, including unpaired surrogates.
pub(super) fn repeat(
    frame: &Frame<'_>,
    text: &Value,
    times: &Value,
    span: Span,
) -> Result<Value, Error> {
    let count = repeat_count::<i32>(frame, times, span)?;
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
    let units = len.saturating_mul(count);
    limits::materialized_string(frame, units, span)?;
    if let Value::String(s) = text
        && s.len() > len.saturating_mul(2)
    {
        // Some BMP text occupies more bytes in the native UTF-8 payload.
        limits::heap(
            frame,
            limits::text_bytes(0).saturating_add(s.len().saturating_mul(count)),
            span,
        )?;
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
                    r#"Could not compare "{left}" to "{right}". Error: "Cannot convert value "{right}" to type "System.Char". Error: "{reason}"""#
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
    let mut budget = collections::ArrayBudget::new(frame, "Object", span)?;
    let mut matched = Vec::new();
    while let Some(item) = stream.next(frame)? {
        if compare_scalar(frame, relation, ignore_case, &item, r, span)? {
            budget.check(frame, matched.len() + 1)?;
            matched.push(item);
        }
    }
    // Unmatched tail items can also allocate cursor boxes.
    budget.check(frame, matched.len())?;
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
    if matches!(l, Value::BigInteger(_)) && !null(r) {
        return big_integer::compare(frame, relation, l, r, span);
    }
    if matches!(relation, Relation::Eq | Relation::Ne)
        && (matches!(l, Value::Object(_)) || matches!(r, Value::Object(_)))
        && !matches!(l, Value::String(_) | Value::Utf16(_) | Value::Boolean(_))
    {
        let equal = if let (Value::Decimal(n), Value::Object(h)) = (l, r) {
            // Conversion of a property bag with no fields constructs Decimal.Zero.
            n.magnitude() == 0
                && matches!(frame.inspect(*h), Ok(Object::Dictionary(d)) if d.entries().len() == 0)
        } else {
            frame.equals(l, r)
        };
        return Ok(equal == (relation == Relation::Eq));
    }
    if !null(l) && !null(r) {
        if matches!(l, Value::Object(_)) {
            let ty = members::type_name(frame, l, span)?;
            return Err(Error::Invocation {
                span,
                id: "NotIcomparable",
                message: format!(r#"Cannot compare "{ty}" because it is not IComparable."#),
            });
        }
        if matches!(r, Value::Object(_))
            && !matches!(l, Value::String(_) | Value::Utf16(_) | Value::Boolean(_))
        {
            let target = l.scalar_type().ok_or_else(unsupported)?;
            let source = members::type_name(frame, r, span)?;
            let Some(detail) = object_conversion(frame, r, &source, target, span) else {
                return Ok(relation_result(
                    relation,
                    decimal(l, span)?.cmp(&Decimal::ZERO),
                ));
            };
            let left = members::diagnostic_text(frame, l, span);
            let right = data::join_string(frame, r, span)?.unwrap_or(source);
            return Err(Error::Invocation {
                span,
                id: "ComparisonFailure",
                message: format!(r#"Could not compare "{left}" to "{right}". Error: "{detail}""#),
            });
        }
    }
    if let Value::Char(unit) = l
        && !null(r)
    {
        return compare_char(*unit, r, relation, ignore_case, span);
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
        number = match numeric_operand(r, l, span) {
            Ok(Some(v)) => v,
            Err(_) if matches!(relation, Relation::Eq | Relation::Ne) => {
                return Ok(relation == Relation::Ne);
            }
            Err(error) => return Err(conversion_error.unwrap_or(error)),
            Ok(None) => unreachable!(),
        };
        &number
    } else {
        r
    };
    // A non-primitive right operand dispatches to Double.CompareTo,
    // where NaN sorts below all numeric values.
    if nan(l) && matches!(r, Value::BigInteger(_)) {
        return Ok(relation_result(relation, Ordering::Less));
    }
    // NaN is unordered. Its only true numeric comparison is inequality.
    if (nan(l) || nan(r)) && !matches!(l, Value::String(_) | Value::Utf16(_) | Value::Boolean(_)) {
        return Ok(relation == Relation::Ne);
    }
    if matches!(r, Value::BigInteger(_))
        && l.scalar_type().is_some()
        && !matches!(l, Value::String(_) | Value::Utf16(_) | Value::Boolean(_))
    {
        return big_integer::compare(frame, relation, l, r, span);
    }
    let order = if null(l) || null(r) {
        // Null compares above negative numbers and below zero.
        let rank = |v: &Value| {
            if null(v) {
                0
            } else if !matches!(v, Value::String(_) | Value::Utf16(_) | Value::BigInteger(_))
                && data::real(v).is_some_and(|n| n < 0.0)
            {
                -1
            } else {
                1
            }
        };
        rank(l).cmp(&rank(r))
    } else if matches!(l, Value::String(_) | Value::Utf16(_)) {
        let left = data::bind_utf16(frame, l, span)?.ok_or_else(unsupported)?;
        let right = data::bind_utf16(frame, r, span)?.ok_or_else(unsupported)?;
        let collator = pwsh_runtime::Collator::new("", ignore_case).ok_or_else(unsupported)?;
        collator.compare_utf16(&left, &right)
    } else if let Value::Boolean(b) = l {
        b.cmp(&r.boolean(frame, span)?)
    } else if matches!(l, Value::Decimal(_)) || matches!(r, Value::Decimal(_)) {
        // An out-of-range float is strictly outside Decimal's entire
        // domain, so comparing it does not require narrowing either side.
        let outside = |v: &Value| {
            match v {
                Value::Double(n) => Some(*n),
                Value::Single(n) => Some(f64::from(*n)),
                _ => None,
            }
            .filter(|n| n.abs() >= 2f64.powi(96))
        };
        if let Some(n) = outside(l) {
            n.partial_cmp(&0.0).unwrap()
        } else if let Some(n) = outside(r) {
            0.0_f64.partial_cmp(&n).unwrap()
        } else {
            decimal(l, span)?.cmp(&decimal(r, span)?)
        }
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
    let float_overflow = || decimal_overflow(span, "System.OverflowException");
    let d = match value {
        Value::Decimal(d) => Some(*d),
        Value::Double(n) => Some(data::float_decimal(*n).ok_or_else(float_overflow)?),
        Value::Single(n) => Some(data::float_decimal((*n).into()).ok_or_else(float_overflow)?),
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
    let mut result = match op {
        Binary::Add => a.checked_add(b),
        Binary::Subtract => a.checked_sub(b),
        Binary::Multiply => a.checked_mul(b),
        Binary::Divide | Binary::Remainder if b.is_zero() => return Err(divide_by_zero(span)),
        Binary::Divide => a.checked_div(b).map(|q| {
            // Discard padding introduced by long division, keeping the
            // scale supplied by the operands (1.00 / 2 is 0.50).
            let mut result = q.normalize();
            let scale = a.scale().saturating_sub(b.scale());
            if a.mantissa() % b.mantissa() == 0 && result.scale() < scale {
                result.rescale(scale);
            }
            result
        }),
        Binary::Remainder => a.checked_rem(b),
        _ => return Err(Error::Unsupported(span)),
    }
    .ok_or_else(|| decimal_overflow(span, "RuntimeException"))?;
    // rust_decimal canonicalizes some zeroes. The shell preserves
    // significant fractional places, including for an exact remainder.
    let scale = match op {
        Binary::Add | Binary::Subtract => a.scale().max(b.scale()),
        Binary::Remainder if a.is_zero() => a.scale(),
        Binary::Remainder if a.abs() >= b.abs() => a.scale().max(b.scale()),
        Binary::Multiply
            if result.is_zero()
                && a.mantissa().unsigned_abs() <= u32::MAX as u128
                && b.mantissa().unsigned_abs() <= u32::MAX as u128
                && a.scale() + b.scale() <= 47 =>
        {
            (a.scale() + b.scale()).min(28)
        }
        _ => result.scale(),
    };
    if result.scale() < scale {
        result.rescale(scale);
    }
    Ok(decimal_value(result))
}

fn decimal_overflow(span: Span, id: &'static str) -> Error {
    Error::Invocation {
        span,
        id,
        message: "Value was either too large or too small for a Decimal.".into(),
    }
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
pub(super) fn arithmetic(
    frame: &mut Frame<'_>,
    op: Binary,
    l: &Value,
    r: &Value,
    span: Span,
) -> Result<Value, Error> {
    let unsupported = || Error::Unsupported(span);
    if matches!(l, Value::Object(_)) {
        return match op {
            Binary::Add => collections::add(frame, l, r, span),
            Binary::Multiply => collections::repeat(frame, l, r, span),
            _ => missing_operator(frame, op, l, span),
        };
    }
    // Char and Boolean have no primitive multiplication overload. Decimal
    // provides its own operator, which accepts either on the left.
    if op == Binary::Multiply
        && matches!(l, Value::Char(_) | Value::Boolean(_))
        && !matches!(r, Value::Decimal(_) | Value::BigInteger(_))
    {
        if matches!(r, Value::String(_) | Value::Utf16(_))
            || r.scalar_type().is_none() && !matches!(r, Value::Null | Value::AutomationNull)
        {
            return missing_operator(frame, op, r, span);
        }
        let lhs = members::type_name(frame, l, span)?;
        let rhs = if matches!(r, Value::Null | Value::AutomationNull) {
            "$null".into()
        } else {
            members::type_name(frame, r, span)?
        };
        return Err(Error::Invocation {
            span,
            id: "NotADefinedOperationForType",
            message: format!("The operation '[{lhs}] * [{rhs}]' is not defined."),
        });
    }
    if matches!(l, Value::BigInteger(_)) {
        return big_integer::arithmetic(frame, op, l, r, span);
    }
    // Both conversions use the original peer. In particular two strings
    // use the Int32 fallback even if one parses as a suffixed literal.
    let left = numeric_operand(l, r, span)?;
    let right = numeric_operand(r, l, span)?;
    let (l, r) = (left.as_ref().unwrap_or(l), right.as_ref().unwrap_or(r));
    if matches!(l, Value::BigInteger(_)) || matches!(r, Value::BigInteger(_)) {
        return big_integer::arithmetic(frame, op, l, r, span);
    }
    if matches!(r, Value::Object(_)) {
        if !matches!(l, Value::Decimal(_)) {
            return missing_operator(frame, op, r, span);
        }
        let source = members::type_name(frame, r, span)?;
        let method = operator_name(op);
        if let Some(detail) = object_conversion(frame, r, &source, "Decimal", span) {
            return Err(Error::Invocation {
                span,
                id: "MethodArgumentConversionInvalidCastArgument",
                message: format!(
                    r#"Cannot convert argument "1", with value: "{source}", for "{method}" to type "System.Decimal": "{detail}""#
                ),
            });
        }
        if matches!(op, Binary::Divide | Binary::Remainder) {
            return Err(Error::Invocation {
                span,
                id: "DotNetMethodException",
                message: format!(
                    r#"Exception calling "{method}" with "2" argument(s): "Attempted to divide by zero.""#
                ),
            });
        }
        return decimal_arithmetic(op, decimal(l, span)?, Decimal::ZERO, span);
    }
    if matches!(l, Value::Boolean(_)) && matches!(r, Value::Decimal(_)) && op != Binary::Multiply {
        return Err(Error::Invocation {
            span,
            id: "System.InvalidOperationException",
            message: "No coercion operator is defined between types 'System.Boolean' and 'System.Decimal'.".into(),
        });
    }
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
