use super::*;
use crate::data::Argument as _;
use crate::members::catalog::Operation as Op;
mod construct;
mod formats;
pub(in crate::members) use construct::construct;
pub(in crate::members) use construct::constructor_error;
pub(in crate::members) use construct::time_span;
const HOUR: i64 = 3600 * SECOND;
const MINUTE: i64 = 60 * SECOND;
const MILLI: i64 = 10_000;
const MICRO: i64 = 10;

fn parts(d: DateTime) -> (i64, usize, i64) {
    Culture::lookup("", 'N')
        .expect("invariant profile")
        .calendar
        .components(d.ticks() / DAY)
        .expect("validated Gregorian ticks")
}

pub(super) fn field(d: DateTime, key: Property) -> Option<Value> {
    let ticks = d.ticks();
    let days = ticks / DAY;
    Some(match key {
        Property::Ticks => Value::Int64(ticks),
        Property::Kind => Value::from(d.kind()),
        Property::Date => Value::DateTime(d.with_ticks(days * DAY)?),
        Property::TimeOfDay => Value::TimeSpan(ticks % DAY),
        Property::DayOfWeek => Value::from(
            pwsh_runtime::enums::DayOfWeek::try_from(((days + 1) % 7) as i32)
                .expect("weekday modulo seven"),
        ),
        Property::DayOfYear => Value::Int32(
            (1 + days
                - Culture::lookup("", 'N')?
                    .calendar
                    .day_number(parts(d).0, 1, 1)?) as i32,
        ),
        Property::Year => Value::Int32(parts(d).0 as i32),
        Property::Month => Value::Int32(parts(d).1 as i32),
        Property::Day => Value::Int32(parts(d).2 as i32),
        Property::Hour => Value::Int32((ticks / HOUR % 24) as i32),
        Property::Minute => Value::Int32((ticks / MINUTE % 60) as i32),
        Property::Second => Value::Int32((ticks / SECOND % 60) as i32),
        Property::Millisecond => Value::Int32((ticks / MILLI % 1000) as i32),
        Property::Microsecond => Value::Int32((ticks / MICRO % 1000) as i32),
        Property::Nanosecond => Value::Int32((ticks % MICRO * 100) as i32),
        _ => return None,
    })
}

pub(super) fn span_field(ticks: i64, key: Property) -> Option<Value> {
    let ratio = |n: i64| Value::Double(ticks as f64 / n as f64);
    Some(match key {
        Property::Ticks => Value::Int64(ticks),
        Property::Days => Value::Int32((ticks / DAY) as i32),
        Property::Hours => Value::Int32((ticks / HOUR % 24) as i32),
        Property::Minutes => Value::Int32((ticks / MINUTE % 60) as i32),
        Property::Seconds => Value::Int32((ticks / SECOND % 60) as i32),
        Property::Milliseconds => Value::Int32((ticks / MILLI % 1000) as i32),
        Property::Microseconds => Value::Int32((ticks / MICRO % 1000) as i32),
        Property::Nanoseconds => Value::Int32((ticks % MICRO * 100) as i32),
        Property::TotalDays => ratio(DAY),
        Property::TotalHours => ratio(HOUR),
        Property::TotalMinutes => ratio(MINUTE),
        Property::TotalSeconds => ratio(SECOND),
        Property::TotalMilliseconds => ratio(MILLI),
        Property::TotalMicroseconds => ratio(MICRO),
        Property::TotalNanoseconds => Value::Double(ticks as f64 * 100.0),
        _ => return None,
    })
}

impl Call<'_> {
    fn range(&self, parameter: &str) -> Error {
        let detail = format!(
            "The added or subtracted value results in an un-representable DateTime. (Parameter '{parameter}')"
        );
        self.fail("ArgumentOutOfRangeException", &detail)
    }
    fn add_months(&self, d: DateTime, n: &Value) -> Result<DateTime, Error> {
        let years = self.method == crate::members::catalog::Operation::AddYears;
        let param = if years { "value" } else { "months" };
        let n = n
            .integer_as::<i32>()
            .ok_or_else(|| self.conversion(n, "Int32", param))?;
        let limit = if years { 10000 } else { 120000 };
        if !(-limit..=limit).contains(&n) {
            let label = if years { "Years" } else { "Months" };
            return Err(self.fail(
                "ArgumentOutOfRangeException",
                &format!("{label} value must be between +/-{limit}. (Parameter '{param}')"),
            ));
        }
        let (y, m, day) = parts(d);
        let ordinal = (y - 1) * 12 + m as i64 - 1 + i64::from(if years { 12 * n } else { n });
        if !(0..120000).contains(&ordinal) {
            return Err(self.range(param));
        }
        let calendar = Culture::lookup("", 'N')
            .expect("invariant profile")
            .calendar;
        // A shorter target month uses its final day.
        let days = (1..=day)
            .rev()
            .find_map(|day| calendar.day_number(ordinal / 12 + 1, (ordinal % 12 + 1) as usize, day))
            .ok_or_else(|| self.range(param))?;
        d.with_ticks(days * DAY + d.ticks() % DAY)
            .ok_or_else(|| self.range(param))
    }
    fn offset(&self, n: &Value) -> Result<i64, Error> {
        let unit = match self.method {
            Op::Add => return time_span(n).ok_or_else(|| {
                let s = data::scalar_string(n).unwrap_or_default();
                let reason = if n == &Value::Null {
                    r#"Cannot convert null to type "System.TimeSpan"."#.to_owned()
                } else {
                    let error = if matches!(n, Value::Boolean(_)) {
                        "Invalid cast from 'System.Boolean' to 'System.TimeSpan'.".to_owned()
                    } else {
                        format!("String '{s}' was not recognized as a valid TimeSpan.")
                    };
                    format!(
                        r#"Cannot convert value "{s}" to type "System.TimeSpan". Error: "{error}""#
                    )
                };
                self.invalid("value", &s, "TimeSpan", &reason)
            }),
            Op::AddTicks => {
                return n
                    .integer_as::<i64>()
                    .ok_or_else(|| self.conversion(n, "Int64", "value"));
            }
            Op::AddDays => DAY,
            Op::AddHours => HOUR,
            Op::AddMinutes => MINUTE,
            Op::AddSeconds => SECOND,
            Op::AddMilliseconds => MILLI,
            Op::AddMicroseconds => MICRO,
            _ => return Err(self.missing()),
        };
        let value = data::real(n).ok_or_else(|| self.conversion(n, "Double", "value"))?;
        if value.abs() > (DateTime::MAX_TICKS / unit) as f64 {
            return Err(self.fail(
                "ArgumentOutOfRangeException",
                "Value to add was out of range. (Parameter 'value')",
            ));
        }
        // CLR multiplies whole units as integers, truncating only the fraction.
        Ok((value.trunc() as i64) * unit + (value.fract() * unit as f64) as i64)
    }
    fn non_ref(&self, i: usize) -> Error {
        Error::Invocation {
            span: self.span,
            id: "NonRefArgumentToRefParameterMsg",
            message: format!(
                "Argument: '{}' should be a System.Management.Automation.PSReference. Use [ref].",
                i + 1
            ),
        }
    }
    fn deconstruct(&self, frame: &mut Frame<'_>, d: DateTime) -> Result<Output, Error> {
        let (year, month, day) = parts(d);
        let values = match self.args.len() {
            2 => vec![
                Value::DateOnly((d.ticks() / DAY) as i32),
                Value::TimeOnly(d.ticks() % DAY),
            ],
            3 => vec![
                Value::Int32(year as i32),
                Value::Int32(month as i32),
                Value::Int32(day as i32),
            ],
            _ => return Err(self.missing()),
        };
        // A direct call validates every ref slot before converting the
        // values. A bound method converts its argument list left to right.
        let mut missing_ref = None;
        for (i, (arg, output)) in self.args.iter().zip(&values).enumerate() {
            let input = match arg {
                Value::Object(h) if let Ok(input) = frame.reference_value(*h) => input,
                _ => {
                    missing_ref.get_or_insert(i);
                    arg
                }
            };
            if matches!(input, Value::Object(_))
                || matches!(
                    (input, output),
                    (Value::Null, Value::DateOnly(_) | Value::TimeOnly(_))
                        | (Value::DateOnly(_) | Value::TimeOnly(_), Value::Int32(_))
                )
            {
                return Err(self.missing());
            }
        }
        if !self.bound
            && let Some(i) = missing_ref
        {
            return Err(self.non_ref(i));
        }
        let mut handles = Vec::with_capacity(values.len());
        for (i, (arg, value)) in self.args.iter().zip(&values).enumerate() {
            let (h, r) = match arg {
                Value::Object(h) if let Ok(input) = frame.reference_value(*h) => (*h, input),
                _ => return Err(self.non_ref(i)),
            };
            let input = r.clone();
            if values.len() == 2 && input == Value::Null {
                return Err(self.missing());
            }
            let (ty, valid) = match value {
                Value::DateOnly(_) => (
                    "DateOnly",
                    matches!(input, Value::DateOnly(_))
                        || (matches!(input, Value::String(_))
                            && types::cast(frame, "datetime", &input, self.span)
                                .is_some_and(|v| v.is_ok())),
                ),
                Value::TimeOnly(_) => (
                    "TimeOnly",
                    matches!(input, Value::TimeOnly(_))
                        || (!matches!(&input,Value::String(s) if !s.contains(':'))
                            && time_span(&input).is_some_and(|t| (0..DAY).contains(&t))),
                ),
                _ => ("Int32", input.integer_as::<i32>().is_some()),
            };
            if !valid {
                let text = data::scalar_string(&input).unwrap_or_default();
                let reason = match (ty,&input) {
                    ("Int32",Value::DateTime(_)) => "Invalid cast from 'DateTime' to 'Int32'.".to_owned(),
                    ("Int32",_) if data::integer(&input).is_some() => "Value was either too large or too small for an Int32.".to_owned(),
                    ("Int32",_) => format!("The input string '{text}' was not in a correct format."),
                    (_, Value::Char(_) | Value::Boolean(_) | Value::DateTime(_)) => {
                        let source=type_name(frame,&input,self.span)?;
                        format!("Invalid cast from '{source}' to 'System.{ty}'.")
                    }
                    ("TimeOnly",Value::Int16(_) | Value::Int32(_) | Value::Int64(_) | Value::UInt32(_)) => "Ticks must be between 0 and and TimeOnly.MaxValue.Ticks. (Parameter 'ticks')".to_owned(),
                    _=>format!("String '{text}' was not recognized as a valid {ty}.")
                };
                let detail = format!(
                    r#"Cannot convert value "{text}" to type "System.{ty}". Error: "{reason}""#
                );
                if self.bound {
                    let source = display_type(&type_name(frame, arg, self.span)?);
                    return Err(Error::Invocation {
                        span: self.span,
                        id: "MethodArgumentConversionInvalidCastArgument",
                        message: format!(
                            r#"Cannot convert argument "{i}", with value: "{source}", for "Deconstruct" to type "System.{ty}": "{detail}""#
                        ),
                    });
                }
                return Err(self.fail("PSInvalidCastException", &detail));
            }
            handles.push(h)
        }
        for (h, v) in handles.into_iter().zip(values) {
            frame
                .set_reference(h, v)
                .map_err(|_| Error::Unsupported(self.span))?;
        }
        Ok(None)
    }
    pub(super) fn date(&self, frame: &mut Frame<'_>, d: DateTime) -> Result<Output, Error> {
        let ticks = d.ticks();
        let zone = frame.time_zone();
        let result = match (self.method, self.args) {
            (Op::Deconstruct, _) => return self.deconstruct(frame, d),
            (Op::CompareTo, [Value::Null]) => Value::Int32(1),
            (Op::CompareTo, [Value::DateTime(other)]) => {
                Value::Int32(ticks.cmp(&other.ticks()) as i32)
            }
            (Op::CompareTo, [_]) => {
                return Err(self.fail("ArgumentException", "Object must be of type DateTime."));
            }
            (Op::AddYears | Op::AddMonths, [v]) => Value::DateTime(self.add_months(d, v)?),
            (
                Op::Add
                | Op::AddDays
                | Op::AddHours
                | Op::AddMicroseconds
                | Op::AddMilliseconds
                | Op::AddMinutes
                | Op::AddSeconds
                | Op::AddTicks,
                [v],
            ) => {
                let new = ticks
                    .checked_add(self.offset(v)?)
                    .and_then(|t| d.with_ticks(t))
                    .ok_or_else(|| self.range("value"))?;
                Value::DateTime(new)
            }
            (Op::Subtract, [Value::DateTime(other)]) => Value::TimeSpan(ticks - other.ticks()),
            (Op::Subtract, [Value::TimeSpan(t)]) => Value::DateTime(
                ticks
                    .checked_sub(*t)
                    .and_then(|t| d.with_ticks(t))
                    .ok_or_else(|| self.range("value"))?,
            ),
            (Op::Subtract, [Value::Null]) => return Err(self.missing()),
            (Op::Subtract, [_]) => {
                return Err(Error::Invocation {
                    span: self.span,
                    id: "MethodCountCouldNotFindBest",
                    message: format!(
                        r#"Multiple ambiguous overloads found for "{}" and the argument count: "1"."#,
                        self.method,
                    ),
                });
            }
            (Op::GetDateTimeFormats, _) => return self.formats(frame, d),
            (
                Op::ToLongDateString
                | Op::ToShortDateString
                | Op::ToLongTimeString
                | Op::ToShortTimeString,
                [],
            ) => {
                let format = match self.method {
                    Op::ToLongDateString => "D",
                    Op::ToShortDateString => "d",
                    Op::ToLongTimeString => "T",
                    _ => "t",
                };
                self.format(frame, d, format, &Value::Null)?
            }
            (Op::ToLocalTime, []) => Value::DateTime(zone.to_local(d)),
            (Op::ToUniversalTime, []) => Value::DateTime(zone.to_utc(d)),
            (Op::IsDaylightSavingTime, []) => {
                // CLR queries the wall clock independent of the ambiguity
                // flag retained for ToUniversalTime on the earlier hour.
                let local =
                    DateTime::new(ticks, DateTimeKind::Unspecified).expect("validated ticks");
                Value::Boolean(d.kind() != DateTimeKind::Utc && zone.at_local(local).is_daylight())
            }
            (Op::ToBinary, []) => {
                let raw = if d.kind() == DateTimeKind::Local {
                    (ticks - zone.at_local(d).ticks()).rem_euclid(1i64 << 62) | i64::MIN
                } else {
                    d.date_data() as i64
                };
                Value::Int64(raw)
            }
            (Op::ToFileTime | Op::ToFileTimeUtc, []) => {
                let utc = if self.method == Op::ToFileTime || d.kind() == DateTimeKind::Local {
                    zone.to_utc(d).ticks()
                } else {
                    ticks
                };
                let file = utc - FILE_EPOCH;
                if file < 0 {
                    return Err(
                        self.fail("ArgumentOutOfRangeException", "Not a valid Win32 FileTime.")
                    );
                }
                Value::Int64(file)
            }
            (Op::ToOADate, []) => Value::Double(
                oa_date(ticks)
                    .ok_or_else(|| self.fail("OverflowException", "Not a legal OleAut date."))?,
            ),
            _ => {
                return scalars::invoke(
                    frame,
                    &Value::DateTime(d),
                    self.method,
                    self.args,
                    self.span,
                    self.exception,
                    self.bound,
                );
            }
        };
        Ok(Some(result))
    }
}

fn oa_date(mut ticks: i64) -> Option<f64> {
    const ORIGIN: i64 = 693_593 * DAY; // 1899-12-30
    const MS_PER_DAY: i64 = DAY / MILLI;
    if ticks < DAY {
        ticks += ORIGIN
    }
    if ticks < 36_159 * DAY {
        return None;
    } // 0100-01-01
    let mut ms = (ticks - ORIGIN) / MILLI;
    // Before the epoch OLE uses a negative whole day plus a negative
    // fraction equal in magnitude to the positive wall-clock time.
    if ms < 0 && ms % MS_PER_DAY != 0 {
        ms -= 2 * (ms % MS_PER_DAY + MS_PER_DAY)
    }
    Some(ms as f64 / MS_PER_DAY as f64)
}
