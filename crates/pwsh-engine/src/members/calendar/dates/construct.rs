use super::*;

pub(in crate::members) fn time_span(value: &Value) -> Option<i64> {
    match value {
        Value::TimeSpan(t) => Some(*t),
        Value::String(s) => parse_duration(s.trim()),
        // Values implicitly convertible to Int64 bind the ticks constructor.
        // Other numeric types go through TimeSpan.Parse on invariant text.
        Value::Double(_) | Value::Single(_) | Value::Decimal(_) | Value::UInt64(_) => {
            parse_duration(&data::scalar_string(value)?)
        }
        Value::Null | Value::AutomationNull | Value::Boolean(_) => None,
        v => v.integer_as::<i64>(),
    }
}

fn parse_duration(s: &str) -> Option<i64> {
    let neg = s.starts_with('-');
    let s = s.strip_prefix('-').unwrap_or(s);
    let mut fields = s.split(':');
    let number = |s: &str| {
        s.bytes()
            .all(|b| b.is_ascii_digit())
            .then(|| s.parse::<u64>().ok())
            .flatten()
    };
    let first = fields.next()?;
    let Some(second) = fields.next() else {
        return duration(neg, number(first)?, 0, 0, "0");
    };
    let third = fields.next();
    if let Some(fourth) = fields.next() {
        if fields.next().is_some() {
            return None;
        }
        return duration(
            neg,
            number(first)?,
            number(second)?,
            number(third?)?,
            fourth,
        );
    }
    let (days, hours) = first.split_once('.').unwrap_or(("0", first));
    let result = duration(
        neg,
        number(days)?,
        number(hours)?,
        number(second)?,
        third.unwrap_or("0"),
    );
    // The three-component form can also denote days:hours:minutes.
    result.or_else(|| duration(neg, number(first)?, number(second)?, number(third?)?, "0"))
}

fn duration(neg: bool, days: u64, h: u64, m: u64, seconds: &str) -> Option<i64> {
    let (s, f) = match seconds.split_once('.') {
        Some((_, "")) => return None,
        Some(("", f)) => ("0", f),
        Some(pair) => pair,
        None => (seconds, ""),
    };
    if !s.bytes().chain(f.bytes()).all(|b| b.is_ascii_digit()) {
        return None;
    }
    let sec = s.parse::<u64>().ok()?;
    if h >= 24 || m >= 60 || sec >= 60 {
        return None;
    }
    // TimeSpan.Parse applies its 7-digit precision check only if the
    // fraction has no leading zeroes. Its numeric tokenizer always
    // limits the unscaled fraction to 28 bits. Round to 100 ns ticks.
    if f.len() > 7 && (!f.starts_with('0') || f.parse::<u32>().ok()? >= 1 << 28) {
        return None;
    }
    let mut frac = 0;
    for digit in f.bytes().chain(std::iter::repeat(b'0')).take(7) {
        frac = frac * 10 + u64::from(digit - b'0');
    }
    frac += u64::from(f.as_bytes().get(7).is_some_and(|&b| b >= b'5'));
    let total = days
        .checked_mul(DAY as u64)?
        .checked_add((h * 3600 + m * 60 + sec) * SECOND as u64 + frac)?;
    let signed = i128::from(total) * if neg { -1 } else { 1 };
    i64::try_from(signed).ok()
}
fn as_i64(v: &Value) -> Option<i64> {
    v.integer_as::<i64>()
}
fn clock(args: &[Value]) -> Option<i64> {
    let (h, m, s, ms, us) = match args {
        [h, m] => (as_i64(h)?, as_i64(m)?, 0, 0, 0),
        [h, m, s, ..] if args.len() <= 5 => (
            as_i64(h)?,
            as_i64(m)?,
            as_i64(s)?,
            as_i64(args.get(3).unwrap_or(&Value::Null))?,
            as_i64(args.get(4).unwrap_or(&Value::Null))?,
        ),
        _ => return None,
    };
    if !(0..24).contains(&h)
        || !(0..60).contains(&m)
        || !(0..60).contains(&s)
        || !(0..1000).contains(&ms)
        || !(0..1000).contains(&us)
    {
        return None;
    }
    Some(h * HOUR + m * MINUTE + s * SECOND + ms * MILLI + us * MICRO)
}
fn kind(v: &Value) -> Option<DateTimeKind> {
    let index = match v {
        Value::Enum(pwsh_runtime::EnumValue::DateTimeKind(kind)) => return Some(*kind),
        Value::Null | Value::Boolean(_) | Value::Char(_) => return None,
        _ => {
            let text = data::scalar_string(v)?;
            let key = text.trim().to_ascii_lowercase();
            if let Ok(index) = key.parse::<i32>() {
                index
            } else {
                let mut matching = ["unspecified", "utc", "local"]
                    .into_iter()
                    .enumerate()
                    .filter(|(_, variant)| variant.starts_with(&key));
                let (index, _) = matching.next()?;
                if matching.next().is_some() {
                    return None;
                }
                index as i32
            }
        }
    };
    DateTimeKind::try_from(index).ok()
}
pub(in crate::members) fn construct(ty: &str, key: &str, args: &[Value]) -> Option<Value> {
    let key = key.to_ascii_lowercase();
    if ty == "timespan" {
        let ticks = match (key.as_str(), args) {
            ("zero", []) => 0,
            ("minvalue", []) => i64::MIN,
            ("maxvalue", []) => i64::MAX,
            ("new", []) => 0,
            ("new" | "fromticks", [v]) => as_i64(v)?,
            ("new", [_, _, _]) => sum_duration(args, &[HOUR, MINUTE, SECOND])?,
            ("new", [_, _, _, _, ..]) => {
                sum_duration(args, &[DAY, HOUR, MINUTE, SECOND, MILLI, MICRO])?
            }
            (from, [v]) => {
                let unit = match from {
                    "fromdays" => DAY,
                    "fromhours" => HOUR,
                    "fromminutes" => MINUTE,
                    "fromseconds" => SECOND,
                    "frommilliseconds" => MILLI,
                    "frommicroseconds" => MICRO,
                    _ => return None,
                };
                let n = data::real(v)? * unit as f64;
                if !n.is_finite() || n < i64::MIN as f64 || n > i64::MAX as f64 {
                    return None;
                }
                n as i64
            }
            _ => return None,
        };
        return Some(Value::TimeSpan(ticks));
    }
    let mut calendar = Culture::calendar_by_name("GregorianCalendar")?;
    let mut kind_value = DateTimeKind::Unspecified;
    let mut args = args;
    if ty == "datetime"
        && let [rest @ .., last] = args
        && (args.len() == 2
            || matches!(args, [Value::DateOnly(_), Value::TimeOnly(_), _])
            || args.len() >= 9
            || (args.len() >= 7
                && matches!(last, Value::Enum(pwsh_runtime::EnumValue::DateTimeKind(_)))))
        && let Some(k) = kind(last)
    {
        kind_value = k;
        args = rest;
    }
    if let [rest @ .., Value::CultureComponent(c)] = args
        && c.type_name.ends_with("Calendar")
    {
        calendar = Culture::calendar_by_name(c.type_name)?;
        args = rest;
    }
    let ticks = match (key.as_str(), args) {
        ("minvalue" | "new", []) => 0,
        ("maxvalue", []) => {
            if ty == "timeonly" {
                DAY - 1
            } else {
                DateTime::MAX_TICKS
            }
        }
        ("unixepoch", []) if ty == "datetime" => {
            kind_value = DateTimeKind::Utc;
            621355968000000000
        }
        ("new", [v]) if ty != "dateonly" => as_i64(v)?,
        ("new", [Value::DateOnly(d), Value::TimeOnly(t)]) if ty == "datetime" => {
            i64::from(*d).checked_mul(DAY)?.checked_add(*t)?
        }
        ("new", args) if ty == "timeonly" => clock(args)?,
        ("new", [y, m, d, rest @ ..])
            if rest.is_empty() || (ty == "datetime" && rest.len() >= 3) =>
        {
            let days =
                calendar.day_number(as_i64(y)?, usize::try_from(as_i64(m)?).ok()?, as_i64(d)?)?;
            days * DAY + if rest.is_empty() { 0 } else { clock(rest)? }
        }
        _ => return None,
    };
    match ty {
        "datetime" => DateTime::new(ticks, kind_value).map(Value::DateTime),
        "timeonly" if (0..DAY).contains(&ticks) => Some(Value::TimeOnly(ticks)),
        "dateonly" => Some(Value::DateOnly((ticks / DAY) as i32)),
        _ => None,
    }
}
fn sum_duration(args: &[Value], units: &[i64]) -> Option<i64> {
    if args.len() > units.len() {
        return None;
    }
    let ticks = args.iter().zip(units).try_fold(0i128, |acc, (v, unit)| {
        Some(acc + i128::from(as_i64(v)?) * i128::from(*unit))
    })?;
    i64::try_from(ticks).ok()
}

pub(in crate::members) fn constructor_error(args: &[Value], span: Span) -> Error {
    let count = args.len();
    let fail = |detail: &str| Error::Invocation {
        span,
        id: "ArgumentOutOfRangeException",
        message: invoke::call_error(".ctor", count, detail),
    };
    let parameters = if count <= 2 {
        &["ticks"][..]
    } else {
        &[
            "year",
            "month",
            "day",
            "hour",
            "minute",
            "second",
            "millisecond",
            "microsecond",
        ][..]
    };
    let kind_arg = match args {
        [ticks, v] if as_i64(ticks).is_some() => Some(v),
        [Value::DateOnly(_), Value::TimeOnly(_), v] => Some(v),
        _ => None,
    };
    if let Some(v) = kind_arg.filter(|v| kind(v).is_none()) {
        if v == &Value::Null {
            return Error::Invocation {
                span,
                id: "MethodCountCouldNotFindBest",
                message: invoke::count_error("new", count),
            };
        }
        let text = data::scalar_string(v).unwrap_or_default();
        let reason = if matches!(v, Value::Boolean(_) | Value::Char(_)) {
            let ty = v.scalar_type().expect("Boolean and Char are scalar types");
            format!(
                r#"Cannot convert value "{text}" to type "System.DateTimeKind". Error: "Invalid cast from 'System.{ty}' to 'System.DateTimeKind'.""#
            )
        } else if text.trim().eq_ignore_ascii_case("u") {
            format!(
                r#"Cannot convert value "{text}" to type "System.DateTimeKind". Error: "The identifier name {text} cannot be processed because it is either too similar or identical to the following enumerator names: Unspecified, Utc. Use a more specific identifier name.""#
            )
        } else if text.trim().parse::<i32>().is_ok() {
            format!(
                r#"Cannot convert value "{text}" to type "System.DateTimeKind" due to enumeration values that are not valid. Specify one of the following enumeration values and try again. The possible enumeration values are "Unspecified,Utc,Local"."#
            )
        } else {
            format!(
                r#"Cannot convert value "{text}" to type "System.DateTimeKind". Error: "Unable to match the identifier name {text} to a valid enumerator name. Specify one of the following enumerator names and try again:
Unspecified, Utc, Local""#
            )
        };
        return Error::Invocation {
            span,
            id: "MethodArgumentConversionInvalidCastArgument",
            message: format!(
                r#"Cannot convert argument "kind", with value: "{text}", for ".ctor" to type "System.DateTimeKind": "{reason}""#
            ),
        };
    }
    if matches!(count,1..=4|6..=10) {
        for (i, (v, param)) in args.iter().zip(parameters).enumerate() {
            if matches!(
                v,
                Value::CultureComponent(_)
                    | Value::DateOnly(_)
                    | Value::TimeOnly(_)
                    | Value::Enum(pwsh_runtime::EnumValue::DateTimeKind(_))
            ) {
                continue;
            }
            let Some(n) = as_i64(v) else {
                return invoke::conversion_error(
                    v,
                    if count <= 2 { "Int64" } else { "Int32" },
                    ".ctor",
                    param,
                    span,
                );
            };
            if i >= 6 && !(0..=999).contains(&n) {
                return fail(&format!(
                    "Valid values are between 0 and 999, inclusive. (Parameter '{param}')"
                ));
            }
            if (3..6).contains(&i) && !(0..if i == 3 { 24 } else { 60 }).contains(&n) {
                return fail(
                    "Hour, Minute, and Second parameters describe an un-representable DateTime.",
                );
            }
        }
        if count <= 2 {
            return fail(
                "Ticks must be between DateTime.MinValue.Ticks and DateTime.MaxValue.Ticks. (Parameter 'ticks')",
            );
        }
        if args
            .iter()
            .any(|v| matches!(v,Value::CultureComponent(c) if c.type_name.ends_with("Calendar")))
        {
            return fail("Year, Month, and Day parameters describe an un-representable DateTime.");
        }
        if let [y, m, d, ..] = args
            && let (Some(y), Some(m), Some(d)) = (as_i64(y), as_i64(m), as_i64(d))
            && Culture::lookup("", 'N')
                .and_then(|c| c.calendar.day_number(y, m as usize, d))
                .is_none()
        {
            return fail("Year, Month, and Day parameters describe an un-representable DateTime.");
        }
    }
    Error::Invocation {
        span,
        id: "MethodCountCouldNotFindBest",
        message: invoke::count_error(".ctor", count),
    }
}
