//! SerializationInfo stores typed fields. No payload instantiates a host class.
use super::binding::Call;
use super::binding::Param;
use super::catalog::Operation as Op;
use super::*;
use crate::data;
use crate::data::Argument as _;
use pwsh_runtime::ClrString;
use pwsh_runtime::Output;
use pwsh_runtime::SerializationField;
use std::rc::Rc;

fn invalid(_: pwsh_runtime::Error) -> Error {
    Error::InvalidArgumentHandle
}

// GetObjectData can change the type before adding its first field. Apply
// the same budget check as a direct SetType call before either path commits.
pub(super) fn set_type(
    frame: &mut Frame<'_>,
    h: Handle,
    ty: Rc<str>,
    span: Span,
) -> Result<(), Error> {
    if frame.execution_limits().heap_bytes.is_some()
        && let Object::SerializationInfo(info) = frame.inspect(h).map_err(invalid)?
        && info.object_type != ty
    {
        let mut usage = frame.heap_usage();
        usage.text(&ty);
        crate::limits::heap_total(frame, usage.bytes(), span)?;
    }
    frame.set_serialization_type(h, ty).map_err(invalid)
}

pub(super) fn add(
    frame: &mut Frame<'_>,
    h: Handle,
    name: ClrString,
    value: Value,
    ty: Option<Rc<str>>,
    span: Span,
    exception: &dyn Fn(&'static str, String) -> Error,
) -> Result<(), Error> {
    let declared = match ty {
        Some(ty) => ty,
        None if value == Value::Null => "System.Object".into(),
        None => type_name(frame, &value, span)?.into(),
    };
    if let Object::SerializationInfo(info) = frame.inspect(h).map_err(invalid)?
        && info.field(&name).is_none()
    {
        crate::limits::collection(frame, info.fields.len() + 1, span)?;
        if frame.execution_limits().heap_bytes.is_some() {
            let mut usage = frame.heap_usage();
            usage.clr(&name);
            usage.text(&declared);
            usage.value(&value);
            usage.add_bytes(info.field_growth_bytes());
            crate::limits::heap_total(frame, usage.bytes(), span)?;
        }
    }
    if !frame
        .add_field(
            h,
            SerializationField {
                name,
                value,
                declared,
            },
        )
        .map_err(invalid)?
    {
        return Err(exception(
            "SerializationException",
            "Cannot add the same member twice to a SerializationInfo object.".into(),
        ));
    }
    Ok(())
}

pub(super) fn property(
    frame: &mut Frame<'_>,
    h: Handle,
    key: Property,
    span: Span,
) -> Result<Output, Error> {
    let object = frame.inspect(h).map_err(invalid)?;
    let field = match object {
        Object::SerializationInfo(info) => {
            return Ok(Some(match key {
                Property::MemberCount => size(info.fields.len(), span)?,
                Property::ObjectType => Value::Type(info.object_type.clone()),
                Property::FullTypeName => info
                    .full_name
                    .clone()
                    .map(Value::from)
                    .unwrap_or_else(|| string(info.object_type.clone())),
                Property::AssemblyName => {
                    info.assembly.clone().map(Value::from).unwrap_or_else(|| {
                        let assembly = if info
                            .object_type
                            .starts_with("System.Management.Automation.")
                        {
                            catalog::AUTOMATION
                        } else if info
                            .object_type
                            .starts_with("System.Collections.Specialized.")
                        {
                            catalog::SPECIALIZED
                        } else {
                            catalog::CORE
                        };
                        string(assembly.trim_start_matches(", "))
                    })
                }
                Property::IsAssemblyNameSetExplicit => Value::Boolean(info.assembly.is_some()),
                Property::IsFullTypeNameSetExplicit => Value::Boolean(info.full_name.is_some()),
                _ => return Ok(None),
            }));
        }
        Object::Context(ctx) => {
            return Ok(match key {
                Property::State => Some(Value::from(ctx.state)),
                Property::Context => Some(ctx.payload.clone()),
                _ => None,
            });
        }
        Object::FieldCursor(c) if key == Property::Current => {
            return Ok(Some(if c.current().is_some() {
                crate::limits::heap(
                    frame,
                    pwsh_runtime::Session::slot_bytes() + size_of::<SerializationField>(),
                    span,
                )?;
                Value::Object(frame.current_field(h).map_err(invalid)?)
            } else {
                Value::Null
            }));
        }
        Object::FieldCursor(c) => match c.current() {
            Some(field) => field,
            None => {
                return Ok(
                    matches!(key, Property::Name | Property::Value | Property::ObjectType)
                        .then_some(Value::Null),
                );
            }
        },
        Object::Field(field) => field.as_ref(),
        _ => return Ok(None),
    };
    Ok(match key {
        Property::Name => Some(field.name.clone().into()),
        Property::Value => Some(field.value.clone()),
        Property::ObjectType => Some(Value::Type(field.declared.clone())),
        _ => None,
    })
}

fn convert(
    frame: &mut Frame<'_>,
    v: &Value,
    target: Rc<str>,
    call: &Call<'_>,
) -> Result<Value, Error> {
    if v == &Value::Null {
        return Err(call.null("value"));
    }
    if call.overload.params.last() == Some(&Param::Type)
        && target.as_ref() == type_name(frame, v, call.span)?
    {
        return Ok(v.clone());
    }
    if matches!(call.method.operation, Op::ToString | Op::GetString)
        && v.scalar_type().is_none()
        && !matches!(v, Value::Enum(..) | Value::DateTime(_))
    {
        // Convert.ToString(Object, provider) falls back to the virtual
        // ToString. Convert.ChangeType requires IConvertible even for Object.
        return invoke::invoke(frame, v.clone(), "ToString", &[], call.span)
            .map(|v| v.unwrap_or(Value::Null));
    }
    let provider = Value::Culture("".into());
    let args = [Value::Type(target), provider];
    if v.scalar_type().is_some() || matches!(v, Value::DateTime(_) | Value::Enum(..)) {
        if let Value::Type(name) = &args[0]
            && matches!(name.as_ref(), "System.DBNull" | "System.Empty")
        {
            return Err((call.exception)(
                "InvalidCastException",
                format!("Object cannot be cast to {}.", &name[7..]),
            ));
        }
        return scalars::invoke(
            frame,
            v,
            crate::members::catalog::Operation::ToType,
            &args,
            call.span,
            call.exception,
            call.bound,
        )?
        .ok_or(Error::InvalidArgumentHandle);
    }
    let reason = if matches!(call.method.operation, Op::Convert | Op::GetValue) {
        "Object must implement IConvertible.".into()
    } else {
        format!(
            "Unable to cast object of type '{}' to type 'System.IConvertible'.",
            type_name(frame, v, call.span)?
        )
    };
    Err((call.exception)("InvalidCastException", reason))
}

fn converter(frame: &mut Frame<'_>, call: &Call<'_>) -> Result<Output, Error> {
    let target = match call.args {
        [Value::Null, Value::Null] => return Err(call.null("value")),
        [_, Value::Null] => return Err(call.null("conversionType")),
        [_, arg] if call.overload.params.last() == Some(&Param::TypeCode) => {
            use pwsh_runtime::enums::NativeEnum;
            use pwsh_runtime::enums::TypeCode;
            let code = arg
                .integer_as::<i32>()
                .and_then(|n| TypeCode::try_from(n).ok());
            let Some(name) = code.and_then(NativeEnum::name) else {
                let text = diagnostic_text(frame, arg, call.span);
                let param = if call.bound { "1" } else { "typeCode" };
                let names = TypeCode::NAMES.join(",");
                return Err(Error::Invocation {
                    span: call.span,
                    id: "MethodArgumentConversionInvalidCastArgument",
                    message: format!(
                        r#"Cannot convert argument "{param}", with value: "{text}", for "Convert" to type "System.TypeCode": "Cannot convert value "{text}" to type "System.TypeCode" due to enumeration values that are not valid. Specify one of the following enumeration values and try again. The possible enumeration values are "{names}".""#
                    ),
                });
            };
            format!("System.{name}").into()
        }
        [_, arg] => call.type_argument(frame, arg, 1)?,
        [_] => format!(
            "System.{}",
            call.method
                .operation
                .conversion_target()
                .and_then(pwsh_runtime::enums::NativeEnum::name)
                .ok_or_else(|| call.missing())?
        )
        .into(),
        _ => return Err(call.missing()),
    };
    convert(frame, &call.args[0], target, call).map(Some)
}

pub(super) fn invoke(frame: &mut Frame<'_>, h: Handle, call: &Call<'_>) -> Result<Output, Error> {
    let op = call.method.operation;
    match frame.inspect(h).map_err(invalid)? {
        Object::FormatterConverter => return converter(frame, call),
        Object::FieldCursor(c)
            if !matches!(op, Op::MoveNext | Op::Reset) && c.current().is_none() =>
        {
            return Err((call.exception)(
                "InvalidOperationException",
                "Enumeration has either not started or has already finished.".into(),
            ));
        }
        _ => {}
    }
    if let Some(key) = Property::getter(call.method.operation) {
        return property(frame, h, key, call.span);
    }
    match (op, call.args) {
        (Op::GetEnumerator, []) => {
            crate::limits::heap(
                frame,
                pwsh_runtime::Session::slot_bytes() + size_of::<pwsh_runtime::FieldCursor>(),
                call.span,
            )?;
            return Ok(Some(Value::Object(frame.field_cursor(h).map_err(invalid)?)));
        }
        (Op::MoveNext | Op::Reset, []) => {
            let advanced = frame.advance_field(h, op == Op::Reset).map_err(invalid)?;
            return Ok((op == Op::MoveNext).then_some(Value::Boolean(advanced)));
        }
        (Op::SetType, [ty]) => {
            let ty = call.type_argument(frame, ty, 0)?;
            set_type(frame, h, ty, call.span)?;
            return Ok(None);
        }
        (Op::WriteAssemblyName | Op::WriteFullTypeName, [v]) => {
            let text = call.text(frame, v, "value")?;
            crate::limits::value(frame, &Value::from(text.clone()), call.span)?;
            frame
                .set_serialization_name(h, op == Op::WriteAssemblyName, text)
                .map_err(invalid)?;
            return Ok(None);
        }
        _ => {}
    }
    let Some((key, rest)) = call.args.split_first() else {
        return Err(call.missing());
    };
    let name = call.text(frame, key, "name")?;
    if let (Op::AddValue, [value, ty @ ..]) = (op, rest) {
        let declared = ty
            .first()
            .map(|t| call.type_argument(frame, t, 2))
            .transpose()?;
        add(
            frame,
            h,
            name,
            value.clone(),
            declared,
            call.span,
            call.exception,
        )?;
        return Ok(None);
    }
    let target: Rc<str> = match rest {
        [ty] if op == Op::GetValue => call.type_argument(frame, ty, 1)?,
        [] => format!(
            "System.{}",
            call.method
                .operation
                .conversion_target()
                .and_then(pwsh_runtime::enums::NativeEnum::name)
                .ok_or_else(|| call.missing())?
        )
        .into(),
        _ => return Err(call.missing()),
    };
    let Object::SerializationInfo(info) = frame.inspect(h).map_err(invalid)? else {
        return Err(Error::InvalidArgumentHandle);
    };
    let field = info.field(&name).ok_or_else(|| {
        let text = diagnostic_text(frame, &name.into(), call.span);
        (call.exception)(
            "SerializationException",
            format!("Member '{text}' was not found."),
        )
    })?;
    // GetValue uses the recorded type for assignability. The typed
    // getters instead unbox a match and invoke the converter on a mismatch.
    if op == Op::GetValue
        && (field.value == Value::Null || reflection::assignable(&field.declared, &target))
    {
        return Ok(Some(field.value.clone()));
    }
    if op == Op::GetString && field.value == Value::Null {
        return Ok(Some(Value::Null));
    }
    if target == field.declared {
        if field.value == Value::Null {
            return Err((call.exception)(
                "NullReferenceException",
                "Object reference not set to an instance of an object.".into(),
            ));
        }
        // CLR unboxing an Int32-backed enum as Int32 yields its underlying value.
        if op == Op::GetInt32 && matches!(field.value, Value::Enum(..)) {
            return Ok(data::integer(&field.value).map(|v| Value::Int32(v as i32)));
        }
        let source = type_name(frame, &field.value, call.span)?;
        if source != target.as_ref() {
            return Err((call.exception)(
                "InvalidCastException",
                format!("Unable to cast object of type '{source}' to type '{target}'."),
            ));
        }
        return Ok(Some(field.value.clone()));
    }
    let value = field.value.clone();
    convert(frame, &value, target, call).map(Some)
}
