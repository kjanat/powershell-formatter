use super::*;
use crate::data;
use crate::data::Argument as _;
use crate::members::catalog::Operation as Op;
use crate::utf16::Utf16;
use pwsh_runtime::Output;
use pwsh_runtime::enums::NativeEnum;
use std::hash::DefaultHasher;
use std::hash::Hash;
use std::hash::Hasher;

pub(super) fn convertible(method: Op) -> bool {
    matches!(
        method,
        Op::GetTypeCode
            | Op::ToBoolean
            | Op::ToByte
            | Op::ToChar
            | Op::ToDateTime
            | Op::ToDecimal
            | Op::ToDouble
            | Op::ToInt16
            | Op::ToInt32
            | Op::ToInt64
            | Op::ToSByte
            | Op::ToSingle
            | Op::ToType
            | Op::ToUInt16
            | Op::ToUInt32
            | Op::ToUInt64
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

pub(super) fn property(receiver: &Value, key: Property) -> Option<Value> {
    Some(match (receiver, key) {
        (Value::Rune(c), Property::Plane) => Value::Int32((*c as i32) >> 16),
        (Value::Rune(c), Property::Value) => Value::Int32(*c as i32),
        (Value::Rune(c), Property::Utf16SequenceLength) => Value::Int32(c.len_utf16() as i32),
        (Value::Rune(c), Property::Utf8SequenceLength) => Value::Int32(c.len_utf8() as i32),
        (Value::Rune(c), Property::IsAscii) => Value::Boolean(c.is_ascii()),
        (Value::Rune(c), Property::IsBmp) => Value::Boolean(c.len_utf16() == 1),
        (Value::Enum(n), Property::EnumValue) => Value::Int32(n.bits()),
        (Value::DateTime(d), Property::Ticks) => Value::Int64(d.ticks()),
        (Value::DateTime(d), Property::Kind) => Value::from(d.kind()),
        (Value::Culture(s), Property::Name) => string(s.as_ref()),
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
        Value::Object(h) if let Ok(Object::Context(ctx)) = frame.inspect(*h) => {
            return ctx.state.bits();
        }
        Value::Object(h) if let Ok(Object::Field(f)) = frame.inspect(*h) => {
            (&f.name, &f.declared).hash(&mut hasher)
        }
        Value::Object(h) => h.hash(&mut hasher),
        Value::Enum(n) => return n.bits(),
        Value::StreamingContext(n) => return n.bits(),
        Value::Rune(c) => return *c as i32,
        Value::Comparer(mode) => mode.hash(&mut hasher),
        Value::Metadata(info) => info.hash(&mut hasher),
        Value::DateTime(d) => return (d.ticks() ^ (d.ticks() >> 32)) as i32,
        Value::Culture(s) => s.hash(&mut hasher),
        Value::CultureComponent(c) => c.hash(&mut hasher),
        Value::DateOnly(n) => return *n,
        Value::TimeSpan(n) | Value::TimeOnly(n) => return (*n ^ (*n >> 32)) as i32,
        Value::Type(s) => s.hash(&mut hasher),
        Value::TypeSignature(p) => p.hash(&mut hasher),
        _ => std::mem::discriminant(v).hash(&mut hasher),
    }
    hasher.finish() as i32
}

pub(super) fn display(frame: &Frame<'_>, v: &Value, span: Span) -> Result<Value, Error> {
    Ok(string(match v {
        Value::Type(name) => display_type(name),
        Value::TypeSignature(p) => {
            crate::limits::materialized_string(frame, p.units(), span)?;
            p.to_string()
        }
        Value::Metadata(info) => super::metadata_text(frame, info, span)?,
        Value::Rune(c) => c.to_string(),
        Value::Culture(s) => s.to_string(),
        _ => display_type(&type_name(frame, v, span)?),
    }))
}

type Exception<'a> = &'a dyn Fn(&'static str, String) -> Error;
pub(super) fn serialize(
    frame: &mut Frame<'_>,
    receiver: &Value,
    method: Op,
    args: &[Value],
    span: Span,
    exception: Exception<'_>,
    bound: bool,
) -> Result<Output, Error> {
    let invalid = || Error::Invocation {
        span,
        id: "MethodCountCouldNotFindBest",
        message: invoke::count_error(method.name(), args.len()),
    };
    let runtime = |_| Error::InvalidArgumentHandle;
    if method == Op::OnDeserialization {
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
        Value::Comparer(comparer) => {
            let mode = comparer.mode();
            let ignore = mode.ignore_case();
            let mut fields = Vec::new();
            if mode.ordinal() {
                serialization::set_type(frame, *h, "System.OrdinalComparer".into(), span)?;
            } else {
                let culture =
                    pwsh_runtime::CultureInfo::new(comparer.culture(), true, mode.current());
                fields.push((
                    "_compareInfo",
                    Value::CultureComponent(culture.component("CompareInfo")),
                ));
                fields.push(("_options", Value::from(comparer.options())));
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
            let comparer = d
                .comparer()
                .string_comparer()
                .map_or(Value::Null, Value::Comparer);
            if d.order() == Order::Ordered {
                let capacity = frame.initial_capacity(*source).map_err(runtime)?;
                let view = frame.view(*source, ViewKind::Entries).map_err(runtime)?;
                if frame.execution_limits().heap_bytes.is_some() {
                    let bytes = frame
                        .list_box_growth_bytes(view)
                        .map_err(runtime)?
                        .saturating_add(pwsh_runtime::Array::allocation_bytes(
                            "Object",
                            1,
                            frame.list_count(view).map_err(runtime)?,
                        ));
                    crate::limits::heap(frame, bytes, span)?;
                }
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
                crate::limits::heap(
                    frame,
                    pwsh_runtime::Array::allocation_bytes("Object", 1, d.entries().len())
                        .saturating_mul(2),
                    span,
                )?;
                let (keys, values): (Vec<_>, Vec<_>) =
                    d.entries().map(|(k, v)| (k.clone(), v.clone())).unzip();
                let capacity = d.hash_size();
                let mut fields = vec![
                    ("LoadFactor", Value::Single(0.72)),
                    ("Version", Value::Int32(version as i32)),
                ];
                // Hashtable serializes the two legacy fields for a null comparer.
                if comparer == Value::Null {
                    fields.extend([("Comparer", Value::Null), ("HashCodeProvider", Value::Null)]);
                } else {
                    fields.push(("KeyComparer", comparer));
                }
                fields.extend([
                    ("HashSize", size(capacity, span)?),
                    ("Keys", Value::Object(frame.array(keys).map_err(runtime)?)),
                    (
                        "Values",
                        Value::Object(frame.array(values).map_err(runtime)?),
                    ),
                ]);
                fields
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
    method: Op,
    span: Span,
    parameter: &str,
    argc: usize,
) -> Result<char, Error> {
    let converted = match value {
        Value::Rune(c) => return Ok(*c),
        Value::Char(n) => char::from_u32(u32::from(*n)),
        Value::Enum(..)
        | Value::Int32(_)
        | Value::UInt32(_)
        | Value::Int16(_)
        | Value::SByte(_)
        | Value::Byte(_) => value.integer_as::<u32>().and_then(char::from_u32),
        Value::Boolean(_) => None,
        _ => {
            return Err(Error::Invocation {
                span,
                id: "MethodCountCouldNotFindBest",
                message: invoke::count_error(method.name(), argc),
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
    method: Op,
    args: &[Value],
    span: Span,
    exception: Exception<'_>,
    bound: bool,
) -> Result<Value, Error> {
    // Use the string adapter for all text comparisons and hashes so that
    // collation, ordinal casing, UTF-16 and the process hash seed agree.
    let text_call = |frame: &mut Frame<'_>, text: &[u16], operands: &[Value]| {
        let member =
            catalog::lookup_operation(Receiver::String, method).expect("shared text method");
        let overload =
            binding::choose(frame, member, operands).map_err(|failure| Error::Invocation {
                span,
                id: "MethodCountCouldNotFindBest",
                message: failure.message(method.name(), operands.len()),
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
        (_, Op::Equals, [other]) => Ok(Value::Boolean(equal(frame, receiver, other))),
        (_, Op::GetHashCode, []) => Ok(Value::Int32(hash(frame, receiver))),
        (Value::Rune(c), Op::Equals, [other, mode]) => {
            let rhs = Value::Rune(rune_argument(
                other,
                method,
                span,
                if bound { "0" } else { "other" },
                args.len(),
            )?);
            text_call(frame, c.encode_utf16(&mut [0; 2]), &[rhs, mode.clone()])
        }
        (Value::Comparer(comparer), Op::Equals, [left, right]) => {
            // Only the string overload coerces the right operand.
            let Some(left) = Utf16::string(left) else {
                return Ok(Value::Boolean(equal(frame, left, right)));
            };
            if *right == Value::NullString {
                return Ok(Value::Boolean(false));
            }
            let right = data::bind_utf16(frame, right, span)?.ok_or_else(|| Error::Invocation {
                span,
                id: "MethodCountCouldNotFindBest",
                message: invoke::count_error(method.name(), args.len()),
            })?;
            Ok(Value::Boolean(
                strings::Mode::from_comparer(comparer)
                    .compare(&left, &right)
                    .is_eq(),
            ))
        }
        (Value::Comparer(comparer), Op::GetHashCode, [value]) => {
            if matches!(value, Value::Null | Value::NullString) {
                return Err(exception(
                    "ArgumentNullException",
                    "Value cannot be null. (Parameter 'obj')".into(),
                ));
            }
            let hash = match Utf16::string(value) {
                Some(units) => strings::Mode::from_comparer(comparer).hash(&units),
                None => scalars::hash(value).unwrap_or_else(|| hash(frame, value)),
            };
            Ok(Value::Int32(hash))
        }
        _ => Err(Error::Invocation {
            span,
            id: "MethodCountCouldNotFindBest",
            message: invoke::count_error(method.name(), args.len()),
        }),
    }
}
