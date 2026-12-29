//! Native adapted members. Reading a method creates a first-class value.
//! Direct calls perform method lookup even if a dictionary key shadows it.
mod catalog;
mod invoke;
pub(super) use invoke::invoke;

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

#[derive(Clone, Copy)]
enum Receiver {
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
        Value::String(_) => Receiver::String,
        Value::Type(_) => Receiver::Type,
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
            Object::Array(_) => Receiver::Array,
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

fn resolve(frame: &Frame<'_>, receiver: &Value, key: &str) -> Option<BoundMember> {
    let (name, _, _) = catalog::lookup(receiver_type(frame, receiver)?, key)?;
    Some(BoundMember {
        receiver: receiver.clone(),
        name,
        kind: match name {
            "Item" | "Chars" => MemberKind::ParameterizedProperty,
            _ => MemberKind::Method,
        },
    })
}

fn signatures(frame: &Frame<'_>, m: &BoundMember, span: Span) -> Result<Vec<String>, Error> {
    let (_, definitions, _) = receiver_type(frame, &m.receiver)
        .and_then(|kind| catalog::lookup(kind, &identifier(m.name)))
        .ok_or(Error::Unsupported(span))?;
    // CLR arrays synthesize Get, Set and Address for the element type and
    // rank. Other methods are inherited unchanged from Array and IList.
    if let Value::Object(h) = m.receiver
        && let Ok(Object::Array(a)) = frame.inspect(h)
        && matches!(m.name, "Get" | "Set" | "Address")
    {
        let element = a.element_type();
        let base = element.split('[').next().unwrap();
        let alias = match base {
            "Object" => "System.Object",
            "Boolean" => "bool",
            "Byte" => "byte",
            "SByte" => "sbyte",
            "Int16" => "short",
            "UInt16" => "ushort",
            "Int32" => "int",
            "UInt32" => "uint",
            "Int64" => "long",
            "UInt64" => "ulong",
            "Single" => "float",
            "Double" => "double",
            "Decimal" => "decimal",
            "Char" => "char",
            "String" => "string",
            _ => return Err(Error::Unsupported(span)),
        };
        let ty = format!("{alias}{}", &element[base.len()..]);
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
    let Ok(Object::Dictionary(map)) = frame.inspect(view.dictionary) else {
        unreachable!("views trace their dictionary")
    };
    if view.kind == ViewKind::Entries {
        let pairs: Vec<_> = map
            .entries()
            .map(|(k, v)| (k.to_owned(), v.clone()))
            .collect();
        return pairs
            .into_iter()
            .map(|(k, v)| Value::Object(frame.entry(k, v).expect("live map entry")))
            .collect();
    }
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
        "ISREADONLY" | "ISFIXEDSIZE" | "ISSYNCHRONIZED" => Value::Boolean(false),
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
    if let Value::Type(name) = receiver {
        let base = name.split("[[").next().unwrap();
        match folded {
            "NAME" => return Ok(Some(string(base.rsplit(['.', '+']).next().unwrap()))),
            "FULLNAME" => return Ok(Some(string(name.clone()))),
            "NAMESPACE" => {
                return Ok(Some(
                    base.rsplit_once('.')
                        .map_or(Value::Null, |(ns, _)| string(ns)),
                ));
            }
            "ISARRAY" => return Ok(Some(Value::Boolean(base.ends_with(']')))),
            "ISGENERICTYPE" => return Ok(Some(Value::Boolean(base.contains('`')))),
            _ => {}
        }
    }
    if let Value::Object(h) = receiver {
        match frame.inspect(*h).map_err(|_| unsupported())? {
            Object::Dictionary(map) => {
                if let Some(value) = map.get(key) {
                    return Ok(Some(value.clone()));
                }
                if let Some(value) = dictionary_property(frame, *h, folded, span)? {
                    return Ok(Some(value));
                }
            }
            Object::StringCollection(items) => match folded {
                "COUNT" => return size(items.len(), span).map(Some),
                "ISFIXEDSIZE" | "ISREADONLY" | "ISSYNCHRONIZED" => {
                    return Ok(Some(Value::Boolean(false)));
                }
                _ => {}
            },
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
    if let Some(method) = resolve(frame, receiver, folded) {
        return Ok(Some(Value::Object(
            frame.bind(method).map_err(|_| unsupported())?,
        )));
    }
    Ok(match (receiver, folded) {
        (Value::Null | Value::AutomationNull, "LENGTH" | "COUNT") => Some(Value::Int32(0)),
        (Value::String(text), "LENGTH") => Some(size(text.encode_utf16().count(), span)?),
        (Value::Object(h), _)
            if matches!(
                frame.inspect(*h),
                Ok(Object::View(_) | Object::Array(_) | Object::StringCollection(_))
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
            results.push(found);
            continue;
        }
        let Value::Object(h) = value else { continue };
        if path.contains(&h) {
            return Err(Error::Unsupported(span));
        }
        let items = match frame.inspect(h) {
            Ok(Object::Array(a)) => a.to_vec(),
            Ok(Object::StringCollection(items)) => items.clone(),
            Ok(Object::View(v)) => enumerate_view(frame, *v),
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

pub(super) fn type_name(frame: &Frame<'_>, value: &Value, span: Span) -> Result<String, Error> {
    Ok(match value {
        Value::Object(h) => match frame.inspect(*h).map_err(|_| Error::Unsupported(span))? {
            Object::StringCollection(_)=> format!("System.Collections.ObjectModel.Collection`1[[System.String{}]]",catalog::CORE),
            Object::Array(a) => format!(
                "System.{}[{}]",
                a.element_type(),
                ",".repeat(a.dimensions().len() - 1)
            ),
            Object::Dictionary(d) => match d.order() {
                Order::Ordered => "System.Collections.Specialized.OrderedDictionary".to_owned(),
                Order::Unordered => "System.Collections.Hashtable".to_owned(),
            },
            Object::Entry(_)=>"System.Collections.DictionaryEntry".into(),
            Object::View(v) if v.kind==ViewKind::Entries=>"System.Collections.ArrayList".into(),
            Object::View(v) if matches!(frame.inspect(v.dictionary),Ok(Object::Dictionary(d)) if d.order()==Order::Ordered) => "System.Collections.Specialized.OrderedDictionary+OrderedDictionaryKeyValueCollection".to_owned(),
            Object::View(v) => match v.kind {
                ViewKind::Entries=>unreachable!(),
                ViewKind::Keys => "System.Collections.Hashtable+KeyCollection".to_owned(),
                ViewKind::Values => "System.Collections.Hashtable+ValueCollection".to_owned(),
            },
            Object::Member(m) => match m.kind {
                MemberKind::Method => method_type(frame,m,span)?,
                MemberKind::ParameterizedProperty => {
                    "System.Management.Automation.PSParameterizedProperty".to_owned()
                }
            },
        },
        Value::MemberType(_) => "System.Management.Automation.PSMemberTypes".to_owned(),
        Value::Type(_) => "System.RuntimeType".to_owned(),
        _ => format!(
            "System.{}",
            value.scalar_type().ok_or(Error::Unsupported(span))?
        ),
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
    let (_, _, full) = receiver_type(frame, &m.receiver)
        .and_then(|kind| catalog::lookup(kind, &identifier(m.name)))
        .ok_or(Error::Unsupported(span))?;
    Ok(expand_type(full))
}

fn expand_type(encoded: &str) -> String {
    encoded
        .replace("@C", catalog::CORE)
        .replace("@P", catalog::AUTOMATION)
}

fn display_type(full: &str) -> String {
    // Strip only brackets enclosing assembly-qualified generic arguments.
    // Array ranks and the brackets of the generic argument list survive.
    full.replace(&format!("{}]", catalog::CORE), "")
        .replace(&format!("{}]", catalog::AUTOMATION), "")
        .replace("[[", "[")
        .replace(",[", ",")
}

fn collection_call(
    frame: &mut Frame<'_>,
    h: Handle,
    method: &str,
    args: &[Value],
    span: Span,
) -> Result<Option<Value>, Error> {
    let unsupported = || Error::Unsupported(span);
    let Ok(Object::StringCollection(items)) = frame.inspect(h) else {
        return Err(unsupported());
    };
    let position = |value: &Value| items.iter().position(|v| v == value);
    let index = |i: i32| usize::try_from(i).map_err(|_| unsupported());
    match (method, args) {
        ("Add", [Value::String(s)]) => frame.insert_string(h, items.len(), s.to_string()),
        ("Insert", [Value::Int32(i), Value::String(s)]) => {
            frame.insert_string(h, index(*i)?, s.to_string())
        }
        ("set_Item", [Value::Int32(i), Value::String(s)]) => {
            frame.replace_string(h, index(*i)?, s.to_string())
        }
        ("get_Item" | "Item", [Value::Int32(i)]) => {
            return items
                .get(index(*i)?)
                .cloned()
                .map(Some)
                .ok_or_else(unsupported);
        }
        ("RemoveAt", [Value::Int32(i)]) => frame.remove_string(h, index(*i)?),
        ("Clear", []) => frame.clear_strings(h),
        ("Contains", [v]) => return Ok(Some(Value::Boolean(position(v).is_some()))),
        ("IndexOf", [v]) => return Ok(Some(Value::Int32(position(v).map_or(-1, |i| i as i32)))),
        ("Remove", [v]) => {
            let at = position(v);
            if let Some(i) = at {
                frame.remove_string(h, i).map_err(|_| unsupported())?;
            }
            return Ok(Some(Value::Boolean(at.is_some())));
        }
        _ => return Err(unsupported()),
    }
    .map_err(|_| unsupported())?;
    Ok(None)
}
