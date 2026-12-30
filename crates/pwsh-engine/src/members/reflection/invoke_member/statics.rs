//! Native static and constructor adapters for supported value families.
use super::*;
use catalog::Adapter;

pub(super) fn field(call: &Call<'_>, m: &catalog::Member) -> Result<Value, Error> {
    match (call.name, m.adapter) {
        ("System.Boolean", Adapter::TrueString) => Ok(string("True")),
        ("System.Boolean", Adapter::FalseString) => Ok(string("False")),
        (ty, Adapter::MinValue) if data::type_name(ty).is_some() => Ok(match ty {
            "System.SByte" => Value::SByte(i8::MIN),
            "System.Int16" => Value::Int16(i16::MIN),
            "System.Int32" => Value::Int32(i32::MIN),
            "System.Int64" => Value::Int64(i64::MIN),
            "System.Single" => Value::Single(f32::MIN),
            "System.Double" => Value::Double(f64::MIN),
            "System.Decimal" => {
                Value::Decimal(pwsh_runtime::Decimal::new([u32::MAX; 3], true, 0).unwrap())
            }
            _ => Value::default_for(simple(ty)).ok_or(Error::Unsupported(call.span))?,
        }),
        _ => types::static_value(call.name, m.name, call.span),
    }
}
pub(super) fn create(
    frame: &mut Frame<'_>,
    call: &Call<'_>,
    args: &[Value],
) -> Result<Output, Error> {
    let unsupported = || Error::Unsupported(call.span);
    Ok(Some(match (call.name, args) {
        ("System.String", [Value::Char(c), Value::Int32(count)]) => {
            let count=usize::try_from(*count).map_err(|_|{
                let detail=format!("count ('{count}') must be a non-negative value. (Parameter 'count')\nActual value was {count}.");
                call.error("ArgumentOutOfRangeException",detail)
            })?;
            if count > data::MAX_ARRAY_ITEMS {
                return Err(unsupported());
            }
            Value::from_utf16(&vec![*c; count])
        }
        ("System.String", [Value::Object(h), rest @ ..]) => {
            let Object::Array(chars) = frame.inspect(*h).map_err(|_| unsupported())? else {
                return Err(unsupported());
            };
            let chars = if let [Value::Int32(start), Value::Int32(count)] = rest {
                let range = || {
                    call.error(
                        "ArgumentOutOfRangeException",
                        "Index and length must refer to a location within the string.",
                    )
                };
                let start = usize::try_from(*start).map_err(|_| range())?;
                let count = usize::try_from(*count).map_err(|_| range())?;
                chars.get(start..start + count).ok_or_else(range)?
            } else {
                &chars[..]
            };
            let units = chars
                .iter()
                .map(|value| match value {
                    Value::Char(c) => Ok(*c),
                    _ => Err(unsupported()),
                })
                .collect::<Result<Vec<_>, _>>()?;
            Value::from_utf16(&units)
        }
        ("System.Collections.Hashtable", []) => {
            Value::Object(frame.dictionary_with_comparer(
                Order::Unordered,
                pwsh_runtime::DictionaryComparer::Default,
            ))
        }
        ("System.Collections.Specialized.OrderedDictionary", []) => {
            Value::Object(frame.dictionary_with_comparer(
                Order::Ordered,
                pwsh_runtime::DictionaryComparer::Default,
            ))
        }
        ("System.Collections.Specialized.StringCollection", []) => {
            Value::Object(frame.string_collection(Vec::new()))
        }
        (owner, _) => types::construct(frame, owner, "new", args, call.span)?,
    }))
}
fn concatenate(
    frame: &mut Frame<'_>,
    values: &[Value],
    separator: &[u16],
    span: Span,
) -> Result<Value, Error> {
    let mut result = Vec::new();
    for (i, v) in values.iter().enumerate() {
        if i != 0 {
            result.extend_from_slice(separator)
        }
        match v {
            Value::Null | Value::NullString => {}
            Value::Char(c) => result.push(*c),
            Value::Utf16(s) => result.extend_from_slice(s),
            Value::String(s) => result.extend(s.encode_utf16()),
            _ => result.extend(
                data::join_string(frame, v, span)
                    .ok_or(Error::Unsupported(span))?
                    .encode_utf16(),
            ),
        }
        if result.len() > data::MAX_ARRAY_ITEMS {
            return Err(Error::Unsupported(span));
        }
    }
    Ok(Value::from_utf16(&result))
}
pub(super) fn invoke(
    frame: &mut Frame<'_>,
    call: &Call<'_>,
    m: &catalog::Member,
    args: &[Value],
) -> Result<Output, Error> {
    let unsupported = || Error::Unsupported(call.span);
    let result = match (call.name, m.adapter, args) {
        ("System.String", Adapter::Concat, values) => {
            if let [v @ Value::Object(_)] = values
                && m.parameters.ends_with("[]")
            {
                let items = arguments(frame, v);
                concatenate(frame, &items, &[], call.span)?
            } else {
                concatenate(frame, values, &[], call.span)?
            }
        }
        ("System.String", Adapter::Join, [sep, v, rest @ ..])
            if parts(m.parameters)
                .nth(1)
                .is_some_and(|p| p.ends_with("[]")) =>
        {
            let separator = data::scalar_string(sep)
                .ok_or_else(unsupported)?
                .encode_utf16()
                .collect::<Vec<_>>();
            let items = arguments(frame, v);
            let slice = match rest {
                [] => items.as_slice(),
                [Value::Int32(start), Value::Int32(count)] => {
                    let range = || {
                        call.error(
                            "ArgumentOutOfRangeException",
                            "Index and count must refer to a location within the array.",
                        )
                    };
                    let start = usize::try_from(*start).map_err(|_| range())?;
                    let count = usize::try_from(*count).map_err(|_| range())?;
                    items.get(start..start + count).ok_or_else(range)?
                }
                _ => return Err(unsupported()),
            };
            concatenate(frame, slice, &separator, call.span)?
        }
        ("System.String", Adapter::IsNullOrEmpty | Adapter::IsNullOrWhiteSpace, [v]) => {
            Value::Boolean(match v {
                Value::Null => true,
                Value::String(s) if m.adapter == Adapter::IsNullOrWhiteSpace => s.trim().is_empty(),
                Value::String(s) => s.is_empty(),
                Value::Utf16(s) => s.is_empty(),
                _ => false,
            })
        }
        ("System.String" | "System.Object" | "System.DateTime", Adapter::Equals, [a, b]) => {
            Value::Boolean(frame.equals(a, b))
        }
        (
            "System.String",
            method @ (Adapter::CompareOrdinal | Adapter::Compare | Adapter::Equals),
            [a, b, options @ ..],
        ) => {
            use pwsh_runtime::enums::StringComparison;
            let mode = match options {
                [] if method == Adapter::CompareOrdinal => StringComparison::Ordinal,
                [] | [Value::Boolean(false)] => StringComparison::CurrentCulture,
                [Value::Enum(pwsh_runtime::EnumValue::StringComparison(mode))] => *mode,
                [Value::Boolean(true)] => StringComparison::CurrentCultureIgnoreCase,
                _ => return Err(unsupported()),
            };
            let comparison = match (a, b) {
                (Value::Null, Value::Null) => 0,
                (Value::Null, _) => -1,
                (_, Value::Null) => 1,
                _ => strings::compare_collection_strings(a, b, mode).ok_or_else(unsupported)?,
            };
            if method == Adapter::Equals {
                Value::Boolean(comparison == 0)
            } else {
                Value::Int32(comparison)
            }
        }
        (owner, method @ (Adapter::Min | Adapter::Max), [a, b])
            if data::type_name(owner).is_some() =>
        {
            let first = match (a, b) {
                (Value::Double(x), Value::Double(y)) => {
                    return Ok(Some(Value::Double(float_extreme(
                        *x,
                        *y,
                        method == Adapter::Max,
                    ))));
                }
                (Value::Single(x), Value::Single(y)) => {
                    return Ok(Some(Value::Single(float_extreme(
                        f64::from(*x),
                        f64::from(*y),
                        method == Adapter::Max,
                    ) as f32)));
                }
                (Value::Decimal(_), Value::Decimal(_)) => {
                    let Some(Value::Int32(cmp)) = scalars::invoke(
                        frame,
                        a,
                        crate::members::catalog::Operation::CompareTo,
                        std::slice::from_ref(b),
                        call.span,
                        call.exception,
                        false,
                    )?
                    else {
                        return Err(unsupported());
                    };
                    cmp > 0
                }
                _ => {
                    data::integer(a).ok_or_else(unsupported)?
                        > data::integer(b).ok_or_else(unsupported)?
                }
            };
            if first == (method == Adapter::Max) {
                a.clone()
            } else {
                b.clone()
            }
        }
        (owner, Adapter::Abs, [v]) if data::type_name(owner).is_some() => {
            match v {
                Value::Double(n) => Value::Double(n.abs()),
                Value::Single(n) => Value::Single(n.abs()),
                Value::Decimal(d) => Value::Decimal(
                    pwsh_runtime::Decimal::new(d.coefficient, false, d.scale())
                        .ok_or_else(unsupported)?,
                ),
                _ => {
                    let n = data::integer(v).ok_or_else(unsupported)?;
                    if n >= 0 {
                        v.clone()
                    } else {
                        let overflow = || {
                            call.error("OverflowException","Negating the minimum value of a twos complement number is invalid.")
                        };
                        let n = i64::try_from(-n).map_err(|_| overflow())?;
                        data::convert(frame, owner, Value::Int64(n), call.span)
                            .map_err(|_| overflow())?
                    }
                }
            }
        }
        ("System.DateTime", Adapter::Compare, [Value::DateTime(a), Value::DateTime(b)]) => {
            Value::Int32(a.ticks().cmp(&b.ticks()) as i32)
        }
        (owner, Adapter::Parse, [s, rest @ ..])
            if rest.len() <= 1
                && (data::type_name(owner).is_some() || owner == "System.DateTime") =>
        {
            if s == &Value::Null {
                return Err(call.null("s"));
            }
            let provider = rest.first().cloned().unwrap_or(Value::Null);
            return scalars::invoke(
                frame,
                s,
                crate::members::catalog::Operation::conversion_to(simple(owner))
                    .ok_or_else(unsupported)?,
                &[provider],
                call.span,
                call.exception,
                false,
            );
        }
        (owner, Adapter::Getter(key), []) => types::static_value(owner, key, call.span)?,
        (owner, _, _) => types::construct(frame, owner, m.name, args, call.span)?,
    };
    Ok(Some(result))
}

fn float_extreme(a: f64, b: f64, max: bool) -> f64 {
    if a.is_nan() {
        return a;
    }
    if b.is_nan() {
        return b;
    }
    let larger = if a == b { !a.is_sign_negative() } else { a > b };
    if larger == max { a } else { b }
}
