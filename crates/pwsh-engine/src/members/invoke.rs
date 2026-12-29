use super::*;
use crate::data;
use pwsh_runtime::Output;

// Fixed parameters, optional parameters, and a final ParamArray all participate
// in overload selection, including the synthesized array accessors.
fn accepts_count(frame: &Frame<'_>, method: &BoundMember, count: usize) -> bool {
    if matches!(method.name, "Get" | "Set" | "Address")
        && let Value::Object(h) = method.receiver
        && let Ok(Object::Array(a)) = frame.inspect(h)
    {
        return count == a.dimensions().len() + usize::from(method.name == "Set");
    }
    let Some((_, overloads, _)) = receiver_type(frame, &method.receiver)
        .and_then(|kind| catalog::lookup(kind, &identifier(method.name)))
    else {
        return false;
    };
    overloads.iter().any(|signature| {
        let Some((_, parameters)) = signature.split_once('(') else {
            return false;
        };
        let Some((parameters, _)) = parameters.split_once(')') else {
            return false;
        };
        let mut max = 0;
        for param in parameters.split(", ").filter(|s| !s.is_empty()) {
            if param.starts_with("Params ") {
                return count >= max;
            }
            if count == max && !param.contains(" = ") {
                return false;
            }
            max += 1;
        }
        count <= max
    })
}

pub(super) fn count_error(name: &str, count: usize) -> String {
    format!(r#"Cannot find an overload for "{name}" and the argument count: "{count}"."#)
}

pub(super) fn call_error(name: &str, count: usize, detail: &str) -> String {
    format!(r#"Exception calling "{name}" with "{count}" argument(s): "{detail}""#)
}

pub(super) fn property_error(
    span: Span,
    name: &str,
    count: Option<usize>,
    set: bool,
    detail: String,
) -> Error {
    let (action, method, id) = if set {
        ("setting", "InvokeSet", "SetValueInvocationException")
    } else {
        ("getting", "Invoke", "GetValueInvocationException")
    };
    let message = format!(r#"Exception {action} "{name}": "{detail}""#);
    match count {
        Some(n) => Error::Invocation {
            span,
            id,
            message: call_error(method, n, &message),
        },
        None => Error::Invocation {
            span,
            id: "ExceptionWhenGetting",
            message,
        },
    }
}

pub(super) fn conversion_error(
    value: &Value,
    ty: &str,
    method: &str,
    parameter: &str,
    span: Span,
) -> Error {
    let Some(text) = data::scalar_string(value) else {
        return Error::Unsupported(span);
    };
    if ty.ends_with(']') || matches!(ty, "Object" | "String" | "Boolean") {
        return Error::Unsupported(span);
    }
    let reason = if ty == "Char" && matches!(value, Value::String(_)) {
        "String must be exactly one character long.".to_owned()
    } else if data::integer(value).is_some() {
        let target = match ty {
            "Byte" => "an unsigned byte".to_owned(),
            "SByte" => "a signed byte".to_owned(),
            "Char" => "a character".to_owned(),
            "Int16" | "Int32" | "Int64" => format!("an {ty}"),
            _ => format!("a {ty}"),
        };
        format!("Value was either too large or too small for {target}.")
    } else {
        format!("The input string '{text}' was not in a correct format.")
    };
    Error::Invocation {
        span,
        id: "MethodArgumentConversionInvalidCastArgument",
        message: format!(
            r#"Cannot convert argument "{parameter}", with value: "{text}", for "{method}" to type "System.{ty}": "Cannot convert value "{text}" to type "System.{ty}". Error: "{reason}"""#
        ),
    }
}

pub(crate) fn invoke(
    frame: &mut Frame<'_>,
    mut receiver: Value,
    key: &str,
    args: &[Value],
    span: Span,
) -> Result<Output, Error> {
    let unsupported = || Error::Unsupported(span);
    let mut name = key;
    let mut bound = false;
    let mut outer_count = 0;
    let mut setting = false;
    let mut arguments = std::borrow::Cow::Borrowed(args);
    if arguments.contains(&Value::AutomationNull) {
        for arg in arguments.to_mut() {
            if *arg == Value::AutomationNull {
                *arg = Value::Null;
            }
        }
    }
    // Each Invoke consumes one bound receiver. An arbitrarily long chain
    // such as $m.Invoke.Invoke...Invoke() uses no native recursion.
    let method = loop {
        if matches!(receiver, Value::Null | Value::AutomationNull) {
            return Err(Error::Invocation {
                span,
                id: "InvokeMethodOnNull",
                message: "You cannot call a method on a null-valued expression.".into(),
            });
        }
        let folded = identifier(name);
        let Some(method) = resolve(frame, &receiver, &folded) else {
            return Err(Error::Invocation {
                span,
                id: "MethodNotFound",
                message: format!(
                    "Method invocation failed because [{}] does not contain a method named '{name}'.",
                    type_name(frame, &receiver, span)?
                ),
            });
        };
        if !accepts_count(frame, &method, arguments.len()) {
            let message = count_error(name, arguments.len());
            if bound && method.kind == MemberKind::ParameterizedProperty {
                return Err(property_error(
                    span,
                    name,
                    Some(outer_count),
                    false,
                    message,
                ));
            }
            return Err(Error::Invocation {
                span,
                id: "MethodCountCouldNotFindBest",
                message,
            });
        }
        if let Value::Object(h) = &receiver
            && let Ok(Object::Member(m)) = frame.inspect(*h)
        {
            match method.name {
                "Invoke" | "InvokeSet" => {
                    let set = method.name == "InvokeSet";
                    outer_count = arguments.len();
                    let fixed = usize::from(set);
                    // InvokeSet takes the new value first. Only the remaining
                    // arguments bind to the Object[] parameter array.
                    match &arguments[fixed..] {
                        [Value::Null] => {
                            return Err(Error::Invocation {
                                span,
                                id: "PSArgumentNullException",
                                message: call_error(
                                    method.name,
                                    outer_count,
                                    r#"Cannot process argument because the value of argument "arguments" is null. Change the value of argument "arguments" to a non-null value."#,
                                ),
                            });
                        }
                        [Value::Object(a)]
                            if let Ok(Object::Array(items)) = frame.inspect(*a)
                                && items.assignable_to("Object[]") =>
                        {
                            let mut expanded = arguments[..fixed].to_vec();
                            expanded.extend_from_slice(items);
                            arguments = std::borrow::Cow::Owned(expanded);
                        }
                        _ => {}
                    }
                    receiver = m.receiver.clone();
                    name = m.name;
                    if set {
                        if name != "Item" || arguments.len() != 2 {
                            return Err(property_error(
                                span,
                                name,
                                Some(outer_count),
                                true,
                                count_error(name, arguments.len() - 1),
                            ));
                        }
                        arguments.to_mut().swap(0, 1);
                        name = "set_Item";
                        setting = true;
                    }
                    bound = true;
                    continue;
                }
                "Copy" => {
                    return Ok(Some(Value::Object(
                        frame.bind(*m.clone()).map_err(|_| unsupported())?,
                    )));
                }
                _ => {}
            }
        }
        break method;
    };
    let argc = arguments.len();
    let no_overload = || Error::Invocation {
        span,
        id: "MethodCountCouldNotFindBest",
        message: count_error(name, argc),
    };
    let exception = |id: &'static str, detail: String| {
        if setting {
            return property_error(
                span,
                "Item",
                Some(outer_count),
                true,
                call_error("set_Item", argc, &detail),
            );
        }
        if method.kind == MemberKind::ParameterizedProperty {
            let detail = if bound {
                call_error(&format!("get_{}", method.name), argc, &detail)
            } else {
                detail
            };
            return property_error(
                span,
                method.name,
                bound.then_some(outer_count),
                false,
                detail,
            );
        }
        Error::Invocation {
            span,
            id: if bound { "DotNetMethodException" } else { id },
            message: call_error(method.name, argc, &detail),
        }
    };
    let index = |arg: &Value, i: usize, parameter: &str| {
        if matches!(arg, Value::Object(_)) {
            return Err(no_overload());
        }
        data::integer(arg)
            .and_then(|n| i32::try_from(n).ok())
            .ok_or_else(|| {
                let param = if bound || parameter.is_empty() {
                    i.to_string()
                } else {
                    parameter.to_owned()
                };
                let method_name = if !bound && method.kind == MemberKind::ParameterizedProperty {
                    format!("get_{}", method.name)
                } else {
                    method.name.to_owned()
                };
                let target =
                    if matches!(method.name, "GetValue" | "SetValue") && parameter == "index" {
                        "Int64"
                    } else {
                        "Int32"
                    };
                let err = conversion_error(arg, target, &method_name, &param, span);
                if method.kind == MemberKind::ParameterizedProperty
                    && let Error::Invocation { message, .. } = err
                {
                    property_error(
                        span,
                        method.name,
                        bound.then_some(outer_count),
                        false,
                        message,
                    )
                } else {
                    err
                }
            })
    };
    let args = arguments.as_ref();
    let runtime = |_| unsupported();
    let result = match (method.name, args) {
        ("GetType", []) => Value::Type(type_name(frame, &receiver, span)?.into()),
        ("GetEnumerator" | "EnumerateRunes", _) => return cursors::create(frame, &receiver, method.name, args, span, &exception, bound),
        ("TryFormat" | "TryCopyTo" | "Deconstruct", _) => return buffers::invoke(frame, &receiver, method.name, args, span, &exception, bound),
        (name, _) if name.starts_with("TryWrite") || (name == "CopyTo" && argc == 1 && matches!(receiver, Value::String(_) | Value::Utf16(_))) => {
            return buffers::invoke(frame, &receiver, name, args, span, &exception, bound);
        }
        ("GetObjectData" | "OnDeserialization", _) => return auxiliary::serialize(frame, &receiver, method.name, args, span, &exception, bound),
        ("GetPinnableReference", []) if let Value::String(s) = &receiver => {
            if !bound {
                return Err(auxiliary::byref_error("Char", span));
            }
            // Materialize the pointed-to value. Never expose a raw reference.
            Value::Char(s.encode_utf16().next().unwrap_or(0))
        }
        ("GetPinnableReference", []) if let Value::Utf16(s) = &receiver => {
            if !bound {
                return Err(auxiliary::byref_error("Char", span));
            }
            Value::Char(s.first().copied().unwrap_or(0))
        }
        ("get_Length", []) if let Value::String(s) = &receiver => size(s.encode_utf16().count(), span)?,
        ("get_Length", []) if let Value::Utf16(s) = &receiver => size(s.len(), span)?,
        (name, _)
            if let Value::Utf16(s) = &receiver
                && !auxiliary::convertible(name) =>
        {
            return strings::invoke_utf16(frame, s, name, args, span, &exception, bound.then_some(outer_count));
        }
        (name, _)
            if let Value::String(s) = &receiver
                && !auxiliary::convertible(name) =>
        {
            return strings::invoke(frame, s, name, args, span, &exception, bound.then_some(outer_count));
        }
        (name, _)
            if receiver.scalar_type().is_some()
                || matches!(receiver, Value::MemberType(_) | Value::Enum("System.Management.Automation.PSMemberTypes", _)) =>
        {
            return scalars::invoke(frame, &receiver, name, args, span, &exception, bound);
        }
        (name, _)
            if let Value::Object(h) = receiver
                && matches!(frame.inspect(h), Ok(Object::Enumerator(_)))
                && !matches!(name, "ToString" | "Equals" | "GetHashCode") =>
        {
            return cursors::invoke(frame, h, name, span, &exception);
        }
        ("set_Value", [value])
            if let Value::Object(h) = receiver
                && matches!(frame.inspect(h), Ok(Object::Reference(_))) =>
        {
            frame.set_reference(h, value.clone()).map_err(runtime)?;
            return Ok(None);
        }
        ("set_Value", [_])
            if let Value::Object(h) = receiver
                && matches!(frame.inspect(h), Ok(Object::Member(_))) =>
        {
            return Err(exception(
                "ExtendedTypeSystemException",
                format!(
                    r#"Cannot set the Value property for PSMemberInfo object of type "{}"."#,
                    type_name(frame, &receiver, span)?
                ),
            ));
        }
        (name, _) if matches!(receiver, Value::Rune(_) | Value::Comparer(_)) && matches!(name, "Equals" | "GetHashCode") => {
            auxiliary::comparison(frame, &receiver, name, args, span, &exception, bound)?
        }
        ("Equals", [other]) => Value::Boolean(auxiliary::equal(frame, &receiver, other)),
        ("GetHashCode", []) => Value::Int32(auxiliary::hash(frame, &receiver)),
        ("ToString", [])
            if let Value::Object(h) = receiver
                && let Ok(Object::Member(m)) = frame.inspect(h) =>
        {
            string(signatures(frame, m, span)?.join(", "))
        }
        ("ToString", [])
            if let Value::Object(h) = receiver
                && matches!(frame.inspect(h), Ok(Object::Entry(_))) =>
        {
            return collections::invoke(frame, h, method.name, args, span, &exception);
        }
        ("ToString", _) => auxiliary::display(frame, &receiver, args, span)?,
        ("get_Count", [])
            if let Value::Object(h) = receiver
                && matches!(frame.inspect(h), Ok(Object::List(_)))
                && frame.list_count(h).is_err() =>
        {
            return Err(exception(
                "InvalidOperationException",
                "This range in the underlying list is invalid. A possible cause is that elements were removed.".into(),
            ));
        }
        (getter, []) if getter.starts_with("get_") => {
            let property_name = &getter[4..];
            let folded = identifier(property_name);
            if let Value::Object(h) = receiver
                && matches!(frame.inspect(h), Ok(Object::Dictionary(_)))
            {
                dictionary_property(frame, h, &folded, span)?.ok_or_else(unsupported)?
            } else {
                property(frame, &receiver, property_name, &folded, span)?.ok_or_else(unsupported)?
            }
        }
        (method, args) => match &receiver {
            Value::Object(h) => match frame.inspect(*h).map_err(runtime)? {
                Object::SerializationInfo(_) => auxiliary::field(frame, *h, method, args, span, &exception, bound)?,
                Object::Dictionary(_) if frame.is_read_only(*h) && matches!(method, "Add" | "set_Item" | "Clear" | "Remove" | "RemoveAt" | "Insert") => {
                    return collections::invoke(frame, *h, method, args, span, &exception);
                }
                Object::Dictionary(map) => match (method, args) {
                    ("Add" | "set_Item", [Value::Null, _]) | ("Contains" | "ContainsKey" | "Item" | "get_Item" | "Remove", [Value::Null]) => {
                        return Err(exception("ArgumentNullException", "Value cannot be null. (Parameter 'key')".into()));
                    }
                    ("Add", [key, value]) => {
                        if let Some(first) = map.original_key(key) {
                            let text = |v: &Value| data::scalar_string(v).or_else(|| type_name(frame, v, span).ok()).unwrap_or_default();
                            let original = text(first);
                            let added = text(key);
                            frame.prepare_insert(*h).map_err(runtime)?;
                            return Err(exception(
                                "ArgumentException",
                                format!("Item has already been added. Key in dictionary: '{original}'  Key being added: '{added}'"),
                            ));
                        }
                        frame.set_key(*h, key.clone(), value.clone()).map_err(runtime)?;
                        return Ok(None);
                    }
                    ("Contains" | "ContainsKey", [key]) => Value::Boolean(map.get_key(key).is_some()),
                    ("ContainsValue", [query]) => Value::Boolean(map.entries().any(|(_, v)| auxiliary::equal(frame, v, query))),
                    ("Item" | "get_Item", [Value::String(key)]) => map.get(key).cloned().unwrap_or(Value::Null),
                    ("Item" | "get_Item", [Value::Int32(index)]) if map.order() == Order::Ordered => {
                        map.entries().nth(*index as usize).map(|(_, v)| v.clone()).ok_or_else(|| {
                            exception(
                                "ArgumentOutOfRangeException",
                                "Index was out of range. Must be non-negative and less than the size of the collection. (Parameter 'index')".into(),
                            )
                        })?
                    }
                    ("Item" | "get_Item", [key]) => map.get_key(key).cloned().unwrap_or(Value::Null),
                    ("set_Item", [index, value]) => {
                        if let Value::Int32(i) = index
                            && map.order() == Order::Ordered
                        {
                            frame.set_key_at(*h, *i as usize, value.clone()).map_err(|e| match e {
                                pwsh_runtime::Error::IndexOutOfBounds => exception("ArgumentOutOfRangeException", data::ORDERED_SET_RANGE.into()),
                                pwsh_runtime::Error::NullKey => exception("ArgumentNullException", "Value cannot be null. (Parameter 'key')".into()),
                                _ => exception("InvalidCastException", "Specified cast is not valid.".into()),
                            })?;
                        } else {
                            frame.set_key(*h, index.clone(), value.clone()).map_err(|e| match e {
                                pwsh_runtime::Error::IndexOutOfBounds => exception("ArgumentOutOfRangeException", data::ORDERED_ITEM_RANGE.into()),
                                _ => runtime(e),
                            })?;
                        }
                        return Ok(None);
                    }
                    ("Remove", [key]) => {
                        frame.remove_key(*h, key).map_err(runtime)?;
                        return Ok(None);
                    }
                    ("Clear", []) => {
                        frame.clear(*h).map_err(runtime)?;
                        return Ok(None);
                    }
                    ("Clone", []) => Value::Object(frame.clone_dictionary(*h).map_err(runtime)?),
                    _ => return collections::invoke(frame, *h, method, args, span, &exception),
                },
                Object::Array(a) => match (method, args) {
                    ("GetLength" | "GetLongLength" | "GetLowerBound" | "GetUpperBound", [arg]) => {
                        let dim = index(arg, 0, "dimension")?;
                        let n = *a
                            .dimensions()
                            .get(dim as usize)
                            .ok_or_else(|| exception("IndexOutOfRangeException", "Array does not have that many dimensions.".into()))?;
                        match method {
                            "GetLowerBound" => Value::Int32(0),
                            "GetUpperBound" => Value::Int32(n as i32 - 1),
                            "GetLongLength" => Value::Int64(n as i64),
                            _ => size(n, span)?,
                        }
                    }
                    ("Item" | "get_Item" | "GetValue" | "Get" | "Set" | "SetValue" | "set_Item" | "Address", _) => {
                        if method == "Address" && !bound {
                            return Err(auxiliary::byref_error(a.element_type(), span));
                        }
                        let (indices, write) = match method {
                            "SetValue" => (&args[1..], Some(&args[0])),
                            "Set" | "set_Item" => (&args[..argc - 1], args.last()),
                            _ => (args, None),
                        };
                        if matches!(method, "SetValue" | "GetValue") && matches!(indices, [Value::Null]) {
                            return Err(Error::Invocation {
                                span,
                                id: "MethodCountCouldNotFindBest",
                                message: format!(r#"Multiple ambiguous overloads found for "{name}" and the argument count: "{argc}"."#),
                            });
                        }
                        let mut packed = false;
                        let indices = if matches!(method, "SetValue" | "GetValue")
                            && let [Value::Object(arg)] = indices
                            && let Ok(Object::Array(items)) = frame.inspect(*arg)
                            && items.dimensions().len() == 1
                        {
                            packed = true;
                            &items[..]
                        } else {
                            indices
                        };
                        if indices.len() != a.dimensions().len() {
                            let detail = match indices.len() {
                                1 if !packed => "Array was not a one-dimensional array.",
                                2 if !packed => "Array was not a two-dimensional array.",
                                3 if !packed => "Array was not a three-dimensional array.",
                                _ => "Indices length does not match the array rank.",
                            };
                            return Err(exception("ArgumentException", detail.into()));
                        }
                        let mut coords = Vec::with_capacity(indices.len());
                        for (i, arg) in indices.iter().enumerate() {
                            let parameter = match (method, indices.len(), i) {
                                ("Set" | "Get", _, _) => "",
                                (_, 1, _) => "index",
                                (_, 2 | 3, 0) => "index1",
                                (_, 2 | 3, 1) => "index2",
                                (_, 3, 2) => "index3",
                                _ => "indices",
                            };
                            if matches!(method, "GetValue" | "SetValue")
                                && let Some(n) = data::integer(arg)
                                && i64::try_from(n).is_ok()
                                && i32::try_from(n).is_err()
                            {
                                return Err(exception(
                                    "ArgumentOutOfRangeException",
                                    format!("Arrays larger than 2GB are not supported. (Parameter '{parameter}')"),
                                ));
                            }
                            coords.push(index(arg, i + usize::from(method == "SetValue"), parameter)?);
                        }
                        // CLR methods reject negative indices. Only PowerShell
                        // subscripting resolves these relative to the end.
                        let offset = a
                            .offset(&coords)
                            .filter(|_| coords.iter().all(|n| *n >= 0))
                            .ok_or_else(|| exception("IndexOutOfRangeException", "Index was outside the bounds of the array.".into()))?;
                        let Some(value) = write else {
                            return Ok(Some(a[offset].clone()));
                        };
                        let element = a.element_type().to_owned();
                        // The synthesized Set takes a typed parameter. SetValue
                        // and IList.set_Item accept Object and let the CLR perform
                        // only primitive widening or a reference assignment.
                        let value = if method == "Set" {
                            data::convert(frame, &element, value.clone(), span)
                                .map_err(|_| conversion_error(value, &element, method, &(argc - 1).to_string(), span))?
                        } else if value == &Value::Null {
                            Value::default_for(&element).ok_or_else(unsupported)?
                        } else if let Some(from) = value.scalar_type()
                            && from != element
                            && !matches!(from, "Decimal" | "String")
                            && !matches!(element.as_str(), "String" | "Decimal" | "Object")
                            && !element.ends_with(']')
                        {
                            if !can_widen(from, &element) {
                                return Err(exception(
                                    "ArgumentException",
                                    "Cannot widen from source type to target type either because the source type is a not a primitive type or the conversion cannot be accomplished.".into(),
                                ));
                            }
                            data::convert(frame, &element, value.clone(), span)?
                        } else {
                            value.clone()
                        };
                        frame
                            .replace(*h, offset, value)
                            .map_err(|_| exception("InvalidCastException", "Object cannot be stored in an array of this type.".into()))?;
                        return Ok(None);
                    }
                    ("Contains" | "IndexOf", [_]) if a.dimensions().len() != 1 => {
                        return Err(exception("RankException", "Only single dimension arrays are supported here.".into()));
                    }
                    ("Contains", [query]) => Value::Boolean(a.iter().any(|v| auxiliary::equal(frame, v, query))),
                    ("IndexOf", [query]) => match a.iter().position(|v| auxiliary::equal(frame, v, query)) {
                        Some(i) => size(i, span)?,
                        None => Value::Int32(-1),
                    },
                    ("Clone", []) => {
                        let (element, dimensions, items) = (a.element_type().to_owned(), a.dimensions().to_vec(), a.to_vec());
                        Value::Object(frame.typed_array(&element, dimensions, items).map_err(runtime)?)
                    }
                    _ => return collections::invoke(frame, *h, method, args, span, &exception),
                },
                _ => return collections::invoke(frame, *h, method, args, span, &exception),
            },
            _ => return Err(no_overload()),
        },
    };
    Ok(Some(result))
}

pub(super) fn can_widen(from: &str, to: &str) -> bool {
    match from {
        "Byte" => matches!(to, "Char" | "Int16" | "UInt16") || can_widen("UInt16", to),
        "SByte" => to == "Int16" || can_widen("Int16", to),
        "Char" => to == "UInt16" || can_widen("UInt16", to),
        "UInt16" => matches!(to, "Char" | "Int32" | "UInt32") || can_widen("UInt32", to),
        "Int16" => to == "Int32" || can_widen("Int32", to),
        "UInt32" => matches!(to, "Int64" | "UInt64" | "Single" | "Double"),
        "Int32" => matches!(to, "Int64" | "Single" | "Double"),
        "Int64" | "UInt64" => matches!(to, "Single" | "Double"),
        "Single" => to == "Double",
        _ => false,
    }
}

pub(super) fn integer_width(value: &Value) -> Option<i32> {
    Some(match value {
        Value::Byte(_) | Value::SByte(_) => 1,
        Value::Int16(_) | Value::UInt16(_) | Value::Char(_) => 2,
        Value::Int32(_) | Value::UInt32(_) => 4,
        Value::Int64(_) | Value::UInt64(_) => 8,
        _ => return None,
    })
}

pub(super) fn compare(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
    if a.scalar_type() != b.scalar_type() {
        return None;
    }
    Some(match (a, b) {
        (Value::Single(x), Value::Single(y)) => x
            .partial_cmp(y)
            .unwrap_or_else(|| y.is_nan().cmp(&x.is_nan())),
        (Value::Double(x), Value::Double(y)) => x
            .partial_cmp(y)
            .unwrap_or_else(|| y.is_nan().cmp(&x.is_nan())),
        (Value::Decimal(x), Value::Decimal(y)) => {
            // Align integral and fractional parts separately to avoid
            // overflowing u128 when the two scales differ by up to 28.
            let parts = |d: &pwsh_runtime::Decimal| {
                let unit = 10u128.pow(d.scale().into());
                let n = d.magnitude();
                let sign = if d.negative { -1 } else { 1 };
                let fraction = (n % unit) * 10u128.pow(28 - u32::from(d.scale()));
                ((n / unit) as i128 * sign, fraction as i128 * sign)
            };
            parts(x).cmp(&parts(y))
        }
        (Value::Boolean(x), Value::Boolean(y)) => x.cmp(y),
        _ if integer_width(a).is_some() => data::integer(a)?.cmp(&data::integer(b)?),
        _ => return None,
    })
}

pub(super) fn integer_format(
    n: i128,
    bytes: i32,
    format: &str,
    span: Span,
) -> Result<Value, Error> {
    let bits = n & ((1i128 << (8 * bytes)) - 1);
    Ok(string(match format {
        "X" => format!("{bits:X}"),
        "x" => format!("{bits:x}"),
        "D" | "d" => n.to_string(),
        "B" | "b" => format!("{bits:b}"),
        _ => return Err(Error::Unsupported(span)),
    }))
}
