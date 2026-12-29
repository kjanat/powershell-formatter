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
        (Value::Rune(c), "PLANE") => Value::Int32((*c as i32) >> 16),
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
        (Value::Culture(s), "NAME") => string(s.as_ref()),
        _ => return None,
    })
}

pub(super) fn equal(frame: &Frame<'_>, a: &Value, b: &Value) -> bool {
    frame.equals(a, b)
}

pub(super) fn hash(frame: &Frame<'_>, v: &Value) -> i32 {
    let mut hasher = DefaultHasher::new();
    match v {
        Value::Object(h) if let Ok(Object::Entry(_)) = frame.inspect(*h) => {
            let Some(field) = frame.key(v).entry_hash_field() else {
                return 0;
            };
            match field {
                Value::Object(k) if let Ok(Object::Context(ctx)) = frame.inspect(*k) => {
                    ctx.state.hash(&mut hasher)
                }
                Value::StreamingContext(state) => state.hash(&mut hasher),
                Value::Object(k) if let Ok(Object::Field(f)) = frame.inspect(*k) => {
                    (&f.name, &f.declared).hash(&mut hasher)
                }
                Value::Object(k) => k.hash(&mut hasher),
                Value::Decimal(d) => d.normalized().hash(&mut hasher),
                Value::Single(f) if *f == 0.0 => 0.hash(&mut hasher),
                Value::Double(f) if *f == 0.0 => 0.hash(&mut hasher),
                Value::Utf16(s) => s.as_ref().iter().for_each(|unit| unit.hash(&mut hasher)),
                Value::String(s) => s.encode_utf16().for_each(|unit| unit.hash(&mut hasher)),
                _ => data::scalar_string(field).hash(&mut hasher),
            }
        }
        Value::Object(h) if let Ok(Object::Context(ctx)) = frame.inspect(*h) => return ctx.state,
        Value::Object(h) if let Ok(Object::Field(f)) = frame.inspect(*h) => {
            (&f.name, &f.declared).hash(&mut hasher)
        }
        Value::Object(h) => h.hash(&mut hasher),
        Value::TypeCode(n) => return i32::from(*n),
        Value::Enum(_, n) | Value::StreamingContext(n) => return *n,
        Value::Rune(c) => return *c as i32,
        Value::Comparer(mode) => mode.hash(&mut hasher),
        Value::Metadata(info) => info.hash(&mut hasher),
        Value::DateTime(d) => return (d.ticks() ^ (d.ticks() >> 32)) as i32,
        Value::Culture(s) => s.hash(&mut hasher),
        Value::CultureComponent(c) => c.hash(&mut hasher),
        Value::DateOnly(n) => return *n,
        Value::TimeSpan(n) | Value::TimeOnly(n) => return (*n ^ (*n >> 32)) as i32,
        Value::Type(s) => s.hash(&mut hasher),
        _ => std::mem::discriminant(v).hash(&mut hasher),
    }
    hasher.finish() as i32
}

pub(super) fn display(frame: &Frame<'_>, v: &Value, span: Span) -> Result<Value, Error> {
    Ok(string(match v {
        Value::Type(name) => display_type(name),
        Value::Metadata(info) => info.text.to_string(),
        Value::Rune(c) => c.to_string(),
        Value::Culture(s) => s.to_string(),
        _ => display_type(&type_name(frame, v, span)?),
    }))
}

type Exception<'a> = &'a dyn Fn(&'static str, String) -> Error;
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
    if !matches!(ctx, Value::StreamingContext(_))
        && !matches!(ctx,Value::Object(h) if matches!(frame.inspect(*h), Ok(Object::Context(_))))
    {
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
    if *info == Value::Null && matches!(receiver, Value::Comparer(_)) {
        return Err(exception(
            "NullReferenceException",
            "Object reference not set to an instance of an object.".into(),
        ));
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
    let Object::SerializationInfo(_) = frame.inspect(*h).map_err(runtime)? else {
        return Err(invalid());
    };

    let fields = match receiver {
        Value::Comparer(mode) => {
            let ignore = mode.ends_with("IgnoreCase");
            let mut fields = Vec::new();
            if mode.starts_with("Ordinal") {
                frame
                    .set_serialization_type(*h, "System.OrdinalComparer".into())
                    .map_err(runtime)?;
            } else {
                let culture = pwsh_runtime::CultureInfo::from(if mode.starts_with("Current") {
                    "en-US"
                } else {
                    ""
                });
                fields.push((
                    "_compareInfo",
                    Value::CultureComponent(culture.component("CompareInfo")),
                ));
                fields.push((
                    "_options",
                    Value::Enum("System.Globalization.CompareOptions", i32::from(ignore)),
                ));
            }
            fields.push(("_ignoreCase", Value::Boolean(ignore)));
            fields
        }
        Value::DateTime(date) => vec![
            ("ticks", Value::Int64(date.ticks())),
            ("dateData", Value::UInt64(date.date_data())),
        ],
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
        serialization::add(frame, *h, name.into(), value, None, span, exception)?;
    }
    Ok(None)
}

// A Rune argument may bind through the public Char, Int32 or UInt32
// constructor. A plain string or an Int64 is not an implicit Rune.
pub(super) fn rune_argument(
    value: &Value,
    method: &str,
    span: Span,
    parameter: &str,
    argc: usize,
) -> Result<char, Error> {
    let converted = match value {
        Value::Rune(c) => return Ok(*c),
        Value::Char(n) => char::from_u32(u32::from(*n)),
        Value::Enum(..)
        | Value::MemberType(_)
        | Value::TypeCode(_)
        | Value::Int32(_)
        | Value::UInt32(_)
        | Value::Int16(_)
        | Value::SByte(_)
        | Value::Byte(_) => data::integer(value)
            .and_then(|n| u32::try_from(n).ok())
            .and_then(char::from_u32),
        Value::Boolean(_) => None,
        _ => {
            return Err(Error::Invocation {
                span,
                id: "MethodCountCouldNotFindBest",
                message: invoke::count_error(method, argc),
            });
        }
    };
    converted.ok_or_else(|| {
        let text = data::scalar_string(value).unwrap_or_else(|| char::REPLACEMENT_CHARACTER.to_string());
        let detail = match value {
            Value::Boolean(_) => "Invalid cast from 'System.Boolean' to 'System.Text.Rune'.",
            Value::Char(_) => "Specified argument was out of the range of valid values. (Parameter 'ch')",
            _ => "Specified argument was out of the range of valid values. (Parameter 'value')",
        };
        Error::Invocation {
            span,
            id: "MethodArgumentConversionInvalidCastArgument",
            message: format!(
                r#"Cannot convert argument "{parameter}", with value: "{text}", for "{method}" to type "System.Text.Rune": "Cannot convert value "{text}" to type "System.Text.Rune". Error: "{detail}"""#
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
        let member =
            catalog::lookup(Receiver::String, &identifier(method)).expect("shared text method");
        let overload =
            binding::choose(frame, member, operands).map_err(|failure| Error::Invocation {
                span,
                id: "MethodCountCouldNotFindBest",
                message: failure.message(method, operands.len()),
            })?;
        let call = binding::Call {
            method: member,
            overload,
            args: operands,
            span,
            bound,
            exception,
        };
        strings::invoke_utf16(frame, text, &call, bound.then_some(args.len()))
            .map(|result| result.expect("string comparison returns a value"))
    };
    match (receiver, method, args) {
        (_, "Equals", [other]) => Ok(Value::Boolean(equal(frame, receiver, other))),
        (_, "GetHashCode", []) => Ok(Value::Int32(hash(frame, receiver))),
        (Value::Rune(c), "Equals", [other, mode]) => {
            let rhs = Value::Rune(rune_argument(
                other,
                method,
                span,
                if bound { "0" } else { "other" },
                args.len(),
            )?);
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
                Value::Null | Value::NullString => Err(exception(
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
