//! Rune and StringComparer method adapters.
use super::binding::Call;
use super::binding::Param;
use super::catalog::Operation as Op;
use super::*;
use crate::data;
use pwsh_runtime::Output;

pub(super) fn invoke(
    frame: &mut Frame<'_>,
    receiver: &Value,
    call: &Call<'_>,
) -> Result<Output, Error> {
    let method = call.method.operation.name();
    let value = match (receiver, call.method.operation, call.args) {
        (Value::Rune(c), Op::CompareTo, [other]) => {
            // IComparable.CompareTo(object) is an explicit interface member.
            // PowerShell can call only the public CompareTo(Rune) overload.
            let rhs = auxiliary::rune_argument(
                other,
                call.method.operation,
                call.span,
                if call.bound { "0" } else { "other" },
                call.args.len(),
            )?;
            Value::Int32(*c as i32 - rhs as i32)
        }
        (Value::Rune(c), Op::ToString, []) => string(c.to_string()),
        (
            Value::Rune(_),
            Op::EncodeToUtf8 | Op::EncodeToUtf16 | Op::TryEncodeToUtf8 | Op::TryEncodeToUtf16,
            _,
        ) => {
            return buffers::invoke(frame, receiver, call);
        }
        (Value::Rune(_), _, []) if let Some(name) = Property::getter(call.method.operation) => {
            auxiliary::property(receiver, name).ok_or_else(|| call.missing())?
        }
        (Value::Comparer(_), Op::Create, [alternate]) => {
            if !call.bound
                && let Some(text) = buffers::read_chars(frame, alternate)
            {
                return Ok(Some(text));
            }
            return Err(buffers::span_error(
                frame,
                alternate,
                method,
                if call.bound { "0" } else { "alternate" },
                "System.ReadOnlySpan`1[System.Char]",
                call.span,
            ));
        }
        (Value::Comparer(mode), Op::Compare, [left, right]) => {
            let strings;
            let (left, right) = if call.overload.params == [Param::String, Param::String] {
                let mut bind = |v: &Value| {
                    data::bind_string(frame, v, call.span)?
                        .map(Value::from)
                        .ok_or_else(|| call.missing())
                };
                strings = (bind(left)?, bind(right)?);
                (&strings.0, &strings.1)
            } else {
                (left, right)
            };
            let result = collections::compare(left, right, Some(mode)).ok_or_else(|| {
                let ty = match left {
                    Value::Rune(_) => Some("Rune"),
                    Value::DateTime(_) => Some("DateTime"),
                    Value::TimeSpan(_) => Some("TimeSpan"),
                    _ => left.scalar_type(),
                };
                let message = match ty {
                    Some(name) => format!("Object must be of type {name}."),
                    None => "At least one object must implement IComparable.".into(),
                };
                (call.exception)("ArgumentException", message)
            })?;
            Value::Int32(result)
        }
        // Rune's IFormattable.ToString and ISpanFormattable.TryFormat are
        // advertised by PSMethod, but are explicit interface implementations.
        _ => return Err(call.missing()),
    };
    Ok(Some(value))
}
