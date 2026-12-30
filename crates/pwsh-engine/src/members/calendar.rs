//! DateTime, CultureInfo and their typed return values.
use super::scalars::Culture;
use super::*;
use crate::data;
use crate::members::catalog::Operation as Op;
use pwsh_runtime::CultureComponent;
use pwsh_runtime::CultureInfo;
use pwsh_runtime::DateTime;
use pwsh_runtime::DateTimeKind;
use pwsh_runtime::Output;
use std::rc::Rc;

#[cfg(test)]
pub(super) mod coverage;
mod culture;
mod dates;

pub(super) use culture::culture_by_lcid;
pub(super) use culture::culture_info;
pub(super) use culture::known_lcid;
pub(super) use culture::short_date;
pub(super) use dates::construct;
pub(in crate::members) use dates::constructor_error;
pub(super) fn cast(
    frame: &mut Frame<'_>,
    ty: &str,
    value: &Value,
    span: Span,
) -> Result<Value, Error> {
    let name = if ty == "datetime" {
        "DateTime"
    } else {
        "TimeSpan"
    };
    if value == &Value::Null {
        return Err(Error::Invocation {
            span,
            id: "nullToObjectInvalidCast",
            message: format!(r#"Cannot convert null to type "System.{name}"."#),
        });
    }
    let text = data::scalar_string(value).unwrap_or_default();
    let error = |id, reason: String| Error::Invocation {
        span,
        id,
        message: format!(
            r#"Cannot convert value "{text}" to type "System.{name}". Error: "{reason}""#
        ),
    };
    const PARSE: &str = "InvalidCastParseTargetInvocationWithFormatProvider";
    if ty == "timespan" {
        return dates::time_span(value).map(Value::TimeSpan).ok_or_else(|| {
            error(
                PARSE,
                format!("String '{text}' was not recognized as a valid TimeSpan."),
            )
        });
    }
    match value {
        Value::DateTime(_) => Ok(value.clone()),
        Value::String(_) | Value::Utf16(_) => {
            let failure = |_, reason| error(PARSE, reason);
            scalars::invoke(
                frame,
                value,
                Op::ToDateTime,
                &[Value::Culture("".into())],
                span,
                &failure,
                false,
            )?
            .ok_or(Error::Unsupported(span))
        }
        _ => construct("datetime", "new", std::slice::from_ref(value)).ok_or_else(|| {
            let detail = concat!(
                "Ticks must be between DateTime.MinValue.Ticks and DateTime.MaxValue.Ticks. ",
                "(Parameter 'ticks')"
            );
            error("InvalidCastConstructorException", detail.into())
        }),
    }
}

const SECOND: i64 = 10_000_000;
const DAY: i64 = 86_400 * SECOND;
const FILE_EPOCH: i64 = 504_911_232_000_000_000;

struct Call<'a> {
    method: Op,
    args: &'a [Value],
    span: Span,
    exception: &'a dyn Fn(&'static str, String) -> Error,
    bound: bool,
}

impl Call<'_> {
    fn missing(&self) -> Error {
        Error::Invocation {
            span: self.span,
            id: "MethodCountCouldNotFindBest",
            message: invoke::count_error(self.method.name(), self.args.len()),
        }
    }
    fn conversion(&self, value: &Value, ty: &str, param: &str) -> Error {
        invoke::conversion_error(
            value,
            ty,
            self.method.name(),
            if self.bound { "0" } else { param },
            self.span,
        )
    }
    fn invalid(&self, param: &str, text: &str, ty: &str, reason: &str) -> Error {
        let parameter = if self.bound { "0" } else { param };
        Error::Invocation {
            span: self.span,
            id: "MethodArgumentConversionInvalidCastArgument",
            message: format!(
                r#"Cannot convert argument "{parameter}", with value: "{text}", for "{}" to type "System.{ty}": "{reason}""#,
                self.method
            ),
        }
    }
    fn fail(&self, id: &'static str, detail: &str) -> Error {
        (self.exception)(id, detail.to_owned())
    }
}

pub(super) fn invoke(
    frame: &mut Frame<'_>,
    receiver: &Value,
    method: Op,
    args: &[Value],
    span: Span,
    exception: &dyn Fn(&'static str, String) -> Error,
    bound: bool,
) -> Result<Output, Error> {
    let call = Call {
        method,
        args,
        span,
        exception,
        bound,
    };
    if let Some(key) = Property::getter(method) {
        return property(frame, receiver, key, span)?
            .map(Some)
            .ok_or_else(|| call.missing());
    }
    let mut format_date = |ticks, format| {
        let date = DateTime::new(ticks, DateTimeKind::Unspecified).ok_or_else(|| call.missing())?;
        call.format(frame, date, format, &Value::Null).map(Some)
    };
    match receiver {
        Value::DateTime(date) => call.date(frame, *date),
        Value::Culture(c) => call.culture(frame, c),
        // Parameterless .ToString() uses the current culture. A PowerShell
        // string cast goes through secondary_text and remains invariant.
        Value::DateOnly(day) if method == Op::ToString => format_date(i64::from(*day) * DAY, "d"),
        Value::TimeOnly(ticks) if method == Op::ToString => format_date(*ticks, "t"),
        _ if method == Op::ToString => secondary_text(receiver)
            .map(string)
            .map(Some)
            .ok_or_else(|| call.missing()),
        _ => Err(call.missing()),
    }
}

pub(super) fn property(
    frame: &mut Frame<'_>,
    receiver: &Value,
    key: Property,
    span: Span,
) -> Result<Output, Error> {
    Ok(match receiver {
        Value::DateTime(d) => dates::field(*d, key),
        Value::Culture(c) => culture::field(frame, c, key, span)?,
        Value::CultureComponent(c) => culture::component_field(c, key),
        Value::TimeSpan(t) => dates::span_field(*t, key),
        Value::DateOnly(n) if key == Property::DayNumber => Some(Value::Int32(*n)),
        Value::DateOnly(n)
            if matches!(
                key,
                Property::Year
                    | Property::Month
                    | Property::Day
                    | Property::DayOfWeek
                    | Property::DayOfYear
            ) =>
        {
            DateTime::new(i64::from(*n) * DAY, DateTimeKind::Unspecified)
                .and_then(|d| dates::field(d, key))
        }
        Value::TimeOnly(n)
            if matches!(
                key,
                Property::Hour
                    | Property::Minute
                    | Property::Second
                    | Property::Millisecond
                    | Property::Microsecond
                    | Property::Nanosecond
                    | Property::Ticks
            ) =>
        {
            DateTime::new(*n, DateTimeKind::Unspecified).and_then(|d| dates::field(d, key))
        }
        _ => None,
    })
}

pub(crate) fn secondary_text(value: &Value) -> Option<String> {
    Some(match value {
        Value::TimeSpan(t) => {
            let raw = t.unsigned_abs();
            let sec = raw / SECOND as u64;
            let days = sec / 86400;
            let f = raw % SECOND as u64;
            let sign = if *t < 0 { "-" } else { "" };
            let day = if days == 0 {
                String::new()
            } else {
                format!("{days}.")
            };
            let frac = if f == 0 {
                String::new()
            } else {
                format!(".{f:07}")
            };
            format!(
                "{sign}{day}{:02}:{:02}:{:02}{frac}",
                sec / 3600 % 24,
                sec / 60 % 60,
                sec % 60
            )
        }
        Value::DateOnly(n) => {
            let (y, m, d) = Culture::lookup("", 'N')?
                .calendar
                .components(i64::from(*n))?;
            format!("{m:02}/{d:02}/{y:04}")
        }
        Value::TimeOnly(t) => format!("{:02}:{:02}", t / SECOND / 3600, t / SECOND / 60 % 60),
        Value::CultureComponent(c) => match c.type_name {
            "CompareInfo" => format!("CompareInfo - {}", c.name),
            "TextInfo" => format!("TextInfo - {}", c.name),
            ty => format!("System.Globalization.{ty}"),
        },
        _ => return None,
    })
}
