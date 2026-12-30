//! Native adapted members. Reading a method creates a first-class value.
//! Direct calls perform method lookup even if a dictionary key shadows it.
mod auxiliary;
mod binding;
mod buffers;
mod calendar;
mod catalog;
mod collections;
pub(super) mod cursors;
mod extra;
mod reflection;
pub(crate) use reflection::metadata_text;
mod scalars;
pub(super) mod serialization;
mod strings;
pub(super) mod types;
use pwsh_runtime::CursorKind;
use pwsh_runtime::EnumValue;

mod invoke;
pub(super) use invoke::invoke;
pub(super) use invoke::invoke_expression;

use super::Error;
use super::identifier;
use catalog::Property;
use pwsh_ast::Span;
use pwsh_runtime::BoundMember;
use pwsh_runtime::DictionaryView;
use pwsh_runtime::Frame;
use pwsh_runtime::Handle;
use pwsh_runtime::MemberKind;
use pwsh_runtime::Object;
use pwsh_runtime::Operation;
use pwsh_runtime::Order;
use pwsh_runtime::TypeRef;
use pwsh_runtime::Value;
use pwsh_runtime::ViewKind;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
enum Receiver {
    Secondary,
    CharCursor,
    RuneCursor,
    ArrayCursor,
    HashCursor,
    OrderedCursor,
    ListCursor,
    RangeCursor,
    StringCursor,
    Reference,
    Serialization,
    FieldCursor,
    Field,
    TypeCode,
    DateTime,
    Rune,
    Culture,
    Comparison,
    Options,
    Normalization,
    Comparer,
    Context,
    Converter,
    NullString,
    Entry,
    Entries,
    Type,
    StringCollection,
    String,
    Boolean,
    Int32,
    Byte,
    SByte,
    Int16,
    UInt16,
    UInt32,
    Int64,
    UInt64,
    Single,
    Double,
    Decimal,

    Char,
    MemberType,
    Hashtable,
    Ordered,
    Array,
    View,
    OrderedView,
    Method,
    Property,
}

fn receiver_type(frame: &Frame<'_>, value: &Value) -> Option<Receiver> {
    Some(match value {
        Value::Enum(EnumValue::TypeCode(_)) => Receiver::TypeCode,
        Value::DateTime(_) => Receiver::DateTime,
        Value::DateOnly(_)
        | Value::TimeOnly(_)
        | Value::TimeSpan(_)
        | Value::CultureComponent(_) => Receiver::Secondary,
        Value::Rune(_) => Receiver::Rune,
        Value::Culture(_) => Receiver::Culture,
        Value::Comparer(_) => Receiver::Comparer,
        Value::StreamingContext(_) => Receiver::Context,
        Value::NullString => Receiver::NullString,
        Value::Enum(EnumValue::StringSplitOptions(_)) => Receiver::Options,
        Value::Enum(
            EnumValue::NormalizationForm(_) | EnumValue::UninitializedNormalizationForm,
        ) => Receiver::Normalization,
        Value::Enum(EnumValue::PSMemberTypes(_)) => Receiver::MemberType,
        Value::Enum(_) => Receiver::Comparison,
        Value::String(_) | Value::Utf16(_) => Receiver::String,
        Value::Type(_) | Value::TypeSignature(_) => Receiver::Type,
        Value::Metadata(_) | Value::BigInteger(_) => Receiver::Secondary,
        Value::Boolean(_) => Receiver::Boolean,
        Value::Int32(_) => Receiver::Int32,
        Value::Byte(_) => Receiver::Byte,
        Value::SByte(_) => Receiver::SByte,
        Value::Int16(_) => Receiver::Int16,
        Value::UInt16(_) => Receiver::UInt16,
        Value::UInt32(_) => Receiver::UInt32,
        Value::Int64(_) => Receiver::Int64,
        Value::UInt64(_) => Receiver::UInt64,
        Value::Single(_) => Receiver::Single,
        Value::Double(_) => Receiver::Double,
        Value::Decimal(_) => Receiver::Decimal,

        Value::Char(_) => Receiver::Char,
        Value::Object(h) => match frame.inspect(*h).ok()? {
            Object::Dictionary(d) => match d.order() {
                Order::Ordered => Receiver::Ordered,
                Order::Unordered => Receiver::Hashtable,
            },
            Object::Array(a) if a.sequence().is_some() => Receiver::Secondary,
            Object::Array(_) => Receiver::Array,
            Object::List(_) => Receiver::Entries,
            Object::Reference(_) => Receiver::Reference,
            Object::Managed(_) => return None,
            Object::FormatterConverter => Receiver::Converter,
            Object::FieldCursor(_) => Receiver::FieldCursor,
            Object::Field(_) => Receiver::Field,
            Object::Context(_) => Receiver::Context,
            Object::SerializationInfo(_) => Receiver::Serialization,
            Object::Enumerator(e) => match e.kind {
                CursorKind::Array => Receiver::ArrayCursor,
                CursorKind::Chars => Receiver::CharCursor,
                CursorKind::Runes => Receiver::RuneCursor,
                CursorKind::Hashtable => Receiver::HashCursor,
                CursorKind::Ordered => Receiver::OrderedCursor,
                CursorKind::List => Receiver::ListCursor,
                CursorKind::ListRange => Receiver::RangeCursor,
                CursorKind::Strings => Receiver::StringCursor,
            },
            Object::Entry(_) => Receiver::Entry,
            Object::View(v) if v.kind == ViewKind::Entries => Receiver::Entries,
            Object::StringCollection(_) => Receiver::StringCollection,
            Object::Member(m) => match m.operation.kind() {
                MemberKind::Method => Receiver::Method,
                MemberKind::ParameterizedProperty => Receiver::Property,
            },
            Object::View(v) => match frame.inspect(v.dictionary).ok()? {
                Object::Dictionary(d) if d.order() == Order::Ordered => Receiver::OrderedView,
                _ => Receiver::View,
            },
        },
        _ => return None,
    })
}

/// Static adapter metadata shared by all receivers of a given type.
/// Only a captured member needs to clone and retain the receiver.
struct Member {
    operation: catalog::Operation,
    overloads: &'static [binding::Overload],
    signatures: &'static [&'static str],
    full_type: &'static str,
}

// Catalog names are bounded and ASCII. Fold user input with the same
// ordinal mapping as identifiers, without allocating a String per call.
fn lookup_method(frame: &Frame<'_>, receiver: &Value, name: &str) -> Option<&'static Member> {
    let mut buffer = [0; catalog::MAX_NAME];
    let mut len = 0;
    for c in name.chars().map(pwsh_runtime::ordinal_uppercase) {
        if !c.is_ascii() {
            return None;
        }
        *buffer.get_mut(len)? = c as u8;
        len += 1;
    }
    catalog::lookup(
        receiver_type(frame, receiver)?,
        std::str::from_utf8(&buffer[..len]).ok()?,
    )
}

fn resolve(frame: &Frame<'_>, receiver: &Value, key: &str) -> Option<BoundMember> {
    let method = catalog::lookup(receiver_type(frame, receiver)?, key)?;
    Some(BoundMember {
        receiver: receiver.clone(),
        operation: method.operation,
    })
}

fn bound_method(frame: &Frame<'_>, member: &BoundMember) -> Option<&'static Member> {
    catalog::lookup_operation(receiver_type(frame, &member.receiver)?, member.operation)
}

fn array_element_type(array: &pwsh_runtime::Array) -> TypeRef {
    match array.element_signature() {
        Some(element) => TypeRef::Signature(element.signature().clone()),
        None => TypeRef::from(format!("System.{}", array.element_type())),
    }
}

// PowerShell returns null for an unreadable OverloadDefinitions property.
// Explicit getter and ToString calls surface the adapter error instead.
fn signatures(
    frame: &Frame<'_>,
    m: &BoundMember,
    span: Span,
) -> Result<Option<Vec<String>>, Error> {
    let Member {
        signatures: definitions,
        ..
    } = bound_method(frame, m).ok_or(Error::Unsupported(span))?;
    // CLR arrays synthesize Get, Set and Address for the element type and
    // rank. Other methods are inherited unchanged from Array and IList.
    if let Value::Object(h) = m.receiver
        && let Ok(Object::Array(a)) = frame.inspect(h)
        && matches!(
            m.operation,
            Operation::Get | Operation::Set | Operation::Address
        )
    {
        let indices = vec!["int "; a.dimensions().len()].join(", ");
        let element = array_element_type(a);
        let signature = if m.operation == Operation::Address {
            let assembly = element.assembly().map_err(|_| Error::Unsupported(span))?;
            let suffix = format!("&, {} Address({indices})", assembly.name());
            render_method_type(frame, &element, "", &suffix, span)?
        } else {
            let ty = match element {
                TypeRef::Signature(sig) => {
                    let Some(text) = types::signature_text(frame, &sig, span)? else {
                        return Ok(None);
                    };
                    text
                }
                TypeRef::Named(name) => types::argument_text(&name),
            };
            let (prefix, suffix) = if m.operation == Operation::Get {
                (String::new(), format!(" Get({indices})"))
            } else {
                (format!("void Set({indices}, "), " )".to_owned())
            };
            let units = ty
                .encode_utf16()
                .count()
                .saturating_add(prefix.len() + suffix.len());
            crate::limits::materialized_string(frame, units, span)?;
            format!("{prefix}{ty}{suffix}")
        };
        return Ok(Some(vec![signature]));
    }
    Ok(Some(definitions.iter().map(|s| (*s).to_owned()).collect()))
}

fn string(s: impl Into<std::rc::Rc<str>>) -> Value {
    Value::String(s.into())
}

fn size(count: usize, span: Span) -> Result<Value, Error> {
    i32::try_from(count)
        .map(Value::Int32)
        .map_err(|_| Error::Unsupported(span))
}

pub(super) fn check_signature_array(
    frame: &Frame<'_>,
    element: &pwsh_runtime::TypeSignature,
    count: usize,
    span: Span,
) -> Result<(), Error> {
    crate::limits::collection(frame, count, span)?;
    if frame.execution_limits().heap_bytes.is_some() {
        let mut usage = frame.heap_usage();
        usage.value(&Value::TypeSignature(element.clone()));
        usage.add_bytes(pwsh_runtime::Array::signature_allocation_bytes(count));
        crate::limits::heap_total(frame, usage.bytes(), span)?;
    }
    Ok(())
}

pub(super) fn enumerate_view(frame: &mut Frame<'_>, view: DictionaryView) -> Vec<Value> {
    if view.kind == ViewKind::Entries {
        let h = frame
            .view(view.dictionary, view.kind)
            .expect("live dictionary");
        return frame.list_items(h).expect("entries view");
    }
    let Ok(Object::Dictionary(map)) = frame.inspect(view.dictionary) else {
        unreachable!("views trace their dictionary")
    };
    map.entries()
        .map(|(key, value)| match view.kind {
            ViewKind::Entries => unreachable!(),
            ViewKind::Keys => key.clone(),
            ViewKind::Values => value.clone(),
        })
        .collect()
}

fn dictionary_property(
    frame: &mut Frame<'_>,
    h: Handle,
    key: Property,
    span: Span,
) -> Result<Option<Value>, Error> {
    let Ok(Object::Dictionary(d)) = frame.inspect(h) else {
        return Err(Error::ExpectedDictionary(span));
    };
    Ok(Some(match key {
        Property::Count => size(d.entries().count(), span)?,
        Property::IsReadOnly | Property::IsFixedSize => Value::Boolean(frame.is_read_only(h)),
        Property::IsSynchronized => Value::Boolean(false),
        Property::SyncRoot => Value::Object(h),
        Property::Keys | Property::Values if d.invalid_ordered_capacity().is_some() => Value::Null,
        Property::Keys | Property::Values => {
            let kind = if key == Property::Keys {
                ViewKind::Keys
            } else {
                ViewKind::Values
            };
            Value::Object(
                frame
                    .view(h, kind)
                    .map_err(|_| Error::ExpectedDictionary(span))?,
            )
        }
        _ => return Ok(None),
    }))
}

fn check_binding(frame: &Frame<'_>, span: Span) -> Result<(), Error> {
    crate::limits::heap(
        frame,
        pwsh_runtime::Session::slot_bytes() + size_of::<pwsh_runtime::BoundMember>(),
        span,
    )
}

// None means no member. A present member whose value is null participates
// in member-access enumeration and shadows methods in the usual way.
fn property(
    frame: &mut Frame<'_>,
    receiver: &Value,
    key: &str,
    folded: &str,
    span: Span,
) -> Result<Option<Value>, Error> {
    let unsupported = || Error::Unsupported(span);
    if let Value::Object(h) = receiver {
        match frame.inspect(*h).map_err(|_| unsupported())? {
            Object::Managed(_) => {
                return frame
                    .managed_member(receiver.clone(), key)
                    .map(Some)
                    .map_err(|e| managed_error(span, e));
            }
            Object::Dictionary(map) if let Some(value) = map.get(key) => {
                return Ok(Some(value.clone()));
            }
            _ => {}
        }
    }
    let id = Property::from_key(folded);
    if let Value::Type(name) = receiver
        && let Some(declared) = frame
            .try_managed_type_name(name)
            .map_err(|e| managed_error(span, e))?
    {
        match id {
            Property::FullName => {
                return Ok(frame
                    .try_managed_full_name(name)
                    .map_err(|e| managed_error(span, e))?
                    .map(string));
            }
            Property::Name => {
                let head = declared.split('[').next().unwrap();
                return Ok(Some(string(head.rsplit(['.', '+']).next().unwrap())));
            }
            _ => {}
        }
    }
    if id != Property::Other
        && let Some(value) = adapted_property(frame, receiver, id, span)?
    {
        return Ok(Some(value));
    }
    if let Some(mut method) = resolve(frame, receiver, folded) {
        method.receiver = crate::limits::copy_entry(frame, method.receiver, span)?;
        check_binding(frame, span)?;
        return Ok(Some(Value::Object(
            frame.bind(method).map_err(|_| unsupported())?,
        )));
    }
    Ok(None)
}

fn adapted_property(
    frame: &mut Frame<'_>,
    receiver: &Value,
    folded: Property,
    span: Span,
) -> Result<Option<Value>, Error> {
    let unsupported = || Error::Unsupported(span);
    if let Some(value) = calendar::property(frame, receiver, folded, span)? {
        return Ok(Some(value));
    }
    if let Value::StreamingContext(bits) = receiver {
        match folded {
            Property::State => return Ok(Some(Value::from(*bits))),
            Property::Context => return Ok(Some(Value::Null)),
            _ => {}
        }
    }
    if let Some(value) = auxiliary::property(receiver, folded) {
        return Ok(Some(value));
    }
    if matches!(
        receiver,
        Value::Type(_) | Value::TypeSignature(_) | Value::Metadata(_)
    ) && let Some(value) = reflection::property(frame, receiver, folded, span)?
    {
        return Ok(Some(value));
    }
    if let Value::Object(h) = receiver {
        match frame.inspect(*h).map_err(|_| unsupported())? {
            Object::Managed(_) => return Ok(None),
            Object::FormatterConverter => {}
            Object::Dictionary(_) => {
                if let Some(value) = dictionary_property(frame, *h, folded, span)? {
                    return Ok(Some(value));
                }
            }
            Object::Reference(_) if folded == Property::Value => {
                return Ok(Some(
                    frame
                        .reference_value(*h)
                        .map_err(|_| unsupported())?
                        .clone(),
                ));
            }
            Object::SerializationInfo(_)
            | Object::FieldCursor(_)
            | Object::Field(_)
            | Object::Context(_) => {
                if let Some(value) = serialization::property(frame, *h, folded, span)? {
                    return Ok(Some(value));
                }
            }
            Object::Enumerator(e) => {
                if let Some(v) = cursors::property(frame, &e.clone(), folded) {
                    return Ok(Some(v));
                }
            }
            Object::List(_)
            | Object::View(DictionaryView {
                kind: ViewKind::Entries,
                ..
            }) => match folded {
                Property::Capacity => {
                    return size(
                        frame
                            .list_root(*h)
                            .and_then(|root| frame.list_capacity(root))
                            .map_err(|_| unsupported())?,
                        span,
                    )
                    .map(Some);
                }
                Property::Count => {
                    return match frame.list_count(*h) {
                        Ok(n) => size(n, span).map(Some),
                        Err(_) => Ok(Some(Value::Null)),
                    };
                }
                Property::IsReadOnly | Property::IsFixedSize | Property::IsSynchronized => {
                    return Ok(Some(Value::Boolean(false)));
                }
                Property::SyncRoot => {
                    return Ok(Some(Value::Object(
                        frame.list_root(*h).map_err(|_| unsupported())?,
                    )));
                }
                _ => {}
            },
            Object::Reference(_) => {}
            Object::StringCollection(items) => match folded {
                Property::SyncRoot => return Ok(Some(receiver.clone())),
                Property::Count => return size(items.len(), span).map(Some),
                Property::IsFixedSize | Property::IsReadOnly | Property::IsSynchronized => {
                    return Ok(Some(Value::Boolean(false)));
                }
                _ => {}
            },
            Object::Array(a) if let Some(kind) = a.sequence() => {
                if kind == pwsh_runtime::MetadataSequence::CustomAttributes {
                    match folded {
                        Property::Count => return size(a.len(), span).map(Some),
                        Property::IsReadOnly => return Ok(Some(Value::Boolean(true))),
                        _ => {}
                    }
                }
            }
            Object::Array(a) => match folded {
                Property::Length | Property::Count => return size(a.len(), span).map(Some),
                Property::LongLength => return Ok(Some(Value::Int64(a.len() as i64))),
                Property::Rank => return size(a.dimensions().len(), span).map(Some),
                Property::IsFixedSize => return Ok(Some(Value::Boolean(true))),
                Property::IsReadOnly | Property::IsSynchronized => {
                    return Ok(Some(Value::Boolean(false)));
                }
                Property::SyncRoot => return Ok(Some(receiver.clone())),
                _ => {}
            },
            Object::Entry(entry) => match folded {
                Property::Key => return Ok(Some(entry.0.clone())),
                Property::Value => return Ok(Some(entry.1.clone())),
                _ => {}
            },
            Object::View(v) => match folded {
                Property::SyncRoot if matches!(frame.inspect(v.dictionary),Ok(Object::Dictionary(d)) if d.order()==Order::Ordered) =>
                {
                    return Ok(Some(Value::Object(
                        frame
                            .view(v.dictionary, ViewKind::Entries)
                            .map_err(|_| unsupported())?,
                    )));
                }
                Property::IsFixedSize | Property::IsReadOnly if v.kind == ViewKind::Entries => {
                    return Ok(Some(Value::Boolean(false)));
                }
                Property::IsFixedSize | Property::IsReadOnly if matches!(frame.inspect(v.dictionary),Ok(Object::Dictionary(d)) if d.order()==Order::Ordered) =>
                {
                    return Ok(Some(Value::Boolean(true)));
                }
                Property::Count | Property::IsSynchronized | Property::SyncRoot => {
                    return dictionary_property(frame, v.dictionary, folded, span);
                }
                _ => {}
            },
            Object::Member(m) => {
                let parameterized = m.operation.kind() == MemberKind::ParameterizedProperty;
                match folded {
                    Property::Name => return Ok(Some(string(m.operation.name()))),
                    Property::Value => return Ok(Some(receiver.clone())),
                    Property::MemberType => return Ok(Some(Value::from(m.operation.kind()))),
                    Property::IsInstance => return Ok(Some(Value::Boolean(true))),
                    Property::IsGettable if parameterized => return Ok(Some(Value::Boolean(true))),
                    Property::IsSettable if parameterized => {
                        return Ok(Some(Value::Boolean(m.operation == Operation::Item)));
                    }
                    Property::TypeNameOfValue => {
                        return Ok(Some(string(match m.operation {
                            Operation::Chars => "System.Char",
                            Operation::Item => "System.Object",
                            _ => "System.Management.Automation.PSMethod",
                        })));
                    }
                    Property::OverloadDefinitions => {
                        let Some(definitions) = signatures(frame, m, span)? else {
                            return Ok(Some(Value::Null));
                        };
                        return Ok(Some(Value::Object(frame.string_collection(definitions))));
                    }
                    _ => {}
                }
            }
        }
    }
    Ok(match (receiver, folded) {
        (Value::Null | Value::AutomationNull, Property::Length | Property::Count) => {
            Some(Value::Int32(0))
        }
        (Value::Utf16(text), Property::Length) => Some(size(text.len(), span)?),
        (Value::Decimal(d), Property::Scale) => Some(Value::Byte(d.scale())),
        (Value::String(text), Property::Length) => Some(size(text.encode_utf16().count(), span)?),
        (Value::Object(h), _)
            if matches!(
                frame.inspect(*h),
                Ok(Object::List(_)
                    | Object::View(_)
                    | Object::Array(_)
                    | Object::StringCollection(_))
            ) =>
        {
            None
        }
        (_, Property::Count | Property::Length) => Some(Value::Int32(1)),
        _ => None,
    })
}

pub(super) fn read(
    frame: &mut Frame<'_>,
    receiver: Value,
    key: &str,
    span: Span,
) -> Result<Value, Error> {
    let folded = identifier(key);
    if matches!(
        folded.as_str(),
        "PSOBJECT" | "PSBASE" | "PSADAPTED" | "PSEXTENDED" | "PSTYPENAMES"
    ) {
        return Err(Error::Unsupported(span));
    }
    // Keep one cursor per active collection. Skip shared subtrees only
    // when they yielded nothing and ran no managed getters. A nonempty
    // result must appear once per alias, in enumeration order.
    let mut stack: Vec<(pwsh_runtime::Handle, crate::Stream, usize)> = Vec::new();
    let mut path = std::collections::HashSet::new();
    let mut empty = std::collections::HashSet::new();
    let mut progress = 0;
    let mut results = Vec::new();
    let mut projection = None;
    let mut live = 0;
    let mut value = receiver;
    loop {
        if let Some(found) = property(frame, &value, key, &folded, span)? {
            if stack.is_empty() {
                return Ok(found);
            }
            let managed = frame.is_managed(&value);
            if managed {
                // A getter can write through an alias to an earlier array.
                // Any cached subtree could contain that array.
                empty.clear();
            }
            let items = crate::expressions::enumerable(frame, found, span)?;
            if !items.is_empty() || managed {
                progress += 1;
            }
            let count = results.len().saturating_add(items.len());
            crate::limits::collection(frame, count, span)?;
            // Retain a single identity set across the projection. Refresh
            // it after a getter can have changed the underlying heap.
            if frame.execution_limits().heap_bytes.is_some()
                && (projection.is_none() || live != frame.live_objects() || managed)
            {
                let mut usage = frame.heap_usage();
                for item in &results {
                    usage.value(item);
                }
                projection = Some(usage);
                live = frame.live_objects();
            }
            for item in &items {
                crate::limits::per_value(frame, item, span)?;
                if let Some(usage) = &mut projection {
                    usage.value(item);
                }
            }
            if let Some(usage) = &projection {
                let array = if count > 1 {
                    pwsh_runtime::Array::allocation_bytes("Object", 1, count)
                } else {
                    0
                };
                crate::limits::heap_total(frame, usage.bytes().saturating_add(array), span)?;
            }
            results.extend(items);
        } else if let Value::Object(h) = value
            && !empty.contains(&h)
            && matches!(
                frame.inspect(h),
                Ok(Object::Array(_)
                    | Object::StringCollection(_)
                    | Object::View(_)
                    | Object::List(_))
            )
        {
            if !path.insert(h) {
                return Err(Error::Unsupported(span));
            }
            let stream =
                crate::Stream::collection(frame, &value, span)?.ok_or(Error::Unsupported(span))?;
            stack.push((h, stream, progress));
        }
        let next = loop {
            let Some((h, stream, before)) = stack.last_mut() else {
                break None;
            };
            if let Some(item) = stream.next(frame)? {
                break Some(item);
            }
            if *before == progress {
                empty.insert(*h);
            }
            path.remove(h);
            stack.pop();
        };
        let Some(next) = next else { break };
        value = next;
    }
    Ok(match results.len() {
        0 => Value::Null,
        1 => results.pop().unwrap(),
        _ => Value::Object(frame.array(results).map_err(|_| Error::Unsupported(span))?),
    })
}

// The exposed OrderedDictionary backing list can contain a raw CLR
// object. Both method calls and arithmetic unbox its entries on access.
pub(super) fn validate_entry(
    frame: &Frame<'_>,
    (key, value): (&Value, &Value),
    span: Span,
) -> Result<(), Error> {
    if *key != Value::AutomationNull {
        return Ok(());
    }
    if *value == Value::Null {
        return Err(Error::Invocation {
            span,
            id: "System.NullReferenceException",
            message: "Object reference not set to an instance of an object.".into(),
        });
    }
    let ty = type_name(frame, value, span)?;
    Err(Error::Invocation {
        span,
        id: "System.InvalidCastException",
        message: format!(
            "Unable to cast object of type '{ty}' to type 'System.Collections.DictionaryEntry'."
        ),
    })
}

// Diagnostics must be valid Rust strings. Only replace unpaired UTF-16
// units when rendering the message, never in the stored or compared key.
pub(super) fn diagnostic_text(frame: &Frame<'_>, key: &Value, span: Span) -> String {
    match key {
        Value::Utf16(units) => return String::from_utf16_lossy(units),
        Value::Type(name) => return display_type(name),
        _ => {}
    }
    crate::data::scalar_string(key)
        .or_else(|| type_name(frame, key, span).ok().map(|ty| display_type(&ty)))
        .unwrap_or_default()
}

// Keep the runtime type intact for GetType and serialization. Display
// names can be exponentially larger and omit calling conventions.
fn runtime_type(
    frame: &Frame<'_>,
    value: &Value,
    span: Span,
) -> Result<pwsh_runtime::TypeRef, Error> {
    if let Value::Object(h) = value
        && let Ok(Object::Array(array)) = frame.inspect(*h)
        && let Some(ty) = array.runtime_type()
    {
        return Ok(ty);
    }
    Ok(type_name(frame, value, span)?.into())
}

pub(super) fn type_name(frame: &Frame<'_>, value: &Value, span: Span) -> Result<String, Error> {
    Ok(match value {
        Value::Object(h) => match frame.inspect(*h).map_err(|_| Error::Unsupported(span))? {
            Object::StringCollection(_) => format!(
                "System.Collections.ObjectModel.Collection`1[[System.String{}]]",
                catalog::CORE
            ),
            Object::Array(a) if let Some(kind)=a.sequence()=>reflection::sequence_type(kind),
            Object::Array(a) if let Some(sig) = a.type_signature() => {
                crate::limits::materialized_string(frame, sig.full_name_units(), span)?;
                sig.full_name()
            }
            Object::Array(a) => format!(
                "System.{}[{}]",
                a.element_type(),
                ",".repeat(a.dimensions().len() - 1)
            ),
            Object::Dictionary(d) => match d.order() {
                Order::Ordered => "System.Collections.Specialized.OrderedDictionary".to_owned(),
                Order::Unordered => "System.Collections.Hashtable".to_owned(),
            },
            Object::List(l) if l.is_range() => "System.Collections.ArrayList+Range".into(),
            Object::List(_) => "System.Collections.ArrayList".into(),
            Object::Reference(r) => r
                .type_name
                .as_deref()
                .unwrap_or("System.Management.Automation.PSReference")
                .into(),
            Object::Managed(m)=>m.type_name(),
            Object::FormatterConverter=>"System.Runtime.Serialization.FormatterConverter".into(),
            Object::FieldCursor(_) => "System.Runtime.Serialization.SerializationInfoEnumerator".into(),
            Object::Field(_) => "System.Runtime.Serialization.SerializationEntry".into(),
            Object::Context(_) => "System.Runtime.Serialization.StreamingContext".into(),
            Object::SerializationInfo(_) => "System.Runtime.Serialization.SerializationInfo".into(),
            Object::Enumerator(e) => cursors::type_name(e.kind),
            Object::Entry(_) => "System.Collections.DictionaryEntry".into(),
            Object::View(v) if v.kind == ViewKind::Entries => "System.Collections.ArrayList".into(),
            Object::View(v) if matches!(frame.inspect(v.dictionary),Ok(Object::Dictionary(d)) if d.order()==Order::Ordered) => {
                "System.Collections.Specialized.OrderedDictionary+OrderedDictionaryKeyValueCollection"
                    .to_owned()
            }
            Object::View(v) => match v.kind {
                ViewKind::Entries => unreachable!(),
                ViewKind::Keys => "System.Collections.Hashtable+KeyCollection".to_owned(),
                ViewKind::Values => "System.Collections.Hashtable+ValueCollection".to_owned(),
            },
            Object::Member(m) => match m.operation.kind() {
                MemberKind::Method => method_type(frame, m, span)?,
                MemberKind::ParameterizedProperty => {
                    "System.Management.Automation.PSParameterizedProperty".to_owned()
                }
            },
        },
        Value::NullString=>"System.Management.Automation.Language.NullString".into(),
        Value::DateTime(_) => "System.DateTime".into(),
        Value::DateOnly(_) => "System.DateOnly".into(),
        Value::TimeOnly(_) => "System.TimeOnly".into(),
        Value::TimeSpan(_) => "System.TimeSpan".into(),
        Value::CultureComponent(c) => format!("System.Globalization.{}",c.type_name),
        Value::Rune(_) => "System.Text.Rune".into(),
        Value::Culture(_) => "System.Globalization.CultureInfo".into(),
        Value::StreamingContext(_) => "System.Runtime.Serialization.StreamingContext".into(),
        Value::Comparer(name) => types::comparer_type(name).into(),
        Value::Enum(v) => v.type_name().to_owned(),
        Value::Type(_) | Value::TypeSignature(_) => "System.RuntimeType".to_owned(),
        Value::Metadata(info) => info.type_name.to_string(),
        _ => format!("System.{}", value.scalar_type().ok_or(Error::Unsupported(span))?),
    })
}

// A closed argument can share a large graph. Count the complete output
// before expanding the element, including the method and assembly names.
fn render_method_type(
    frame: &Frame<'_>,
    element: &TypeRef,
    prefix: &str,
    suffix: &str,
    span: Span,
) -> Result<String, Error> {
    let units = match element {
        TypeRef::Signature(sig) => sig.full_name_units(),
        TypeRef::Named(name) => name.encode_utf16().count(),
    };
    crate::limits::materialized_string(
        frame,
        units.saturating_add(prefix.len() + suffix.len()),
        span,
    )?;
    let mut name = match element {
        TypeRef::Signature(sig) => sig.full_name(),
        TypeRef::Named(name) => name.to_string(),
    };
    name.insert_str(0, prefix);
    name.push_str(suffix);
    Ok(name)
}

fn method_type(frame: &Frame<'_>, m: &BoundMember, span: Span) -> Result<String, Error> {
    // Rectangular arrays synthesize one argument per dimension.
    if let Value::Object(h) = m.receiver
        && let Ok(Object::Array(a)) = frame.inspect(h)
        && matches!(
            m.operation,
            Operation::Get | Operation::Set | Operation::Address
        )
    {
        let rank = a.dimensions().len();
        let arity = rank + 1 + usize::from(m.operation == Operation::Set);
        if arity > 17 {
            return Ok(expand_type(
                "System.Management.Automation.PSMethod`1[[System.Management.Automation.MethodGroup`1[[System.Func`1[[System.Management.Automation.PSNonBindableType@P]]@C]]@P]]",
            ));
        }
        let mut prefix = format!(
            "System.Management.Automation.PSMethod`1[[System.Management.Automation.MethodGroup`1[[System.Func`{arity}[{}",
            "[System.Int32@C],".repeat(rank)
        );
        let mut suffix = String::new();
        if m.operation == Operation::Address {
            prefix.push_str("[System.Management.Automation.PSReference`1[");
            suffix.push_str("]@P]");
        }
        prefix.push('[');
        if m.operation == Operation::Set {
            suffix.push_str(",[System.Management.Automation.VOID@P]");
        }
        suffix.push_str("]@C]]@P]]");
        let element = array_element_type(a);
        let assembly = element.assembly().map_err(|_| Error::Unsupported(span))?;
        let suffix = format!(", {}]{suffix}", assembly.name());
        return render_method_type(
            frame,
            &element,
            &expand_type(&prefix),
            &expand_type(&suffix),
            span,
        );
    }
    let Member {
        full_type: full, ..
    } = bound_method(frame, m).ok_or(Error::Unsupported(span))?;
    Ok(expand_type(full))
}

fn expand_type(encoded: &str) -> String {
    encoded
        .replace("@C", catalog::CORE)
        .replace("@P", catalog::AUTOMATION)
}

fn display_type(full: &str) -> String {
    let full = full.strip_prefix("unmanaged ").unwrap_or(full);
    reflection::generic_display(full).unwrap_or_else(|| full.to_owned())
}

#[cfg(test)]
mod coverage;

pub(super) fn reference_type(
    frame: &Frame<'_>,
    value: &Value,
    span: Span,
) -> Result<std::rc::Rc<str>, Error> {
    let ty = if matches!(value, Value::Null | Value::AutomationNull) {
        "System.Management.Automation.LanguagePrimitives+Null".to_owned()
    } else {
        type_name(frame, value, span)?
    };
    let assembly = if ty.starts_with("System.Management.Automation.") {
        catalog::AUTOMATION
    } else if ty.starts_with("System.Collections.Specialized.") {
        catalog::SPECIALIZED
    } else {
        catalog::CORE
    };
    Ok(format!("System.Management.Automation.PSReference`1[[{ty}{assembly}]]").into())
}

// GetInt32 and ToInt32 share a target, while ToType and Parse supply
// a dynamic target. Keep the conversion code until the data conversion API.
trait ConversionOperation: Sized {
    fn conversion_target(self) -> Option<pwsh_runtime::enums::TypeCode>;
    fn conversion_to(ty: &str) -> Option<Self>;
}

macro_rules! conversions {
    ($($type:ident => $get:ident, $to:ident;)+) => {
        impl ConversionOperation for Operation {
            fn conversion_target(self)->Option<pwsh_runtime::enums::TypeCode>{
                match self {
                    $(Self::$get | Self::$to => Some(pwsh_runtime::enums::TypeCode::$type),)+
                    _=>None,
                }
            }
            fn conversion_to(ty:&str)->Option<Self>{
                match ty {
                    $(stringify!($type) => Some(Self::$to),)+
                    _=>None,
                }
            }
        }
    };
}
conversions! {
    Boolean => GetBoolean, ToBoolean;
    Byte => GetByte, ToByte;
    Char => GetChar, ToChar;
    DateTime => GetDateTime, ToDateTime;
    Decimal => GetDecimal, ToDecimal;
    Double => GetDouble, ToDouble;
    Int16 => GetInt16, ToInt16;
    Int32 => GetInt32, ToInt32;
    Int64 => GetInt64, ToInt64;
    SByte => GetSByte, ToSByte;
    Single => GetSingle, ToSingle;
    String => GetString, ToString;
    UInt16 => GetUInt16, ToUInt16;
    UInt32 => GetUInt32, ToUInt32;
    UInt64 => GetUInt64, ToUInt64;
}

pub(crate) fn managed_error(span: Span, err: pwsh_runtime::ManagedError) -> Error {
    use pwsh_runtime::ManagedError;
    let id = match &err {
        ManagedError::Conversion(_) => "MethodArgumentConversionInvalidCastArgument",
        ManagedError::NoOverload(_) => "MethodCountCouldNotFindBest",
        ManagedError::Ambiguous(_) => "MethodCountCouldNotFindBest",
        ManagedError::UnknownType(_) => "TypeNotFound",
        ManagedError::BindingLimit { resource, limit } => {
            return Error::ResourceLimit {
                span,
                resource: crate::Resource::ManagedBinding(*resource),
                limit: *limit as u64,
            };
        }
        _ => "MethodInvocationException",
    };
    Error::Invocation {
        span,
        id,
        message: err.to_string(),
    }
}

pub(super) fn managed_call(
    frame: &mut Frame<'_>,
    receiver: &Value,
    name: &str,
    types: &[&str],
    args: &[Value],
    span: Span,
    syntax: Option<(&pwsh_ast::Ast, &[pwsh_ast::NodeId])>,
) -> Result<pwsh_runtime::Output, Error> {
    use pwsh_ast::Node;
    let mut casts = smallvec::SmallVec::<[Option<&str>; 6]>::new();
    if let Some((ast, ids)) = syntax {
        casts.extend(ids.iter().map(|id| match &ast[*id] {
            Node::ConvertExpression {
                type_constraint, ..
            } if let Node::TypeConstraint { type_name } = &ast[*type_constraint] => {
                Some(type_name.full_name.as_str())
            }
            _ => None,
        }))
    }
    // The managed binder stops at the first None and reports a conversion
    // error. Preserve host policy failures across its Option-only callback.
    let limit = std::cell::Cell::new(None);
    frame
        .invoke_managed_with(receiver, name, types, args, &casts, &|frame, value, ty| {
            if value.scalar_type() == Some(ty) || matches!(value, Value::NullString) {
                return Some(value.clone());
            }
            match crate::data::convert(frame, ty, value.clone(), span) {
                Ok(value) => Some(value),
                Err(error @ Error::ResourceLimit { .. }) => {
                    limit.set(Some(error));
                    None
                }
                Err(_) => None,
            }
        })
        .map_err(|e| limit.take().unwrap_or_else(|| managed_error(span, e)))
}
