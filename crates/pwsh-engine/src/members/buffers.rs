//! Direct calls can borrow typed array storage for Span<T>. Invoking a
//! PSMethod through Object[] loses that borrowing conversion.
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

fn span_error(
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

pub(super) fn invoke(
    frame: &mut Frame<'_>,
    receiver: &Value,
    method: &str,
    args: &[Value],
    span: Span,
    exception: &dyn Fn(&'static str, String) -> Error,
    bound: bool,
) -> Result<Output, Error> {
    let missing = || Error::Invocation {
        span,
        id: "MethodCountCouldNotFindBest",
        message: invoke::count_error(method, args.len()),
    };
    let runtime = |_| Error::InvalidArgumentHandle;
    if method == "Deconstruct" {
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
    let copying = matches!(method, "CopyTo" | "TryCopyTo");
    let formatting = method == "TryFormat";
    let chars_only = formatting
        && matches!(
            receiver,
            Value::Boolean(_) | Value::MemberType(_) | Value::Enum(..)
        );
    if formatting
        && !chars_only
        && (matches!(args.get(2), Some(Value::Null))
            || !matches!(args.get(3), None | Some(Value::Null | Value::Culture(_))))
    {
        return Err(missing());
    }
    let target = match dest {
        Value::Object(h)
            if !bound
                && let Ok(Object::Array(a)) = frame.inspect(*h)
                && a.dimensions().len() == 1
                && ((a.element_type() == "Byte" && !copying && !chars_only)
                    || (a.element_type() == "Char" && (copying || formatting))) =>
        {
            Some((*h, a.len(), a.element_type() == "Byte"))
        }
        _ => None,
    };
    if target.is_none() && formatting && !chars_only {
        return Err(missing());
    }
    // PSMethod binds the argument array in order. A direct invocation
    // validates ref arguments before attempting to convert the destination.
    let written = if copying || bound {
        None
    } else {
        Some(reference(frame, args.get(1).ok_or_else(missing)?, 2, span)?)
    };
    let Some((h, len, bytes)) = target else {
        return Err(span_error(
            frame,
            dest,
            method,
            if bound { "0" } else { "destination" },
            if copying || chars_only {
                "System.Span`1[System.Char]"
            } else {
                "System.Span`1[System.Byte]"
            },
            span,
        ));
    };
    let units: Vec<Value> = if copying {
        match receiver {
            Value::String(s) => s.encode_utf16().map(Value::Char).collect(),
            Value::Utf16(s) => s.iter().copied().map(Value::Char).collect(),
            _ => return Err(missing()),
        }
    } else if formatting {
        let mut format_args = vec![];
        if let Some(fmt) = args.get(2) {
            match fmt {
                Value::String(_) | Value::Utf16(_) => format_args.push(fmt.clone()),
                Value::Object(handle)
                    if let Ok(Object::Array(a)) = frame.inspect(*handle)
                        && a.has_type("Char[]") =>
                {
                    let chars = a
                        .iter()
                        .filter_map(|v| {
                            if let Value::Char(c) = v {
                                Some(*c)
                            } else {
                                None
                            }
                        })
                        .collect::<Vec<_>>();
                    format_args.push(Value::from_utf16(&chars))
                }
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
            if !matches!(provider, Value::Null | Value::Culture(_)) {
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
    } else if method == "CopyTo" {
        return Err(exception(
            "ArgumentException",
            "Destination is too short. (Parameter 'destination')".into(),
        ));
    }
    if let Some(cell) = written {
        frame
            .set_reference(cell, Value::Int32(count as i32))
            .map_err(runtime)?
    }
    Ok((method != "CopyTo").then_some(Value::Boolean(fits)))
}
