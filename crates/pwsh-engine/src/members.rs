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
mod scalars;
pub(super) mod serialization;
mod strings;
pub(super) mod types;
use pwsh_runtime::CursorKind;

mod invoke;
pub(super) use invoke::invoke;
pub(super) use invoke::invoke_expression;

use super::Error;
use super::identifier;
use pwsh_ast::Span;
use pwsh_runtime::BoundMember;
use pwsh_runtime::DictionaryView;
use pwsh_runtime::Frame;
use pwsh_runtime::Handle;
use pwsh_runtime::MemberKind;
use pwsh_runtime::Object;
use pwsh_runtime::Order;
use pwsh_runtime::Value;
use pwsh_runtime::ViewKind;

#[derive(Clone, Copy, Debug)]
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
        Value::TypeCode(_) => Receiver::TypeCode,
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
        // These enums expose the same CLR enum adapter and overload metadata.
        Value::Enum(
            serialization::STATES
            | "System.Globalization.CompareOptions"
            | "DayOfWeek"
            | "System.Globalization.CultureTypes"
            | "DateTimeKind"
            | "StringComparison"
            | crate::commands::ACTION_TYPE,
            _,
        ) => Receiver::Comparison,
        Value::Enum("StringSplitOptions", _) => Receiver::Options,
        Value::Enum("NormalizationForm", _) => Receiver::Normalization,
        Value::Enum("System.Management.Automation.PSMemberTypes", _) => Receiver::MemberType,
        Value::String(_) | Value::Utf16(_) => Receiver::String,
        Value::Type(_) => Receiver::Type,
        Value::Metadata(_) => Receiver::Secondary,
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
        Value::MemberType(_) => Receiver::MemberType,
        Value::Object(h) => match frame.inspect(*h).ok()? {
            Object::Dictionary(d) => match d.order() {
                Order::Ordered => Receiver::Ordered,
                Order::Unordered => Receiver::Hashtable,
            },
            Object::Array(a) if a.sequence().is_some() => Receiver::Secondary,
            Object::Array(_) => Receiver::Array,
            Object::List(_) => Receiver::Entries,
            Object::Reference(_) => Receiver::Reference,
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
            Object::Member(m) => match m.kind {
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
    name: &'static str,
    kind: MemberKind,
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
        name: method.name,
        kind: method.kind,
    })
}

fn signatures(frame: &Frame<'_>, m: &BoundMember, span: Span) -> Result<Vec<String>, Error> {
    let Member {
        signatures: definitions,
        ..
    } = lookup_method(frame, &m.receiver, m.name).ok_or(Error::Unsupported(span))?;
    // CLR arrays synthesize Get, Set and Address for the element type and
    // rank. Other methods are inherited unchanged from Array and IList.
    if let Value::Object(h) = m.receiver
        && let Ok(Object::Array(a)) = frame.inspect(h)
        && matches!(m.name, "Get" | "Set" | "Address")
    {
        let element = a.element_type();
        let ty = types::type_text(&format!("System.{element}"));
        let indices = vec!["int "; a.dimensions().len()].join(", ");
        let signature = match m.name {
            "Get" => format!("{ty} Get({indices})"),
            "Set" => format!("void Set({indices}, {ty} )"),
            _ => {
                let (prefix, _) = definitions[0].split_once(" Address(").unwrap();
                let assembly = prefix.strip_prefix("System.Object").unwrap();
                format!("System.{element}{assembly} Address({indices})")
            }
        };
        return Ok(vec![signature]);
    }
    Ok(definitions.iter().map(|s| (*s).to_owned()).collect())
}

fn string(s: impl Into<std::rc::Rc<str>>) -> Value {
    Value::String(s.into())
}

fn size(count: usize, span: Span) -> Result<Value, Error> {
    i32::try_from(count)
        .map(Value::Int32)
        .map_err(|_| Error::Unsupported(span))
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
    key: &str,
    span: Span,
) -> Result<Option<Value>, Error> {
    let Ok(Object::Dictionary(d)) = frame.inspect(h) else {
        return Err(Error::ExpectedDictionary(span));
    };
    Ok(Some(match key {
        "COUNT" => size(d.entries().count(), span)?,
        "ISREADONLY" | "ISFIXEDSIZE" => Value::Boolean(frame.is_read_only(h)),
        "ISSYNCHRONIZED" => Value::Boolean(false),
        "SYNCROOT" => Value::Object(h),
        "KEYS" | "VALUES" => {
            let kind = if key == "KEYS" {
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
    if let Some(value) = calendar::property(frame, receiver, folded, span)? {
        return Ok(Some(value));
    }
    if let Value::StreamingContext(bits) = receiver {
        match folded {
            "STATE" => return Ok(Some(serialization::state(*bits))),
            "CONTEXT" => return Ok(Some(Value::Null)),
            _ => {}
        }
    }
    if let Some(value) = auxiliary::property(receiver, folded) {
        return Ok(Some(value));
    }
    if matches!(receiver, Value::Type(_) | Value::Metadata(_))
        && let Some(value) = reflection::property(frame, receiver, folded, span)?
    {
        return Ok(Some(value));
    }
    if let Value::Object(h) = receiver {
        match frame.inspect(*h).map_err(|_| unsupported())? {
            Object::FormatterConverter => {}
            Object::Dictionary(map) => {
                if let Some(value) = map.get(key) {
                    return Ok(Some(value.clone()));
                }
                if let Some(value) = dictionary_property(frame, *h, folded, span)? {
                    return Ok(Some(value));
                }
            }
            Object::Reference(_) if folded == "VALUE" => {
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
                "CAPACITY" => {
                    return size(
                        frame
                            .list_root(*h)
                            .and_then(|root| frame.list_capacity(root))
                            .map_err(|_| unsupported())?,
                        span,
                    )
                    .map(Some);
                }
                "COUNT" => {
                    return match frame.list_count(*h) {
                        Ok(n) => size(n, span).map(Some),
                        Err(_) => Ok(Some(Value::Null)),
                    };
                }
                "ISREADONLY" | "ISFIXEDSIZE" | "ISSYNCHRONIZED" => {
                    return Ok(Some(Value::Boolean(false)));
                }
                "SYNCROOT" => {
                    return Ok(Some(Value::Object(
                        frame.list_root(*h).map_err(|_| unsupported())?,
                    )));
                }
                _ => {}
            },
            Object::Reference(_) => {}
            Object::StringCollection(items) => match folded {
                "SYNCROOT" => return Ok(Some(receiver.clone())),
                "COUNT" => return size(items.len(), span).map(Some),
                "ISFIXEDSIZE" | "ISREADONLY" | "ISSYNCHRONIZED" => {
                    return Ok(Some(Value::Boolean(false)));
                }
                _ => {}
            },
            Object::Array(a) if let Some(kind) = a.sequence() => {
                if kind == pwsh_runtime::MetadataSequence::CustomAttributes {
                    match folded {
                        "COUNT" => return size(a.len(), span).map(Some),
                        "ISREADONLY" => return Ok(Some(Value::Boolean(true))),
                        _ => {}
                    }
                }
            }
            Object::Array(a) => match folded {
                "LENGTH" | "COUNT" => return size(a.len(), span).map(Some),
                "LONGLENGTH" => return Ok(Some(Value::Int64(a.len() as i64))),
                "RANK" => return size(a.dimensions().len(), span).map(Some),
                "ISFIXEDSIZE" => return Ok(Some(Value::Boolean(true))),
                "ISREADONLY" | "ISSYNCHRONIZED" => return Ok(Some(Value::Boolean(false))),
                "SYNCROOT" => return Ok(Some(receiver.clone())),
                _ => {}
            },
            Object::Entry(entry) => match folded {
                "KEY" => return Ok(Some(entry.0.clone())),
                "VALUE" => return Ok(Some(entry.1.clone())),
                _ => {}
            },
            Object::View(v) => match folded {
                "SYNCROOT" if matches!(frame.inspect(v.dictionary),Ok(Object::Dictionary(d)) if d.order()==Order::Ordered) =>
                {
                    return Ok(Some(Value::Object(
                        frame
                            .view(v.dictionary, ViewKind::Entries)
                            .map_err(|_| unsupported())?,
                    )));
                }
                "ISFIXEDSIZE" | "ISREADONLY" if v.kind == ViewKind::Entries => {
                    return Ok(Some(Value::Boolean(false)));
                }
                "ISFIXEDSIZE" | "ISREADONLY" if matches!(frame.inspect(v.dictionary),Ok(Object::Dictionary(d)) if d.order()==Order::Ordered) =>
                {
                    return Ok(Some(Value::Boolean(true)));
                }
                "COUNT" | "ISSYNCHRONIZED" | "SYNCROOT" => {
                    return dictionary_property(frame, v.dictionary, folded, span);
                }
                _ => {}
            },
            Object::Member(m) => {
                let parameterized = m.kind == MemberKind::ParameterizedProperty;
                match folded {
                    "NAME" => return Ok(Some(string(m.name))),
                    "VALUE" => return Ok(Some(receiver.clone())),
                    "MEMBERTYPE" => return Ok(Some(Value::MemberType(m.kind))),
                    "ISINSTANCE" => return Ok(Some(Value::Boolean(true))),
                    "ISGETTABLE" if parameterized => return Ok(Some(Value::Boolean(true))),
                    "ISSETTABLE" if parameterized => {
                        return Ok(Some(Value::Boolean(m.name == "Item")));
                    }
                    "TYPENAMEOFVALUE" => {
                        return Ok(Some(string(match m.name {
                            "Chars" => "System.Char",
                            "Item" => "System.Object",
                            _ => "System.Management.Automation.PSMethod",
                        })));
                    }
                    "OVERLOADDEFINITIONS" => {
                        let definitions = signatures(frame, m, span)?;
                        return Ok(Some(Value::Object(frame.string_collection(definitions))));
                    }
                    _ => {}
                }
            }
        }
    }
    if let Some(mut method) = resolve(frame, receiver, folded) {
        method.receiver = frame
            .copy_entry(method.receiver)
            .map_err(|_| unsupported())?;
        return Ok(Some(Value::Object(
            frame.bind(method).map_err(|_| unsupported())?,
        )));
    }
    Ok(match (receiver, folded) {
        (Value::Null | Value::AutomationNull, "LENGTH" | "COUNT") => Some(Value::Int32(0)),
        (Value::Utf16(text), "LENGTH") => Some(size(text.len(), span)?),
        (Value::Decimal(d), "SCALE") => Some(Value::Byte(d.scale())),
        (Value::String(text), "LENGTH") => Some(size(text.encode_utf16().count(), span)?),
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
        (_, "COUNT" | "LENGTH") => Some(Value::Int32(1)),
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
    if let Some(found) = property(frame, &receiver, key, &folded, span)? {
        return Ok(found);
    }
    // Enumerate missing members on collections. Track the active path so
    // repeated aliases contribute independently and cycles cannot recurse.
    let mut work = vec![(receiver, false)];
    let mut path = Vec::new();
    let mut results = Vec::new();
    while let Some((value, leaving)) = work.pop() {
        if leaving {
            path.pop();
            continue;
        }
        if !path.is_empty()
            && let Some(found) = property(frame, &value, key, &folded, span)?
        {
            results.extend(crate::expressions::enumerable(frame, found, span)?);
            continue;
        }
        let Value::Object(h) = value else { continue };
        if path.contains(&h) {
            return Err(Error::Unsupported(span));
        }
        let items = match frame.inspect(h) {
            Ok(Object::Array(a)) => a.to_vec(),
            Ok(Object::StringCollection(items)) => items.iter().cloned().map(Value::from).collect(),
            Ok(Object::View(_) | Object::List(_)) => {
                crate::expressions::enumerable(frame, value.clone(), span)?
            }
            _ => continue,
        };
        path.push(h);
        work.push((value, true));
        work.extend(items.into_iter().rev().map(|v| (v, false)));
    }
    Ok(match results.len() {
        0 => Value::Null,
        1 => results.pop().unwrap(),
        _ => Value::Object(frame.array(results).map_err(|_| Error::Unsupported(span))?),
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
        .or_else(|| type_name(frame, key, span).ok())
        .unwrap_or_default()
}

pub(super) fn type_name(frame: &Frame<'_>, value: &Value, span: Span) -> Result<String, Error> {
    Ok(match value {
        Value::Object(h) => match frame.inspect(*h).map_err(|_| Error::Unsupported(span))? {
            Object::StringCollection(_) => format!(
                "System.Collections.ObjectModel.Collection`1[[System.String{}]]",
                catalog::CORE
            ),
            Object::Array(a) if let Some(kind)=a.sequence()=>reflection::sequence_type(kind),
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
            Object::Member(m) => match m.kind {
                MemberKind::Method => method_type(frame, m, span)?,
                MemberKind::ParameterizedProperty => {
                    "System.Management.Automation.PSParameterizedProperty".to_owned()
                }
            },
        },
        Value::TypeCode(_) => "System.TypeCode".into(),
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
        Value::Enum("NormalizationForm", _) => "System.Text.NormalizationForm".into(),
        Value::Enum(name, _) if name.starts_with("System.") => name.to_string(),
        Value::Enum(name, _) => format!("System.{name}"),
        Value::MemberType(_) => "System.Management.Automation.PSMemberTypes".to_owned(),
        Value::Type(_) => "System.RuntimeType".to_owned(),
        Value::Metadata(info) => info.type_name.to_string(),
        _ => format!("System.{}", value.scalar_type().ok_or(Error::Unsupported(span))?),
    })
}

fn method_type(frame: &Frame<'_>, m: &BoundMember, span: Span) -> Result<String, Error> {
    // Rectangular arrays synthesize one argument per dimension.
    if let Value::Object(h) = m.receiver
        && let Ok(Object::Array(a)) = frame.inspect(h)
        && matches!(m.name, "Get" | "Set" | "Address")
    {
        let mut args = vec!["[System.Int32@C]".to_owned(); a.dimensions().len()];
        let element = format!("[System.{}@C]", a.element_type());
        if m.name == "Address" {
            args.push(format!(
                "[System.Management.Automation.PSReference`1[{element}]@P]"
            ))
        } else {
            args.push(element);
        }
        if m.name == "Set" {
            args.push("[System.Management.Automation.VOID@P]".into())
        }
        if args.len() > 17 {
            return Ok(expand_type(
                "System.Management.Automation.PSMethod`1[[System.Management.Automation.MethodGroup`1[[System.Func`1[[System.Management.Automation.PSNonBindableType@P]]@C]]@P]]",
            ));
        }
        let full = format!(
            "System.Management.Automation.PSMethod`1[[System.Management.Automation.MethodGroup`1[[System.Func`{}[{}]@C]]@P]]",
            args.len(),
            args.join(",")
        );
        return Ok(expand_type(&full));
    }
    let Member {
        full_type: full, ..
    } = lookup_method(frame, &m.receiver, m.name).ok_or(Error::Unsupported(span))?;
    Ok(expand_type(full))
}

fn expand_type(encoded: &str) -> String {
    encoded
        .replace("@C", catalog::CORE)
        .replace("@P", catalog::AUTOMATION)
}

fn display_type(full: &str) -> String {
    let full = full.strip_prefix("unmanaged ").unwrap_or(full);
    if let Some(parameter) = reflection::parameter_name(full) {
        return parameter.to_owned();
    }
    // Strip only brackets enclosing assembly-qualified generic arguments.
    // Array ranks and the brackets of the generic argument list survive.
    full.replace(&format!("{}]", catalog::CORE), "")
        .replace(&format!("{}]", catalog::AUTOMATION), "")
        .replace("[[", "[")
        .replace(",[", ",")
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
        ", System.Collections.Specialized, Version=11.0.0.0, Culture=neutral, PublicKeyToken=b03f5f7f11d50a3a"
    } else {
        catalog::CORE
    };
    Ok(format!("System.Management.Automation.PSReference`1[[{ty}{assembly}]]").into())
}
