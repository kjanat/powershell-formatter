use super::*;
use crate::data;
use pwsh_runtime::Output;
use std::hash::DefaultHasher;
use std::hash::Hash;
use std::hash::Hasher;

pub(super) fn convertible(method: &str) -> bool {
    matches!(
        method,
        "GetTypeCode"
            | "ToBoolean"
            | "ToByte"
            | "ToChar"
            | "ToDateTime"
            | "ToDecimal"
            | "ToDouble"
            | "ToInt16"
            | "ToInt32"
            | "ToInt64"
            | "ToSByte"
            | "ToSingle"
            | "ToType"
            | "ToUInt16"
            | "ToUInt32"
            | "ToUInt64"
    )
}

pub(super) fn byref_error(element: &str, span: Span) -> Error {
    Error::Invocation {
        span,
        id: "System.InvalidOperationException",
        message: format!(
            "No coercion operator is defined between types 'System.{element}&' and 'System.Object'."
        ),
    }
}

pub(super) fn property(receiver: &Value, key: &str) -> Option<Value> {
    Some(match (receiver, key) {
        (Value::Rune(c), "VALUE") => Value::Int32(*c as i32),
        (Value::Rune(c), "UTF16SEQUENCELENGTH") => Value::Int32(c.len_utf16() as i32),
        (Value::Rune(c), "UTF8SEQUENCELENGTH") => Value::Int32(c.len_utf8() as i32),
        (Value::Rune(c), "ISASCII") => Value::Boolean(c.is_ascii()),
        (Value::Rune(c), "ISBMP") => Value::Boolean(c.len_utf16() == 1),
        (Value::TypeCode(code), "VALUE__") => Value::Int32(i32::from(*code)),
        (Value::MemberType(kind), "VALUE__") => {
            Value::Int32(if *kind == MemberKind::Method { 64 } else { 512 })
        }
        (Value::Enum(_, code), "VALUE__") => Value::Int32(*code),
        (Value::DateTime(d), "TICKS") => Value::Int64(d.ticks()),
        (Value::DateTime(d), "KIND") => Value::Enum("DateTimeKind", d.kind() as i32),
        (Value::Culture(s), "NAME") => string(s.clone()),
        _ => return None,
    })
}

pub(super) fn equal(frame: &Frame<'_>, a: &Value, b: &Value) -> bool {
    frame.equals(a, b)
}

pub(super) fn hash(frame: &Frame<'_>, v: &Value) -> i32 {
    let mut hasher = DefaultHasher::new();
    match v {
        Value::Object(h) if let Ok(Object::Entry(pair)) = frame.inspect(*h) => {
            // ValueType.GetHashCode uses the first non-null field for
            // DictionaryEntry. Follow nested entries without recursion.
            let mut field = if pair.0 == Value::Null {
                &pair.1
            } else {
                &pair.0
            };
            let mut seen = std::collections::HashSet::new();
            while let Value::Object(k) = field
                && let Ok(Object::Entry(nested)) = frame.inspect(*k)
            {
                if !seen.insert(*k) {
                    return 0;
                }
                field = if nested.0 == Value::Null {
                    &nested.1
                } else {
                    &nested.0
                };
            }
            match field {
                Value::Object(k) => k.hash(&mut hasher),
                Value::Decimal(d) => d.normalized().hash(&mut hasher),
                Value::Single(f) if *f == 0.0 => 0.hash(&mut hasher),
                Value::Double(f) if *f == 0.0 => 0.hash(&mut hasher),
                Value::Utf16(s) => s.as_ref().iter().for_each(|unit| unit.hash(&mut hasher)),
                Value::String(s) => s.encode_utf16().for_each(|unit| unit.hash(&mut hasher)),
                _ => data::scalar_string(field).hash(&mut hasher),
            }
        }
        Value::Object(h) => h.hash(&mut hasher),
        Value::TypeCode(n) => return i32::from(*n),
        Value::Enum(_, n) | Value::StreamingContext(n) => return *n,
        Value::Rune(c) => return *c as i32,
        Value::Comparer(mode) => mode.hash(&mut hasher),
        Value::DateTime(d) => return (d.ticks() ^ (d.ticks() >> 32)) as i32,
        Value::Culture(s) | Value::Type(s) => s.hash(&mut hasher),
        _ => std::mem::discriminant(v).hash(&mut hasher),
    }
    hasher.finish() as i32
}

pub(super) fn display(
    frame: &Frame<'_>,
    v: &Value,
    args: &[Value],
    span: Span,
) -> Result<Value, Error> {
    Ok(string(match v {
        Value::Type(name) => display_type(name),
        Value::Rune(c) => c.to_string(),
        Value::Culture(s) => s.to_string(),
        Value::Enum(..) | Value::TypeCode(_) => {
            let (ty, n) = match v {
                Value::Enum(ty, n) => (*ty, *n),
                Value::TypeCode(n) => ("TypeCode", i32::from(*n)),
                _ => unreachable!(),
            };
            let format = match args.first() {
                Some(Value::String(s)) => s.as_ref(),
                _ => "G",
            };
            match format.to_ascii_uppercase().as_str() {
                "D" => n.to_string(),
                "X" => format!("{n:08X}"),
                "" | "G" | "F" => {
                    types::enum_name(ty, n).map_or_else(|| n.to_string(), str::to_owned)
                }
                _ => {
                    return Err(Error::Invocation {
                        span,
                        id: "FormatException",
                        message: invoke::call_error(
                            "ToString",
                            args.len(),
                            "Format string can be only \"G\", \"g\", \"X\", \"x\", \"F\", \"f\", \"D\" or \"d\".",
                        ),
                    });
                }
            }
        }
        _ => display_type(&type_name(frame, v, span)?),
    }))
}

type Exception<'a> = &'a dyn Fn(&'static str, String) -> Error;
pub(super) fn field(
    frame: &mut Frame<'_>,
    h: Handle,
    method: &str,
    args: &[Value],
    span: Span,
    exception: Exception<'_>,
    bound: bool,
) -> Result<Value, Error> {
    let name = data::join_string(frame, &args[0], span)
        .unwrap_or(type_name(frame, &args[0], span).unwrap_or_default());
    let target = match method {
        "GetValue" => match &args[1] {
            Value::Null => {
                return Err(exception(
                    "ArgumentNullException",
                    "Value cannot be null. (Parameter 'type')".into(),
                ));
            }
            Value::Type(t) => t.to_string(),
            ty => {
                let text = data::scalar_string(ty).unwrap_or_default();
                let Ok(Value::Type(t)) = types::literal(&text, span) else {
                    let from = type_name(frame, ty, span)?;
                    let param = if bound { "1" } else { "type" };
                    return Err(Error::Invocation {
                        span,
                        id: "MethodArgumentConversionInvalidCastArgument",
                        message: format!(
                            r#"Cannot convert argument "{param}", with value: "{text}", for "GetValue" to type "System.Type": "Cannot convert the "{text}" value of type "{from}" to type "System.Type".""#
                        ),
                    });
                };
                t.to_string()
            }
        },
        "GetInt32" | "GetBoolean" | "GetSingle" => format!("System.{}", &method[3..]),
        _ => return Err(Error::Unsupported(span)),
    };
    let Object::SerializationInfo(info) =
        frame.inspect(h).map_err(|_| Error::InvalidArgumentHandle)?
    else {
        return Err(Error::InvalidArgumentHandle);
    };
    let value = info
        .fields
        .iter()
        .find(|(k, _)| *k == name)
        .map(|(_, v)| v.clone())
        .ok_or_else(|| {
            exception(
                "SerializationException",
                format!("Member '{name}' was not found."),
            )
        })?;
    if value == Value::Null
        || target == "System.Object"
        || target == type_name(frame, &value, span)?
    {
        return Ok(value);
    }
    if value.scalar_type().is_some() {
        return scalars::invoke(
            frame,
            &value,
            "ToType",
            &[Value::Type(target.into()), Value::Null],
            span,
            exception,
            bound,
        )?
        .ok_or(Error::Unsupported(span));
    }
    if target == "System.Array"
        && matches!(value,Value::Object(id) if matches!(frame.inspect(id),Ok(Object::Array(_))))
    {
        return Ok(value);
    }
    Err(exception(
        "InvalidCastException",
        "Object must implement IConvertible.".into(),
    ))
}

pub(super) fn serialize(
    frame: &mut Frame<'_>,
    receiver: &Value,
    method: &str,
    args: &[Value],
    span: Span,
    exception: Exception<'_>,
    bound: bool,
) -> Result<Output, Error> {
    let invalid = || Error::Invocation {
        span,
        id: "MethodCountCouldNotFindBest",
        message: invoke::count_error(method, args.len()),
    };
    let runtime = |_| Error::InvalidArgumentHandle;
    if method == "OnDeserialization" {
        if let Value::Object(h) = receiver
            && let Ok(Object::Dictionary(d)) = frame.inspect(*h)
            && d.order() == Order::Ordered
        {
            return Err(exception(
                "SerializationException",
                "OnDeserialization method was called while the object was not being deserialized."
                    .into(),
            ));
        }
        return Ok(None);
    }
    let [info, ctx] = args else {
        return Err(invalid());
    };
    if !matches!(ctx, Value::StreamingContext(_)) {
        if matches!(receiver, Value::Object(_)) {
            return Err(invalid());
        }
        let param = if bound { "1" } else { "context" };
        let ty = "System.Runtime.Serialization.StreamingContext";
        let value = data::scalar_string(ctx).unwrap_or_default();
        let reason = if *ctx == Value::Null {
            format!(r#"Cannot convert null to type "{ty}"."#)
        } else {
            format!(r#"Cannot convert value "{value}" to type "{ty}"."#)
        };
        return Err(Error::Invocation {
            span,
            id: "MethodArgumentConversionInvalidCastArgument",
            message: format!(
                r#"Cannot convert argument "{param}", with value: "{value}", for "GetObjectData" to type "{ty}": "{reason}""#
            ),
        });
    }
    if *info == Value::Null {
        return Err(exception(
            "ArgumentNullException",
            "Value cannot be null. (Parameter 'info')".into(),
        ));
    }
    let Value::Object(h) = info else {
        return Err(invalid());
    };
    let Object::SerializationInfo(info) = frame.inspect(*h).map_err(runtime)? else {
        return Err(invalid());
    };
    let mut existing = info.fields.clone();
    let fields = match receiver {
        Value::Decimal(d) => {
            let [lo, mid, hi] = d.coefficient;
            let flags = (u32::from(d.negative) << 31) | (u32::from(d.scale()) << 16);
            vec![
                ("flags", Value::Int32(flags as i32)),
                ("hi", Value::Int32(hi as i32)),
                ("lo", Value::Int32(lo as i32)),
                ("mid", Value::Int32(mid as i32)),
            ]
        }
        Value::Object(source) => {
            let Object::Dictionary(d) = frame.inspect(*source).map_err(runtime)? else {
                return Err(invalid());
            };
            let comparer = Value::Comparer("OrdinalIgnoreCase");
            if d.order() == Order::Ordered {
                let capacity = frame.initial_capacity(*source).map_err(runtime)?;
                let view = frame.view(*source, ViewKind::Entries).map_err(runtime)?;
                let items = frame.list_boxes(view).map_err(runtime)?;
                vec![
                    ("KeyComparer", comparer),
                    ("ReadOnly", Value::Boolean(frame.is_read_only(*source))),
                    ("InitialCapacity", size(capacity, span)?),
                    (
                        "ArrayList",
                        Value::Object(frame.array(items).map_err(runtime)?),
                    ),
                ]
            } else {
                let version = d.version();
                let (keys, values): (Vec<_>, Vec<_>) =
                    d.entries().map(|(k, v)| (k.clone(), v.clone())).unzip();
                let capacity = d.hash_size();
                vec![
                    ("LoadFactor", Value::Single(0.72)),
                    ("Version", Value::Int32(version as i32)),
                    ("KeyComparer", comparer),
                    ("HashSize", size(capacity, span)?),
                    ("Keys", Value::Object(frame.array(keys).map_err(runtime)?)),
                    (
                        "Values",
                        Value::Object(frame.array(values).map_err(runtime)?),
                    ),
                ]
            }
        }
        _ => return Err(invalid()),
    };
    // SerializationInfo.AddValue commits fields in order. A duplicate
    // leaves any fields written before it available to the caller.
    for (name, value) in fields {
        if existing.iter().any(|(key, _)| *key == name) {
            frame
                .set_serialization_fields(*h, existing)
                .map_err(runtime)?;
            return Err(exception(
                "SerializationException",
                "Cannot add the same member twice to a SerializationInfo object.".into(),
            ));
        }
        existing.push((name, value));
    }
    frame
        .set_serialization_fields(*h, existing)
        .map_err(runtime)?;
    Ok(None)
}

// A Rune argument may bind through the public Char, Int32 or UInt32
// constructor. A plain string or an Int64 is not an implicit Rune.
fn rune_argument(value: &Value, span: Span, bound: bool) -> Result<Value, Error> {
    let converted = match value {
        Value::Rune(_) => return Ok(value.clone()),
        Value::Char(n) => char::from_u32(u32::from(*n)),
        Value::Int32(_) | Value::UInt32(_) | Value::Int16(_) | Value::SByte(_) | Value::Byte(_) => {
            data::integer(value)
                .and_then(|n| u32::try_from(n).ok())
                .and_then(char::from_u32)
        }
        Value::Boolean(_) => None,
        _ => {
            return Err(Error::Invocation {
                span,
                id: "MethodCountCouldNotFindBest",
                message: invoke::count_error("Equals", 2),
            });
        }
    };
    converted.map(Value::Rune).ok_or_else(|| {
        let text = data::scalar_string(value).unwrap_or_else(|| char::REPLACEMENT_CHARACTER.to_string());
        let parameter = if bound { "0" } else { "other" };
        let detail = match value {
            Value::Boolean(_) => "Invalid cast from 'System.Boolean' to 'System.Text.Rune'.",
            Value::Char(_) => "Specified argument was out of the range of valid values. (Parameter 'ch')",
            _ => "Specified argument was out of the range of valid values. (Parameter 'value')",
        };
        Error::Invocation {
            span,
            id: "MethodArgumentConversionInvalidCastArgument",
            message: format!(
                r#"Cannot convert argument "{parameter}", with value: "{text}", for "Equals" to type "System.Text.Rune": "Cannot convert value "{text}" to type "System.Text.Rune". Error: "{detail}"""#
            ),
        }
    })
}

pub(super) fn comparison(
    frame: &mut Frame<'_>,
    receiver: &Value,
    method: &str,
    args: &[Value],
    span: Span,
    exception: Exception<'_>,
    bound: bool,
) -> Result<Value, Error> {
    // Use the string adapter for all text comparisons and hashes so that
    // collation, ordinal casing, UTF-16 and the process hash seed agree.
    let mut text_call = |text: &[u16], operands: &[Value]| {
        strings::invoke_utf16(
            frame,
            text,
            method,
            operands,
            span,
            exception,
            bound.then_some(args.len()),
        )
        .map(|result| result.expect("string comparison returns a value"))
    };
    match (receiver, method, args) {
        (_, "Equals", [other]) => Ok(Value::Boolean(equal(frame, receiver, other))),
        (_, "GetHashCode", []) => Ok(Value::Int32(hash(frame, receiver))),
        (Value::Rune(c), "Equals", [other, mode]) => {
            let rhs = rune_argument(other, span, bound)?;
            text_call(c.encode_utf16(&mut [0; 2]), &[rhs, mode.clone()])
        }
        (Value::Comparer(mode), "Equals", [left, right]) => {
            // The first argument selects Equals(String,String) or
            // Equals(Object,Object). Only the former coerces the right side.
            let args = [right.clone(), string(*mode)];
            match left {
                Value::String(s) => text_call(&s.encode_utf16().collect::<Vec<_>>(), &args),
                Value::Utf16(units) => text_call(units, &args),
                _ => Ok(Value::Boolean(equal(frame, left, right))),
            }
        }
        (Value::Comparer(mode), "GetHashCode", [value]) => {
            let args = [string(*mode)];
            match value {
                Value::Null => Err(exception(
                    "ArgumentNullException",
                    "Value cannot be null. (Parameter 'obj')".into(),
                )),
                Value::String(s) => text_call(&s.encode_utf16().collect::<Vec<_>>(), &args),
                Value::Utf16(units) => text_call(units, &args),
                _ => Ok(Value::Int32(
                    scalars::hash(value).unwrap_or_else(|| hash(frame, value)),
                )),
            }
        }
        _ => Err(Error::Invocation {
            span,
            id: "MethodCountCouldNotFindBest",
            message: invoke::count_error(method, args.len()),
        }),
    }
}
