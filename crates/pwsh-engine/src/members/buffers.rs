//! Direct calls can borrow typed array storage for Span<T>. Invoking a
//! PSMethod through Object[] loses that borrowing conversion.
use super::binding::Call;
use super::binding::Param;
use super::catalog::Operation as Op;
use super::*;
use crate::data;
use pwsh_runtime::Output;

fn reference(frame: &Frame<'_>, v: &Value, i: usize, span: Span) -> Result<Handle, Error> {
    if let Value::Object(h) = v
        && matches!(frame.inspect(*h), Ok(Object::Reference(_)))
    {
        return Ok(*h);
    }
    Err(Error::Invocation {
        span,
        id: "NonRefArgumentToRefParameterMsg",
        message: format!(
            "Argument: '{i}' should be a System.Management.Automation.PSReference. Use [ref]."
        ),
    })
}

pub(super) fn span_error(
    frame: &Frame<'_>,
    v: &Value,
    method: &str,
    param: &str,
    ty: &str,
    span: Span,
) -> Error {
    let text = data::scalar_string(v)
        .or_else(|| type_name(frame, v, span).ok())
        .unwrap_or_default();
    Error::Invocation {
        span,
        id: "MethodArgumentConversionInvalidCastArgument",
        message: format!(
            r#"Cannot convert argument "{param}", with value: "{text}", for "{method}" to type "{ty}": "Cannot convert to the ByRef-like type "{ty}". ByRef-like types are not supported in PowerShell.""#
        ),
    }
}

/// PowerShell borrows a string or a single-dimensional Char[] for ReadOnlySpan<char>.
pub(super) fn read_chars(frame: &Frame<'_>, value: &Value) -> Option<Value> {
    match value {
        Value::String(_) | Value::Utf16(_) => Some(value.clone()),
        Value::Object(h)
            if let Ok(Object::Array(a)) = frame.inspect(*h)
                && a.has_type("Char[]") =>
        {
            let units = a
                .iter()
                .map(|v| match v {
                    Value::Char(c) => *c,
                    _ => unreachable!("typed char array"),
                })
                .collect::<Vec<_>>();
            Some(Value::from_utf16(&units))
        }
        _ => None,
    }
}

pub(super) fn format_provider(value: &Value) -> bool {
    matches!(value, Value::Null | Value::Culture(_))
        || matches!(value, Value::CultureComponent(c) if matches!(c.type_name, "NumberFormatInfo" | "DateTimeFormatInfo"))
}

pub(super) fn invoke(
    frame: &mut Frame<'_>,
    receiver: &Value,
    call: &Call<'_>,
) -> Result<Output, Error> {
    let (method, args, span, exception, bound) = (
        call.method.name,
        call.args,
        call.span,
        call.exception,
        call.bound,
    );
    let operation = call.method.operation;
    let missing = || call.missing();
    let runtime = |_| Error::InvalidArgumentHandle;
    if operation == Op::Deconstruct {
        let [key, value] = args else {
            return Err(missing());
        };
        let key = reference(frame, key, 1, span)?;
        let value = reference(frame, value, 2, span)?;
        let Value::Object(h) = receiver else {
            return Err(missing());
        };
        let Object::Entry(pair) = frame.inspect(*h).map_err(runtime)? else {
            return Err(missing());
        };
        let (k, v) = *pair.clone();
        frame.set_reference(key, k).map_err(runtime)?;
        frame.set_reference(value, v).map_err(runtime)?;
        return Ok(None);
    }
    let Some(dest) = args.first() else {
        return Err(missing());
    };
    let copying = matches!(operation, Op::CopyTo | Op::TryCopyTo);
    let formatting = operation == Op::TryFormat;
    let encode_count = matches!(operation, Op::EncodeToUtf8 | Op::EncodeToUtf16);
    let bytes = match call.overload.params.first() {
        Some(Param::ByteSpan) => true,
        Some(Param::CharSpan) => false,
        _ => return Err(missing()),
    };
    // A single public destination overload can diagnose a conversion
    // failure directly. Char/byte overloads require a matching destination.
    let chars_only = formatting && call.method.overloads.len() == 1;
    if formatting
        && !chars_only
        && (matches!(args.get(2), Some(Value::Null))
            || args.get(3).is_some_and(|p| !format_provider(p)))
    {
        return Err(missing());
    }
    let target = match dest {
        Value::Object(h)
            if !bound
                && let Ok(Object::Array(a)) = frame.inspect(*h)
                && a.dimensions().len() == 1
                && a.element_type() == if bytes { "Byte" } else { "Char" } =>
        {
            Some((*h, a.len()))
        }
        _ => None,
    };
    if target.is_none() && formatting && !chars_only {
        return Err(missing());
    }
    // PSMethod binds the argument array in order. A direct invocation
    // validates ref arguments before attempting to convert the destination.
    let written = if !bound && call.overload.params.get(1) == Some(&Param::RefInt) {
        Some(reference(frame, args.get(1).ok_or_else(missing)?, 2, span)?)
    } else {
        None
    };
    let Some((h, len)) = target else {
        return Err(span_error(
            frame,
            dest,
            method,
            if bound { "0" } else { "destination" },
            if !bytes {
                "System.Span`1[System.Char]"
            } else {
                "System.Span`1[System.Byte]"
            },
            span,
        ));
    };
    let units: Vec<Value> = if let Value::Rune(c) = receiver {
        if !bytes {
            c.encode_utf16(&mut [0; 2])
                .iter()
                .copied()
                .map(Value::Char)
                .collect()
        } else {
            c.encode_utf8(&mut [0; 4])
                .bytes()
                .map(Value::Byte)
                .collect()
        }
    } else if copying {
        match receiver {
            Value::String(s) => s.encode_utf16().map(Value::Char).collect(),
            Value::Utf16(s) => s.iter().copied().map(Value::Char).collect(),
            _ => return Err(missing()),
        }
    } else if formatting {
        let mut format_args = vec![];
        if let Some(fmt) = args.get(2) {
            match read_chars(frame, fmt) {
                Some(value) => format_args.push(value),
                _ if chars_only => {
                    return Err(span_error(
                        frame,
                        fmt,
                        method,
                        "format",
                        "System.ReadOnlySpan`1[System.Char]",
                        span,
                    ));
                }
                _ => return Err(missing()),
            }
        }
        if let Some(provider) = args.get(3) {
            if !format_provider(provider) {
                let from = type_name(frame, provider, span)?;
                let text = data::scalar_string(provider).unwrap_or_else(|| from.clone());
                return Err(Error::Invocation {
                    span,
                    id: "MethodArgumentConversionInvalidCastArgument",
                    message: format!(
                        r#"Cannot convert argument "provider", with value: "{text}", for "{method}" to type "System.IFormatProvider": "Cannot convert the "{text}" value of type "{from}" to type "System.IFormatProvider".""#
                    ),
                });
            }
            format_args.push(provider.clone())
        }
        let result = scalars::invoke(
            frame,
            receiver,
            "ToString",
            &format_args,
            span,
            exception,
            false,
        )
        .map_err(|e| {
            if matches!(
                e,
                Error::Invocation {
                    id: "MethodCountCouldNotFindBest",
                    ..
                }
            ) {
                missing()
            } else {
                e
            }
        })?;
        // The CLR byte formatter encodes custom literal code units
        // independently. Even a paired surrogate is invalid in that path.
        let invalid_unit = || {
            exception(
                "ArgumentOutOfRangeException",
                "Specified argument was out of the range of valid values. (Parameter 'ch')".into(),
            )
        };
        match result {
            Some(Value::String(s)) if bytes && s.chars().any(|c| c.len_utf16() == 2) => {
                return Err(invalid_unit());
            }
            Some(Value::String(s)) if bytes => s.bytes().map(Value::Byte).collect(),
            Some(Value::String(s)) => s.encode_utf16().map(Value::Char).collect(),
            Some(Value::Utf16(s)) if !bytes => s.iter().copied().map(Value::Char).collect(),
            Some(Value::Utf16(_)) => return Err(invalid_unit()),
            _ => return Err(missing()),
        }
    } else {
        scalars::write_bytes(receiver, method)
            .ok_or_else(missing)?
            .into_iter()
            .map(Value::Byte)
            .collect()
    };
    let fits = units.len() <= len;
    let count = if fits { units.len() } else { 0 };
    if fits {
        for (i, v) in units.into_iter().enumerate() {
            frame.replace(h, i, v).map_err(runtime)?
        }
    } else if operation == Op::CopyTo || encode_count {
        return Err(exception(
            "ArgumentException",
            "Destination is too short. (Parameter 'destination')".into(),
        ));
    }
    if encode_count {
        return Ok(Some(Value::Int32(count as i32)));
    }
    if let Some(cell) = written {
        frame
            .set_reference(cell, Value::Int32(count as i32))
            .map_err(runtime)?
    }
    Ok((operation != Op::CopyTo).then_some(Value::Boolean(fits)))
}
