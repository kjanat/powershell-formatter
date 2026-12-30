use super::*;
use crate::data;
use crate::data::Argument as _;
use pwsh_runtime::Output;

use super::binding::Param;
use super::catalog::Operation as Op;

#[derive(Clone, Copy)]
enum Site {
    Direct,
    Bound(usize),
    Set(usize),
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

fn invalid_cast(
    from: &str,
    text: &str,
    ty: &str,
    method: &str,
    parameter: &str,
    span: Span,
) -> Error {
    Error::Invocation {
        span,
        id: "MethodArgumentConversionInvalidCastArgument",
        message: format!(
            r#"Cannot convert argument "{parameter}", with value: "{text}", for "{method}" to type "System.{ty}": "Cannot convert the "{text}" value of type "{from}" to type "System.{ty}".""#
        ),
    }
}

pub(super) fn conversion_error(
    value: &Value,
    ty: &str,
    method: &str,
    parameter: &str,
    span: Span,
) -> Error {
    if *value == Value::NullString {
        return invalid_cast(
            "System.Management.Automation.Language.NullString",
            "",
            ty,
            method,
            parameter,
            span,
        );
    }
    let text = data::scalar_string(value).unwrap_or_else(|| match value {
        Value::Utf16(v) => String::from_utf16_lossy(v),
        Value::Char(c) => String::from_utf16_lossy(&[*c]),
        _ => "System.Object".into(),
    });
    if ty.ends_with(']') || matches!(ty, "Object" | "String" | "Boolean") {
        return Error::Invocation {
            span,
            id: "MethodArgumentConversionInvalidCastArgument",
            message: format!(
                r#"Cannot convert argument "{parameter}", with value: "{text}", for "{method}" to type "System.{ty}": "Cannot convert value "{text}" to type "System.{ty}".""#
            ),
        };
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

pub(super) fn runtime_error(
    e: pwsh_runtime::Error,
    exception: &dyn Fn(&'static str, String) -> Error,
) -> Error {
    use pwsh_runtime::Error::*;
    match e {
        StaleHandle | ExpectedDictionary | ExpectedArray=>Error::InvalidArgumentHandle,
        InvalidRange=>exception("InvalidOperationException","This range in the underlying list is invalid. A possible cause is that elements were removed.".into()),
        NullKey=>exception("ArgumentNullException","Value cannot be null. (Parameter 'key')".into()),
        ReadOnly=>exception("NotSupportedException","Collection is read-only.".into()),
        InvalidArrayShape=>exception("ArgumentException","Array dimensions exceeded supported range.".into()),
        IndexOutOfBounds=>exception("IndexOutOfRangeException","Index was outside the bounds of the array.".into()),
        InvalidElementType=>exception("InvalidCastException","Object cannot be stored in an array of this type.".into()),
    }
}

pub(crate) fn invoke(
    frame: &mut Frame<'_>,
    receiver: Value,
    key: &str,
    args: &[Value],
    span: Span,
) -> Result<Output, Error> {
    invoke_expression(frame, receiver, key, args, span, None)
}

pub(crate) fn invoke_expression(
    frame: &mut Frame<'_>,
    mut receiver: Value,
    key: &str,
    args: &[Value],
    span: Span,
    syntax: Option<(&pwsh_ast::Ast, &[pwsh_ast::NodeId])>,
) -> Result<Output, Error> {
    if frame.is_managed(&receiver) {
        return managed_call(frame, &receiver, key, &[], args, span, syntax);
    }
    let mut name = key;
    let mut bound_operation = None;
    let mut site = Site::Direct;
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
    let (method, overload) = loop {
        if matches!(receiver, Value::Null | Value::AutomationNull) {
            return Err(Error::Invocation {
                span,
                id: "InvokeMethodOnNull",
                message: "You cannot call a method on a null-valued expression.".into(),
            });
        }
        let method = match bound_operation {
            None => lookup_method(frame, &receiver, name),
            Some(op) => {
                receiver_type(frame, &receiver).and_then(|ty| catalog::lookup_operation(ty, op))
            }
        };
        let Some(method) = method else {
            return Err(Error::Invocation {
                span,
                id: "MethodNotFound",
                message: format!(
                    "Method invocation failed because [{}] does not contain a method named '{name}'.",
                    type_name(frame, &receiver, span)?
                ),
            });
        };
        let overload = match binding::select(
            frame,
            &receiver,
            method,
            &arguments,
            if matches!(site, Site::Direct) {
                syntax
            } else {
                None
            },
        ) {
            Ok(o) => o,
            Err(failure) => {
                let message = failure.message(name, arguments.len());
                if let Site::Bound(outer_count) = site
                    && method.operation.kind() == MemberKind::ParameterizedProperty
                {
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
        };
        if let Value::Object(h) = &receiver
            && let Ok(Object::Member(m)) = frame.inspect(*h)
        {
            match method.operation {
                Op::Invoke | Op::InvokeSet => {
                    let set = method.operation == Op::InvokeSet;
                    let outer_count = arguments.len();
                    let fixed = usize::from(set);
                    // InvokeSet takes the new value first. Only the remaining
                    // arguments bind to the Object[] parameter array.
                    match &arguments[fixed..] {
                        [Value::Null] => {
                            return Err(Error::Invocation {
                                span,
                                id: "PSArgumentNullException",
                                message: call_error(
                                    method.operation.name(),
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
                    crate::limits::value(frame, &receiver, span)?;
                    name = m.operation.name();
                    if set {
                        if m.operation != Op::Item || arguments.len() != 2 {
                            return Err(property_error(
                                span,
                                name,
                                Some(outer_count),
                                true,
                                count_error(name, arguments.len() - 1),
                            ));
                        }
                        arguments.to_mut().swap(0, 1);
                        name = Op::WriteItem.name();
                        bound_operation = Some(Op::WriteItem);
                        site = Site::Set(outer_count);
                    } else {
                        bound_operation = Some(m.operation);
                        site = Site::Bound(outer_count);
                    }
                    continue;
                }
                Op::Copy => {
                    super::check_binding(frame, span)?;
                    return Ok(Some(Value::Object(
                        frame
                            .bind(*m.clone())
                            .map_err(|_| Error::InvalidArgumentHandle)?,
                    )));
                }
                _ => {}
            }
        }
        break (method, overload);
    };
    let bound = !matches!(site, Site::Direct);
    let outer_count = match site {
        Site::Direct => 0,
        Site::Set(n) | Site::Bound(n) => n,
    };
    let setting = matches!(site, Site::Set(_));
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
        if method.operation.kind() == MemberKind::ParameterizedProperty {
            let detail = if bound {
                call_error(&format!("get_{}", method.operation.name()), argc, &detail)
            } else {
                detail
            };
            return property_error(
                span,
                method.operation.name(),
                bound.then_some(outer_count),
                false,
                detail,
            );
        }
        // The adapter uses reflection for value-type formatting overloads
        // with an IFormatProvider. The format-only overload is called directly.
        let id = if !bound {
            id
        } else if (method.operation == Op::CompareTo
            && matches!(receiver, Value::DateTime(_))
            && overload.params == [Param::Object])
            || method.operation == Op::ToString
                && (matches!(receiver, Value::DateTime(_)) || receiver.scalar_type().is_some())
                && overload.params.last() == Some(&Param::IFormatProvider)
        {
            "DotNetMethodTargetInvocation"
        } else {
            "DotNetMethodException"
        };
        Error::Invocation {
            span,
            id,
            message: call_error(
                method.operation.name(),
                if bound && overload.variadic {
                    overload.params.len()
                } else {
                    argc
                },
                &detail,
            ),
        }
    };
    let index = |arg: &Value, i: usize, parameter: &str| {
        arg.integer_as::<i32>().ok_or_else(|| {
            let param = if bound || parameter.is_empty() {
                i.to_string()
            } else {
                parameter.to_owned()
            };
            let method_name =
                if !bound && method.operation.kind() == MemberKind::ParameterizedProperty {
                    format!("get_{}", method.operation.name())
                } else {
                    method.operation.name().to_owned()
                };
            let target = if matches!(overload.params.last(), Some(Param::Long | Param::LongArray)) {
                "Int64"
            } else {
                "Int32"
            };
            let err = if matches!(arg, Value::Object(_)) {
                let from = match type_name(frame, arg, span) {
                    Ok(from) => from,
                    Err(e) => return e,
                };
                invalid_cast(&from, &from, target, &method_name, &param, span)
            } else {
                conversion_error(arg, target, &method_name, &param, span)
            };
            if method.operation.kind() == MemberKind::ParameterizedProperty
                && let Error::Invocation { message, .. } = err
            {
                property_error(
                    span,
                    method.operation.name(),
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
    let runtime = |e| runtime_error(e, &exception);
    let op = method.operation;
    // OrderedDictionary allocates the list and hash table independently.
    // Count, failed lookups and Clear can all run without allocating either.
    if let Value::Object(h) = &receiver
        && let Ok(Object::Dictionary(d)) = frame.inspect(*h)
        && let Some(n) = d.invalid_ordered_capacity()
    {
        let positional = overload.params.first() == Some(&Param::Int);
        if matches!(
            op,
            Op::GetEnumerator | Op::GetObjectData | Op::ReadKeys | Op::ReadValues
        ) || positional && matches!(op, Op::Item | Op::ReadItem)
        {
            return Err(exception(
                "ArgumentOutOfRangeException",
                "'capacity' must be non-negative. (Parameter 'capacity')".into(),
            ));
        }
        if op == Op::CopyTo
            || !frame.is_read_only(*h)
                && (op == Op::Add
                    || op == Op::WriteItem && !positional
                    || op == Op::Insert && args[0].integer_as::<i32>() == Some(0))
        {
            return Err(exception(
                "ArgumentOutOfRangeException",
                data::capacity_error(n),
            ));
        }
    }
    let call = binding::Call {
        method,
        overload,
        args,
        span,
        bound,
        exception: &exception,
    };
    match (&receiver, op) {
        (Value::Object(h), _)
            if !matches!(op, Op::GetType | Op::Equals | Op::GetHashCode)
                && (op != Op::ToString || !args.is_empty())
                && matches!(
                    frame.inspect(*h),
                    Ok(Object::SerializationInfo(_)
                        | Object::FieldCursor(_)
                        | Object::Field(_)
                        | Object::FormatterConverter)
                ) =>
        {
            return serialization::invoke(frame, *h, &call);
        }
        (Value::Rune(_) | Value::Comparer(_), _)
            if !matches!(
                op,
                Op::GetType | Op::Equals | Op::GetHashCode | Op::GetObjectData
            ) && (op != Op::ToString || matches!(receiver, Value::Rune(_))) =>
        {
            return extra::invoke(frame, &receiver, &call);
        }
        (Value::Enum(..), _)
            if !matches!(op, Op::GetType | Op::TryFormat)
                && !matches!(
                    receiver,
                    Value::Enum(pwsh_runtime::EnumValue::PSMemberTypes(_))
                ) =>
        {
            return scalars::enumeration(frame, &receiver, &call);
        }
        (Value::Type(_) | Value::TypeSignature(_), _)
            if !matches!(
                op,
                Op::GetType | Op::Equals | Op::GetHashCode | Op::ToString
            ) =>
        {
            return reflection::invoke(
                frame,
                &receiver,
                op,
                args,
                span,
                &exception,
                overload.params,
            );
        }
        (
            Value::DateTime(_)
            | Value::Culture(_)
            | Value::DateOnly(_)
            | Value::TimeOnly(_)
            | Value::TimeSpan(_)
            | Value::CultureComponent(_),
            _,
        ) if !matches!(
            op,
            Op::GetType | Op::Equals | Op::GetHashCode | Op::TryFormat | Op::GetObjectData
        ) && !(op == Op::ToString && matches!(receiver, Value::DateTime(_))) =>
        {
            return calendar::invoke(frame, &receiver, op, args, span, &exception, bound);
        }
        _ => {}
    }
    let result = match (op, args) {
        (Op::GetType, []) => runtime_type(frame, &receiver, span)?.into(),
        (Op::GetEnumerator | Op::EnumerateRunes, _) => return cursors::create(frame, &receiver, op, args, span, &exception, bound),
        _ if op == Op::Deconstruct || matches!(overload.params.first(), Some(Param::CharSpan | Param::ByteSpan)) => {
            return buffers::invoke(frame, &receiver, &call);
        }
        (Op::GetObjectData | Op::OnDeserialization, _) => return auxiliary::serialize(frame, &receiver, op, args, span, &exception, bound),
        (Op::GetPinnableReference, []) if let Value::String(s) = &receiver => {
            if !bound {
                return Err(auxiliary::byref_error("Char", span));
            }
            // Materialize the pointed-to value. Never expose a raw reference.
            Value::Char(s.encode_utf16().next().unwrap_or(0))
        }
        (Op::GetPinnableReference, []) if let Value::Utf16(s) = &receiver => {
            if !bound {
                return Err(auxiliary::byref_error("Char", span));
            }
            Value::Char(s.first().copied().unwrap_or(0))
        }
        (Op::ReadLength, []) if let Value::String(s) = &receiver => size(s.encode_utf16().count(), span)?,
        (Op::ReadLength, []) if let Value::Utf16(s) = &receiver => size(s.len(), span)?,
        (Op::ToString | Op::Clone, []) if matches!(receiver, Value::String(_) | Value::Utf16(_)) => receiver,
        (_, _) if !auxiliary::convertible(op)
            && let Some(text) = crate::utf16::Utf16::string(&receiver) =>
        {
            return strings::invoke_utf16(frame, &text, &call, bound.then_some(outer_count));
        }
        (_, _)
            if receiver.scalar_type().is_some()
                || (op == Op::ToString && matches!(receiver, Value::DateTime(_)))
                || matches!(receiver, Value::Enum(pwsh_runtime::EnumValue::PSMemberTypes(_))) =>
        {
            return scalars::invoke(frame, &receiver, op, args, span, &exception, bound);
        }
        (_, _)
            if let Value::Object(h) = receiver
                && matches!(frame.inspect(h), Ok(Object::Enumerator(_)))
                && !matches!(op, Op::ToString | Op::Equals | Op::GetHashCode) =>
        {
            return cursors::invoke(frame, h, op, span, &exception);
        }
        (Op::WriteValue, [value])
            if let Value::Object(h) = receiver
                && matches!(frame.inspect(h), Ok(Object::Reference(_))) =>
        {
            crate::limits::reference_writes(frame,&[(h,value)],span)?;
            frame.set_reference(h, value.clone()).map_err(runtime)?;
            return Ok(None);
        }
        (Op::WriteValue, [_])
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
        (_, _) if matches!(receiver, Value::Rune(_) | Value::Comparer(_)) && matches!(op, Op::Equals | Op::GetHashCode) => {
            auxiliary::comparison(frame, &receiver, op, args, span, &exception, bound)?
        }
        (Op::Equals, [other]) => Value::Boolean(auxiliary::equal(frame, &receiver, other)),
        (Op::GetHashCode, []) => Value::Int32(auxiliary::hash(frame, &receiver)),
        (Op::ToString | Op::ReadOverloadDefinitions, [])
            if let Value::Object(h) = receiver
                && let Ok(Object::Member(m)) = frame.inspect(h) =>
        {
            let definitions = signatures(frame, m, span)?.ok_or_else(|| {
                exception(
                    "ExtendedTypeSystemException",
                    format!(
                        "Cannot format the signature of method '{}' because its element type contains a function pointer array.",
                        m.operation.name()
                    ),
                )
            })?;
            if op == Op::ToString {
                string(definitions.join(", "))
            } else {
                Value::Object(frame.string_collection(definitions))
            }
        }
        (Op::ToString, [])
            if let Value::Object(h) = receiver
                && matches!(frame.inspect(h), Ok(Object::Entry(_))) =>
        {
            return collections::invoke(frame, h, op, args, span, &exception);
        }
        (Op::ToString, []) if receiver==Value::NullString => Value::Null,
        (Op::ToString, _) => auxiliary::display(frame, &receiver, span)?,
        (Op::ReadCount, [])
            if let Value::Object(h) = receiver
                && matches!(frame.inspect(h), Ok(Object::List(_)))
                && frame.list_count(h).is_err() =>
        {
            return Err(exception(
                "InvalidOperationException",
                "This range in the underlying list is invalid. A possible cause is that elements were removed.".into(),
            ));
        }
        (_, []) if let Some(folded)=Property::getter(op) => {
            if let Value::Object(h) = receiver
                && matches!(frame.inspect(h), Ok(Object::Dictionary(_)))
            {
                dictionary_property(frame, h, folded, span)?.ok_or_else(no_overload)?
            } else {
                adapted_property(frame, &receiver, folded, span)?.ok_or_else(no_overload)?
            }
        }
        (_, args) => match &receiver {
            Value::Object(h) => match frame.inspect(*h).map_err(runtime)? {

                Object::Dictionary(_) if frame.is_read_only(*h) && matches!(op, Op::Add | Op::WriteItem | Op::Clear | Op::Remove | Op::RemoveAt | Op::Insert) => {
                    return collections::invoke(frame, *h, op, args, span, &exception);
                }
                Object::Dictionary(map) => match (op, args) {
                    (Op::Add | Op::WriteItem, [Value::Null, _]) | (Op::Contains | Op::ContainsKey | Op::Item | Op::ReadItem | Op::Remove, [Value::Null]) => {
                        return Err(exception("ArgumentNullException", "Value cannot be null. (Parameter 'key')".into()));
                    }
                    (Op::Add, [key, value]) => {
                        if let Some(first) = map.original_key(frame.key(key)) {
                            let original = diagnostic_text(frame,first,span);
                            let added = diagnostic_text(frame,key,span);
                            frame.prepare_insert(*h).map_err(runtime)?;
                            return Err(exception(
                                "ArgumentException",
                                format!("Item has already been added. Key in dictionary: '{original}'  Key being added: '{added}'"),
                            ));
                        }
                        crate::limits::dictionary_key_insert(frame, map, key, span)?;
                        frame.set_key(*h, key.clone(), value.clone()).map_err(runtime)?;
                        return Ok(None);
                    }
                    (Op::Contains | Op::ContainsKey, [key]) => Value::Boolean(map.get_key(frame.key(key)).is_some()),
                    (Op::ContainsValue, [query]) => Value::Boolean(map.entries().any(|(_, v)| auxiliary::equal(frame, v, query))),
                    (Op::Item | Op::ReadItem, [Value::String(key)]) => map.get(key).cloned().unwrap_or(Value::Null),
                    (Op::Item | Op::ReadItem, [Value::Int32(index)]) if map.order() == Order::Ordered && overload.params.first()==Some(&Param::Int) => {
                        map.entries().nth(*index as usize).map(|(_, v)| v.clone()).ok_or_else(|| {
                            exception(
                                "ArgumentOutOfRangeException",
                                "Index was out of range. Must be non-negative and less than the size of the collection. (Parameter 'index')".into(),
                            )
                        })?
                    }
                    (Op::Item | Op::ReadItem, [key]) => map.get_key(frame.key(key)).cloned().unwrap_or(Value::Null),
                    (Op::WriteItem, [index, value]) => {
                        if let Value::Int32(i) = index
                            && map.order() == Order::Ordered && overload.params.first()==Some(&Param::Int)
                        {
                            if frame.execution_limits().heap_bytes.is_some() && (*i as usize)<map.entries().len() {
                                let bytes=frame.dictionary_index_heap_growth(*h,*i as usize,true).map_err(runtime)?;
                                crate::limits::heap(frame,bytes,span)?;
                            }
                            frame.set_key_at(*h, *i as usize, value.clone()).map_err(|e| match e {
                                pwsh_runtime::Error::IndexOutOfBounds => exception("ArgumentOutOfRangeException", data::ORDERED_SET_RANGE.into()),
                                pwsh_runtime::Error::NullKey => exception("ArgumentNullException", "Value cannot be null. (Parameter 'key')".into()),
                                _ => exception("InvalidCastException", "Specified cast is not valid.".into()),
                            })?;
                        } else {
                            if map.get_key(frame.key(index)).is_none() {
                                crate::limits::dictionary_key_insert(frame, map, index, span)?;
                            } else if frame.execution_limits().heap_bytes.is_some(){
                                crate::limits::heap(frame,map.replacement_heap_growth(frame.key(index)),span)?;
                            }
                            frame.set_key(*h, index.clone(), value.clone()).map_err(|e| match e {
                                pwsh_runtime::Error::IndexOutOfBounds => exception("ArgumentOutOfRangeException", data::ORDERED_ITEM_RANGE.into()),
                                _ => runtime(e),
                            })?;
                        }
                        return Ok(None);
                    }
                    (Op::Remove, [key]) => {
                        if frame.execution_limits().heap_bytes.is_some(){
                            let bytes=frame.removal_heap_growth(*h,key).map_err(runtime)?;
                            crate::limits::heap(frame,bytes,span)?;
                        }
                        frame.remove_key(*h, key).map_err(runtime)?;
                        return Ok(None);
                    }
                    (Op::Clear, []) => {
                        frame.clear(*h).map_err(runtime)?;
                        return Ok(None);
                    }
                    (Op::Clone, []) => {
                        crate::limits::collection(frame, map.entries().len(), span)?;
                        if frame.execution_limits().heap_bytes.is_some(){
                            crate::limits::heap(frame, map.clone_heap_bytes(), span)?;
                        }
                        Value::Object(frame.clone_dictionary(*h).map_err(runtime)?)
                    }
                    _ => return collections::invoke(frame, *h, op, args, span, &exception),
                },
                Object::Array(a) => match (op, args) {
                    (Op::GetLength | Op::GetLongLength | Op::GetLowerBound | Op::GetUpperBound, [arg]) => {
                        let dim = index(arg, 0, "dimension")?;
                        let n = *a
                            .dimensions()
                            .get(dim as usize)
                            .ok_or_else(|| exception("IndexOutOfRangeException", "Array does not have that many dimensions.".into()))?;
                        match op {
                            Op::GetLowerBound => Value::Int32(0),
                            Op::GetUpperBound => Value::Int32(n as i32 - 1),
                            Op::GetLongLength => Value::Int64(n as i64),
                            _ => size(n, span)?,
                        }
                    }
                    (Op::Item | Op::ReadItem | Op::GetValue | Op::Get | Op::Set | Op::SetValue | Op::WriteItem | Op::Address, _) => {
                        if op == Op::Address && !bound {
                            return Err(auxiliary::byref_error(a.element_type(), span));
                        }
                        let (indices, write) = match op {
                            Op::SetValue => (&args[1..], Some(&args[0])),
                            Op::Set | Op::WriteItem => (&args[..argc - 1], args.last()),
                            _ => (args, None),
                        };
                        if matches!(op, Op::SetValue | Op::GetValue) && matches!(indices, [Value::Null]) {
                            return Err(Error::Invocation {
                                span,
                                id: "MethodCountCouldNotFindBest",
                                message: format!(r#"Multiple ambiguous overloads found for "{op}" and the argument count: "{argc}"."#),
                            });
                        }
                        let mut packed = false;
                        let indices = if matches!(op, Op::SetValue | Op::GetValue)
                            && let [Value::Object(arg)] = indices
                            && let Ok(Object::Array(items)) = frame.inspect(*arg)
                            && items.dimensions().len() == 1
                        {
                            packed = true;
                            &items[..]
                        } else {
                            indices
                        };
                        let mut coords = Vec::with_capacity(indices.len());
                        for (i, arg) in indices.iter().enumerate() {
                            let parameter = match (op, indices.len(), i) {
                                (Op::Set | Op::Get, _, _) => "",
                                (_, 1, _) => "index",
                                (_, 2 | 3, 0) => "index1",
                                (_, 2 | 3, 1) => "index2",
                                (_, 3, 2) => "index3",
                                _ => "indices",
                            };
                            if matches!(op, Op::GetValue | Op::SetValue)
                                && let Some(n) = data::integer(arg)
                                && i64::try_from(n).is_ok()
                                && i32::try_from(n).is_err()
                            {
                                return Err(exception(
                                    "ArgumentOutOfRangeException",
                                    format!("Arrays larger than 2GB are not supported. (Parameter '{parameter}')"),
                                ));
                            }
                            coords.push(index(arg, i + usize::from(op == Op::SetValue), parameter)?);
                        }
                        if indices.len() != a.dimensions().len() {
                            let detail = match indices.len() {
                                1 if !packed => "Array was not a one-dimensional array.",
                                2 if !packed => "Array was not a two-dimensional array.",
                                3 if !packed => "Array was not a three-dimensional array.",
                                _ => "Indices length does not match the array rank.",
                            };
                            return Err(exception("ArgumentException", detail.into()));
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
                        let value = if a.element_signature().is_some() {
                            value.clone()
                        } else if op == Op::Set {
                            data::convert(frame, &element, value.clone(), span)
                                .map_err(|error| match error {
                                    Error::ResourceLimit { .. } => error,
                                    _ => conversion_error(value, &element, op.name(), &(argc - 1).to_string(), span),
                                })?
                        } else if value == &Value::Null {
                            Value::default_for(&element).ok_or_else(no_overload)?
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
                    (Op::Contains | Op::IndexOf, [_]) if a.dimensions().len() != 1 => {
                        return Err(exception("RankException", "Only single dimension arrays are supported here.".into()));
                    }
                    (Op::Contains, [query]) => Value::Boolean(a.iter().any(|v| auxiliary::equal(frame, v, query))),
                    (Op::IndexOf, [query]) => match a.iter().position(|v| auxiliary::equal(frame, v, query)) {
                        Some(i) => size(i, span)?,
                        None => Value::Int32(-1),
                    },
                    (Op::Clone, []) if let Some(element) = a.element_signature() => {
                        check_signature_array(frame, element.signature(), a.len(), span)?;
                        Value::Object(frame.signature_array(element.clone(), a.to_vec()).map_err(runtime)?)
                    }
                    (Op::Clone, []) => {
                        crate::limits::typed_array(frame,a.element_type(),a.dimensions().len(),a.len(),span)?;
                        let (element, dimensions, items) = (a.element_type().to_owned(), a.dimensions().to_vec(), a.to_vec());
                        Value::Object(frame.typed_array(&element, dimensions, items).map_err(runtime)?)
                    }
                    _ => return collections::invoke(frame, *h, op, args, span, &exception),
                },
                _ => return collections::invoke(frame, *h, op, args, span, &exception),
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
