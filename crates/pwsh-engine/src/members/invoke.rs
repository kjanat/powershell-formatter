use super::*;
use crate::data;
use pwsh_runtime::Output;

// Fixed parameters, optional parameters, and a final ParamArray all participate
// in overload selection, even for methods without an execution handler yet.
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

fn count_error(name: &str, count: usize) -> String {
    format!(r#"Cannot find an overload for "{name}" and the argument count: "{count}"."#)
}

fn call_error(name: &str, count: usize, detail: &str) -> String {
    format!(r#"Exception calling "{name}" with "{count}" argument(s): "{detail}""#)
}

fn property_error(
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

fn conversion_error(value: &Value, ty: &str, method: &str, parameter: &str, span: Span) -> Error {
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
        ("ToString", [] | [Value::Null]) => match &receiver {
            Value::Single(n) => string(pwsh_runtime::invariant_single(*n)),
            Value::Double(n) => string(pwsh_runtime::invariant_double(*n)),
            Value::Type(name) => string(super::display_type(name)),
            Value::MemberType(kind) => string(match kind {
                MemberKind::Method => "Method",
                MemberKind::ParameterizedProperty => "ParameterizedProperty",
            }),
            Value::Object(h) => match frame.inspect(*h).map_err(runtime)? {
                Object::Member(m) => string(signatures(frame, m, span)?.join(", ")),
                _ => string(type_name(frame, &receiver, span)?),
            },
            _ => string(data::scalar_string(&receiver).ok_or_else(unsupported)?),
        },
        ("Equals", [other]) => Value::Boolean(
            compare(&receiver, other).map_or_else(|| receiver == *other, |ord| ord.is_eq()),
        ),
        ("CompareTo", [Value::Null]) if receiver.scalar_type().is_some() => Value::Int32(1),
        ("CompareTo", [other])
            if receiver.scalar_type().is_some() && !matches!(receiver, Value::String(_)) =>
        {
            let ty = receiver.scalar_type().unwrap();
            let ord = compare(&receiver, other).ok_or_else(|| {
                exception("ArgumentException", format!("Object must be of type {ty}."))
            })?;
            Value::Int32(ord as i32)
        }
        ("GetHashCode", []) if matches!(receiver, Value::Boolean(_)) => {
            Value::Int32(i32::from(receiver == Value::Boolean(true)))
        }
        ("GetByteCount" | "GetShortestBitLength" | "GetHashCode", [])
            if integer_width(&receiver).is_some() =>
        {
            let bytes = integer_width(&receiver).unwrap();
            let n = data::integer(&receiver).unwrap();
            Value::Int32(match method.name {
                "GetByteCount" => bytes,
                "GetShortestBitLength" => {
                    if n < 0 {
                        129 - n.leading_ones() as i32
                    } else {
                        128 - n.leading_zeros() as i32
                    }
                }
                _ if matches!(receiver, Value::Char(_)) => (n | (n << 16)) as i32,
                _ if bytes == 8 => (n ^ (n >> 32)) as i32,
                _ => n as i32,
            })
        }
        ("ToString", [Value::String(format)])
            if integer_width(&receiver).is_some() && !matches!(receiver, Value::Char(_)) =>
        {
            integer_format(
                data::integer(&receiver).unwrap(),
                integer_width(&receiver).unwrap(),
                format,
                span,
            )?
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
            Value::String(s) => match (method, args) {
                ("Clone", []) => receiver,
                ("ToUpper" | "ToUpperInvariant", []) => string(
                    s.chars()
                        .map(|c| {
                            if method == "ToUpper" && c == 'ı' {
                                'I'
                            } else if c == 'ſ' {
                                'S'
                            } else {
                                pwsh_runtime::ordinal_uppercase(c)
                            }
                        })
                        .collect::<String>(),
                ),
                ("ToUpperOrdinal", []) => string(
                    s.chars()
                        .map(pwsh_runtime::ordinal_uppercase)
                        .collect::<String>(),
                ),
                ("ToLower" | "ToLowerInvariant" | "ToLowerOrdinal", []) => string(
                    s.chars()
                        .map(|c| {
                            if method == "ToLower" && c == 'İ' {
                                'i'
                            } else {
                                pwsh_runtime::invariant_lowercase(c)
                            }
                        })
                        .collect::<String>(),
                ),
                ("Trim", []) => string(s.trim()),
                ("TrimStart", []) => string(s.trim_start()),
                ("TrimEnd", []) => string(s.trim_end()),
                ("StartsWith", [Value::String(q)]) => Value::Boolean(s.starts_with(q.as_ref())),
                ("EndsWith", [Value::String(q)]) => Value::Boolean(s.ends_with(q.as_ref())),
                ("Contains", [Value::String(q)]) => Value::Boolean(s.contains(q.as_ref())),
                ("Contains" | "StartsWith" | "EndsWith" | "IndexOf" | "LastIndexOf", [q])
                    if integer_width(q).is_some() =>
                {
                    let unit = data::integer(q)
                        .and_then(|n| u16::try_from(n).ok())
                        .ok_or_else(|| {
                            conversion_error(
                                q,
                                "Char",
                                method,
                                if bound { "0" } else { "value" },
                                span,
                            )
                        })?;
                    let mut units = s.encode_utf16();
                    match method {
                        "Contains" => Value::Boolean(units.any(|c| c == unit)),
                        "StartsWith" => Value::Boolean(units.next() == Some(unit)),
                        "EndsWith" => Value::Boolean(units.last() == Some(unit)),
                        _ => {
                            let mut matches = units.enumerate().filter(|(_, c)| *c == unit);
                            let found = if method == "IndexOf" {
                                matches.next()
                            } else {
                                matches.last()
                            };
                            match found {
                                Some((i, _)) => size(i, span)?,
                                None => Value::Int32(-1),
                            }
                        }
                    }
                }
                ("IndexOf" | "LastIndexOf", [Value::String(q)]) => {
                    let found = if method == "IndexOf" {
                        s.find(q.as_ref())
                    } else {
                        s.rfind(q.as_ref())
                    };
                    match found {
                        Some(i) => size(s[..i].encode_utf16().count(), span)?,
                        None => Value::Int32(-1),
                    }
                }
                ("Replace", [Value::String(old), Value::String(new)]) if !old.is_empty() => {
                    string(s.replace(old.as_ref(), new))
                }
                ("Split", [Value::String(delimiter)]) if !delimiter.is_empty() => {
                    let items: Vec<_> = s.split(delimiter.as_ref()).map(string).collect();
                    Value::Object(
                        frame
                            .typed_array("String", vec![items.len()], items)
                            .map_err(runtime)?,
                    )
                }
                ("Chars" | "get_Chars", [arg]) => {
                    let i = index(arg, 0, "index")?;
                    let unit = usize::try_from(i)
                        .ok()
                        .and_then(|i| s.encode_utf16().nth(i));
                    let Some(unit) = unit else {
                        let detail = "Index was outside the bounds of the array.";
                        return Err(exception("IndexOutOfRangeException", detail.into()));
                    };
                    Value::Char(unit)
                }
                ("ToCharArray", []) => {
                    let units: Vec<_> = s.encode_utf16().map(Value::Char).collect();
                    Value::Object(
                        frame
                            .typed_array("Char", vec![units.len()], units)
                            .map_err(runtime)?,
                    )
                }
                ("Substring", [arg] | [arg, _]) => {
                    let start = index(arg, 0, "startIndex")?;
                    let length = args.get(1).map(|arg| index(arg, 1, "length")).transpose()?;
                    let units: Vec<_> = s.encode_utf16().collect();
                    let out_of_range = |message: &str| {
                        exception("ArgumentOutOfRangeException", message.to_owned())
                    };
                    let from = usize::try_from(start).map_err(|_| {
                        out_of_range(
                            "startIndex cannot be less than zero. (Parameter 'startIndex')",
                        )
                    })?;
                    let tail=units.get(from..).ok_or_else(||{
                        out_of_range("startIndex cannot be larger than length of string. (Parameter 'startIndex')")
                    })?;
                    let part = if let Some(len) = length {
                        let len = usize::try_from(len).map_err(|_| {
                            out_of_range("length cannot be less than zero. (Parameter 'length')")
                        })?;
                        tail.get(..len).ok_or_else(||{
                            out_of_range("Index and length must refer to a location within the string. (Parameter 'length')")
                        })?
                    } else {
                        tail
                    };
                    string(String::from_utf16(part).map_err(|_| unsupported())?)
                }
                (
                    "Substring" | "ToUpper" | "ToLower" | "ToUpperInvariant" | "ToLowerInvariant",
                    _,
                ) => return Err(no_overload()),
                _ => return Err(unsupported()),
            },
            Value::Object(h) => match frame.inspect(*h).map_err(runtime)? {
                Object::StringCollection(_) => {
                    return super::collection_call(frame, *h, method, args, span);
                }
                Object::Dictionary(map) => match (method, args) {
                    ("Add" | "set_Item", [Value::Null, _])
                    | (
                        "Contains" | "ContainsKey" | "Item" | "get_Item" | "Remove",
                        [Value::Null],
                    ) => {
                        return Err(exception(
                            "ArgumentNullException",
                            "Value cannot be null. (Parameter 'key')".into(),
                        ));
                    }
                    ("Add", [Value::String(key), value]) => {
                        if map.get(key).is_some() {
                            let spelling = map
                                .entries()
                                .filter_map(|(k, _)| {
                                    if let Value::String(s) = k {
                                        Some(s.as_ref())
                                    } else {
                                        None
                                    }
                                })
                                .find(|k| identifier(k) == identifier(key))
                                .unwrap_or(key);
                            return Err(exception(
                                "ArgumentException",
                                format!(
                                    "Item has already been added. Key in dictionary: '{spelling}'  Key being added: '{key}'"
                                ),
                            ));
                        }
                        frame.set(*h, key, value.clone()).map_err(runtime)?;
                        return Ok(None);
                    }
                    ("Add", [key, value]) => {
                        if map.get_key(key).is_some() {
                            let k =
                                data::scalar_string(key).unwrap_or_else(|| "System.Object".into());
                            return Err(exception(
                                "ArgumentException",
                                format!(
                                    "Item has already been added. Key in dictionary: '{k}'  Key being added: '{k}'"
                                ),
                            ));
                        }
                        frame
                            .set_key(*h, key.clone(), value.clone())
                            .map_err(runtime)?;
                        return Ok(None);
                    }
                    ("Contains" | "ContainsKey", [key]) => {
                        Value::Boolean(map.get_key(key).is_some())
                    }
                    ("ContainsValue", [query]) => {
                        Value::Boolean(map.entries().any(|(_, v)| v == query))
                    }
                    ("Item" | "get_Item", [Value::String(key)]) => {
                        map.get(key).cloned().unwrap_or(Value::Null)
                    }
                    ("Item" | "get_Item", [Value::Int32(index)])
                        if map.order() == Order::Ordered =>
                    {
                        map.entries()
                            .nth(*index as usize)
                            .map(|(_, v)| v.clone())
                            .ok_or_else(||exception("ArgumentOutOfRangeException","Index was out of range. Must be non-negative and less than the size of the collection. (Parameter 'index')".into()))?
                    }
                    ("Item" | "get_Item", [key]) => {
                        map.get_key(key).cloned().unwrap_or(Value::Null)
                    }
                    ("set_Item", [index, value]) => {
                        let key = match index{
                            Value::Int32(i) if map.order() == Order::Ordered => map.entries().nth(*i as usize).ok_or_else(||exception("ArgumentOutOfRangeException",data::ORDERED_SET_RANGE.into()))?.0.clone(),
                            key=>key.clone(),
                        };
                        frame.set_key(*h,key,value.clone()).map_err(runtime)?;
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
                    ("Clone", []) => {
                        let pairs: Vec<_> = map
                            .entries()
                            .map(|(k, v)| (k.to_owned(), v.clone()))
                            .collect();
                        let clone = frame.dictionary(map.order());
                        for (k, v) in pairs {
                            frame.set_key(clone, k, v).map_err(runtime)?
                        }
                        Value::Object(clone)
                    }
                    _ => return Err(unsupported()),
                },
                Object::Array(a) => match (method, args) {
                    ("GetLength" | "GetLongLength" | "GetLowerBound" | "GetUpperBound", [arg]) => {
                        let dim = index(arg, 0, "dimension")?;
                        let n = *a.dimensions().get(dim as usize).ok_or_else(|| {
                            exception(
                                "IndexOutOfRangeException",
                                "Array does not have that many dimensions.".into(),
                            )
                        })?;
                        match method {
                            "GetLowerBound" => Value::Int32(0),
                            "GetUpperBound" => Value::Int32(n as i32 - 1),
                            "GetLongLength" => Value::Int64(n as i64),
                            _ => size(n, span)?,
                        }
                    }
                    (
                        "Item" | "get_Item" | "GetValue" | "Get" | "Set" | "SetValue" | "set_Item",
                        _,
                    ) => {
                        let (indices, write) = match method {
                            "SetValue" => (&args[1..], Some(&args[0])),
                            "Set" | "set_Item" => (&args[..argc - 1], args.last()),
                            _ => (args, None),
                        };
                        if matches!(method, "SetValue" | "GetValue")
                            && matches!(indices, [Value::Null])
                        {
                            return Err(Error::Invocation {
                                span,
                                id: "MethodCountCouldNotFindBest",
                                message: format!(
                                    r#"Multiple ambiguous overloads found for "{name}" and the argument count: "{argc}"."#
                                ),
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
                                    format!(
                                        "Arrays larger than 2GB are not supported. (Parameter '{parameter}')"
                                    ),
                                ));
                            }
                            coords.push(index(
                                arg,
                                i + usize::from(method == "SetValue"),
                                parameter,
                            )?);
                        }
                        // CLR methods reject negative indices. Only PowerShell
                        // subscripting resolves these relative to the end.
                        let offset = a
                            .offset(&coords)
                            .filter(|_| coords.iter().all(|n| *n >= 0))
                            .ok_or_else(|| {
                                exception(
                                    "IndexOutOfRangeException",
                                    "Index was outside the bounds of the array.".into(),
                                )
                            })?;
                        let Some(value) = write else {
                            return Ok(Some(a[offset].clone()));
                        };
                        let element = a.element_type().to_owned();
                        // The synthesized Set takes a typed parameter. SetValue
                        // and IList.set_Item accept Object and let the CLR perform
                        // only primitive widening or a reference assignment.
                        let value = if method == "Set" {
                            data::convert(frame, &element, value.clone(), span).map_err(|_| {
                                conversion_error(
                                    value,
                                    &element,
                                    method,
                                    &(argc - 1).to_string(),
                                    span,
                                )
                            })?
                        } else if value == &Value::Null {
                            Value::default_for(&element).ok_or_else(unsupported)?
                        } else if let Some(from) = value.scalar_type()
                            && from != element
                            && !matches!(from, "Decimal" | "String")
                            && !matches!(element.as_str(), "String" | "Decimal" | "Object")
                            && !element.ends_with(']')
                        {
                            if !can_widen(from, &element) {
                                return Err(exception("ArgumentException","Cannot widen from source type to target type either because the source type is a not a primitive type or the conversion cannot be accomplished.".into()));
                            }
                            data::convert(frame, &element, value.clone(), span)?
                        } else {
                            value.clone()
                        };
                        frame.replace(*h, offset, value).map_err(|_| {
                            exception(
                                "InvalidCastException",
                                "Object cannot be stored in an array of this type.".into(),
                            )
                        })?;
                        return Ok(None);
                    }
                    ("Contains", [query]) => Value::Boolean(a.contains(query)),
                    ("IndexOf", [query]) => match a.iter().position(|v| v == query) {
                        Some(i) => size(i, span)?,
                        None => Value::Int32(-1),
                    },
                    ("Clone", []) => {
                        let (element, dimensions, items) = (
                            a.element_type().to_owned(),
                            a.dimensions().to_vec(),
                            a.to_vec(),
                        );
                        Value::Object(
                            frame
                                .typed_array(&element, dimensions, items)
                                .map_err(runtime)?,
                        )
                    }
                    _ => return Err(unsupported()),
                },
                _ => return Err(unsupported()),
            },
            _ => return Err(unsupported()),
        },
    };
    Ok(Some(result))
}

fn can_widen(from: &str, to: &str) -> bool {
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

fn integer_width(value: &Value) -> Option<i32> {
    Some(match value {
        Value::Byte(_) | Value::SByte(_) => 1,
        Value::Int16(_) | Value::UInt16(_) | Value::Char(_) => 2,
        Value::Int32(_) | Value::UInt32(_) => 4,
        Value::Int64(_) | Value::UInt64(_) => 8,
        _ => return None,
    })
}

fn compare(a: &Value, b: &Value) -> Option<std::cmp::Ordering> {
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

fn integer_format(n: i128, bytes: i32, format: &str, span: Span) -> Result<Value, Error> {
    let Some((kind, precision)) = format.split_at_checked(1) else {
        return Ok(string(n.to_string()));
    };
    let width = if precision.is_empty() {
        0
    } else {
        usize::from(
            precision
                .parse::<u16>()
                .map_err(|_| Error::Unsupported(span))?,
        )
    };
    let bits = n & ((1i128 << (8 * bytes)) - 1);
    Ok(string(match kind {
        "X" => format!("{bits:0width$X}"),
        "x" => format!("{bits:0width$x}"),
        "D" | "d" => format!(
            "{}{:0width$}",
            if n < 0 { "-" } else { "" },
            n.unsigned_abs()
        ),
        "B" | "b" => format!("{bits:0width$b}"),
        _ => return Err(Error::Unsupported(span)),
    }))
}
