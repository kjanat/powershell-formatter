use super::format::Culture;
use super::*;

fn overflow(call: &Call<'_>, name: &str) -> Error {
    let ty = match name {
        "Byte" => "an unsigned byte".to_owned(),
        "SByte" => "a signed byte".to_owned(),
        "Char" => "a character".to_owned(),
        "Int16" | "Int32" | "Int64" => format!("an {name}"),
        _ => format!("a {name}"),
    };
    (call.exception)(
        "OverflowException",
        format!("Value was either too large or too small for {ty}."),
    )
}

fn wrong_type(
    frame: &Frame<'_>,
    value: &Value,
    call: &Call<'_>,
    target: &str,
    index: usize,
    name: &str,
) -> Error {
    let ty = type_name(frame, value, call.span).unwrap_or_else(|_| "System.Object".into());
    let text = data::scalar_string(value).unwrap_or_else(|| ty.clone());
    call.invalid_argument(
        call.parameter(index, name),
        &text,
        target,
        &format!(r#"Cannot convert the "{text}" value of type "{ty}" to type "System.{target}"."#),
    )
}

pub(super) fn convert(
    frame: &mut Frame<'_>,
    receiver: &Value,
    args: &[Value],
    call: &Call<'_>,
) -> Result<Value, Error> {
    let target;
    let (to, provider) = match (call.method, args) {
        ("ToType", [Value::Null, _]) => {
            return Err((call.exception)(
                "ArgumentNullException",
                "Value cannot be null. (Parameter 'targetType')".into(),
            ));
        }
        ("ToType", [ty, provider]) => {
            let invalid = || wrong_type(frame, ty, call, "Type", 0, "conversionType");
            target = match ty {
                Value::Type(t) => t.to_string(),
                Value::String(t)
                    if matches!(identifier(t).as_str(), "DATETIME" | "SYSTEM.DATETIME") =>
                {
                    "System.DateTime".to_owned()
                }
                Value::String(t) => format!("System.{}", data::type_name(t).ok_or_else(invalid)?),
                _ => return Err(invalid()),
            };
            (target.strip_prefix("System.").unwrap_or(&target), provider)
        }
        (_, [provider]) => (&call.method[2..], provider),
        _ => return Err(call.count_error(args.len())),
    };
    let culture = Culture::provider(provider).ok_or_else(|| {
        wrong_type(
            frame,
            provider,
            call,
            "IFormatProvider",
            args.len() - 1,
            "provider",
        )
    })?;
    let from = receiver.scalar_type().unwrap_or("Enum");
    if to == "Object"
        || from == to
        || (member(receiver).is_some()
            && matches!(to, "Management.Automation.PSMemberTypes" | "Enum"))
    {
        return Ok(receiver.clone());
    }
    if to == "String" {
        return format::to_string(frame, receiver, std::slice::from_ref(provider), call);
    }
    if !matches!(
        to,
        "Boolean"
            | "Char"
            | "Byte"
            | "SByte"
            | "Int16"
            | "UInt16"
            | "Int32"
            | "UInt32"
            | "Int64"
            | "UInt64"
            | "Decimal"
            | "Single"
            | "Double"
            | "DateTime"
    ) {
        let name = type_name(frame, receiver, call.span)?;
        let message = if to == "Enum" {
            format!("Unable to cast object of type '{name}' to type 'System.Enum'.")
        } else {
            format!("Invalid cast from '{name}' to 'System.{to}'.")
        };
        return Err((call.exception)("InvalidCastException", message));
    }
    if let Value::Utf16(units) = receiver {
        if to == "Char"
            && let [unit] = units.as_ref()
        {
            return Ok(Value::Char(*unit));
        }
        return parse_string(frame, &String::from_utf16_lossy(units), to, &culture, call);
    }
    if let Value::String(text) = receiver {
        return parse_string(frame, text, to, &culture, call);
    }
    if matches!(
        (from, to),
        (_, "DateTime")
            | ("Boolean" | "Single" | "Double" | "Decimal", "Char")
            | ("Char", "Boolean" | "Single" | "Double" | "Decimal")
    ) {
        return Err((call.exception)(
            "InvalidCastException",
            format!("Invalid cast from '{from}' to '{to}'."),
        ));
    }
    let source = match receiver {
        _ if let Some(bits) = member(receiver) => Value::Int32(bits),
        _ => receiver.clone(),
    };
    // Small integer conversions from floating point first round to Int32.
    if matches!(source, Value::Single(_) | Value::Double(_))
        && matches!(to, "Byte" | "SByte" | "Int16" | "UInt16")
        && data::integer(&source)
            .and_then(|n| i32::try_from(n).ok())
            .is_none()
    {
        return Err(overflow(call, "Int32"));
    }
    data::convert(frame, to, source, call.span).map_err(|_| overflow(call, to))
}

fn parse_string(
    frame: &mut Frame<'_>,
    original: &str,
    to: &str,
    culture: &Culture,
    call: &Call<'_>,
) -> Result<Value, Error> {
    let error = |msg| (call.exception)("FormatException", msg);
    let invalid = || {
        error(format!(
            "The input string '{original}' was not in a correct format."
        ))
    };
    let text = original.trim();
    match to {
        "Boolean" => {
            return match text.trim_matches('\0').trim().to_ascii_lowercase().as_str() {
                "true" => Ok(Value::Boolean(true)),
                "false" => Ok(Value::Boolean(false)),
                _ => Err(error(format!(
                    "String '{original}' was not recognized as a valid Boolean."
                ))),
            };
        }
        "Char" => {
            return data::convert(frame, "Char", string(original), call.span)
                .map_err(|_| error("String must be exactly one character long.".into()));
        }
        "DateTime" => {
            return date_ticks(text, culture).map(Value::DateTime).ok_or_else(|| {
                let message = if text.starts_with(char::is_alphabetic) {
                    format!("The string '{original}' was not recognized as a valid DateTime. There is an unknown word starting at index '0'.")
                } else {
                    format!("String '{original}' was not recognized as a valid DateTime.")
                };
                error(message)
            });
        }
        _ => {}
    }
    let signed = text
        .replace(culture.sign(true), "-")
        .replace(culture.sign(false), "+");
    let text = signed.as_str();
    if matches!(to, "Single" | "Double" | "Decimal") {
        let mut s = text.to_owned();
        if to != "Decimal" {
            let special = if text
                .trim_start_matches(['+', '-'])
                .eq_ignore_ascii_case(culture.nan())
            {
                Some(-f64::NAN)
            } else if original.trim().eq_ignore_ascii_case(culture.infinity(true)) {
                Some(f64::NEG_INFINITY)
            } else if text
                .trim_start_matches('+')
                .eq_ignore_ascii_case(culture.infinity(false))
            {
                Some(f64::INFINITY)
            } else {
                None
            };
            if let Some(n) = special {
                return Ok(if to == "Single" {
                    Value::Single(n as f32)
                } else {
                    Value::Double(n)
                });
            }
        } else if s.ends_with(['+', '-']) {
            let sign = s.pop().unwrap();
            s.insert(0, sign);
        }
        // NumberStyles.Number accepts grouping only before the decimal
        // separator. Floating-point styles also permit an exponent.
        if culture.group.is_whitespace() {
            s = s.replace(' ', &culture.group.to_string());
        }
        let boundary = s.find([culture.decimal, 'e', 'E']).unwrap_or(s.len());
        let (whole, rest) = s.split_at(boundary);
        if whole
            .trim_start_matches(['-', '+'])
            .starts_with(culture.group)
            || rest.contains(culture.group)
        {
            return Err(invalid());
        }
        let mut normalized = whole.replace(culture.group, "");
        if culture.decimal != '.' && (rest.contains('.') || normalized.contains('.')) {
            return Err(invalid());
        }
        normalized.push_str(&rest.replace(culture.decimal, "."));
        if !normalized
            .bytes()
            .all(|b| b.is_ascii_digit() || matches!(b, b'+' | b'-' | b'.' | b'e' | b'E'))
        {
            return Err(invalid());
        }
        return match to {
            "Single" => normalized.parse().map(Value::Single).map_err(|_| invalid()),
            "Double" => normalized.parse().map(Value::Double).map_err(|_| invalid()),
            _ => {
                if normalized.contains(['e', 'E']) || normalized.parse::<f64>().is_err() {
                    return Err(invalid());
                }
                data::convert(frame, to, string(normalized), call.span)
                    .map_err(|_| overflow(call, to))
            }
        };
    }
    // IConvertible parses base ten integers only, unlike PowerShell's cast
    // binder, which accepts literals, floating-point forms and unit suffixes.
    let digits = text.strip_prefix(['+', '-']).unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|c| c.is_ascii_digit()) {
        return Err(invalid());
    }
    let n = text.parse::<i128>().map_err(|_| overflow(call, to))?;
    let value = if let Ok(n) = i64::try_from(n) {
        Value::Int64(n)
    } else {
        Value::UInt64(u64::try_from(n).map_err(|_| overflow(call, to))?)
    };
    data::convert(frame, to, value, call.span).map_err(|_| overflow(call, to))
}

// DateTime stores 100 ns ticks since 0001-01-01. Normalize the offset before
// checking the representable year range (the oracle runs in UTC).
fn date_ticks(text: &str, culture: &Culture) -> Option<i64> {
    // A provider accepts localized month and weekday names as well as
    // invariant English. Literal connecting words come from its date pattern.
    let invariant = Culture::lookup("", 'N')?;
    let connector = |token: &str| {
        culture.date[1]
            .split('\'')
            .skip(1)
            .step_by(2)
            .any(|literal| literal.trim_end_matches('.') == token.trim_end_matches('.'))
    };
    let mut words = text.split_whitespace().filter(|w| !connector(w)).peekable();
    let leading = *words.peek()?;
    let weekday = culture
        .parse_weekday(leading)
        .or_else(|| invariant.parse_weekday(leading));
    if weekday.is_some() {
        words.next();
    }
    let first = words.next()?;
    let second = words.next().unwrap_or("");
    let month_num = |token: &str| {
        culture
            .parse_month(token)
            .or_else(|| invariant.parse_month(token))
    };
    let (y, month, d, time) = if let Some(month) = month_num(first).or_else(|| month_num(second)) {
        let a = if month_num(first).is_some() {
            second
        } else {
            first
        };
        let b = words.next()?;
        let (day, year) = if a.len() == 4 { (b, a) } else { (a, b) };
        (
            year,
            month,
            day.trim_end_matches([',', '.']),
            words.collect::<Vec<_>>().join(" "),
        )
    } else {
        let (date, time) = text.split_once(['T', 't', ' ']).unwrap_or((text, ""));
        let fields: Vec<_> = date.trim_end_matches('.').split(['-', '/', '.']).collect();
        let [a, b, c] = fields.as_slice() else {
            return None;
        };
        let (y, m, d) = if a.len() == 4 {
            (*a, *b, *c)
        } else if culture.month_first() {
            (*c, *a, *b)
        } else {
            (*c, *b, *a)
        };
        (y, m.parse().ok()?, d, time.to_owned())
    };
    let mut year: i64 = y.parse().ok()?;
    if y.len() <= 2 {
        year += if year < 50 { 2000 } else { 1900 }
    }
    let day: i64 = d.parse().ok()?;
    if !(1..=9999).contains(&year) || !(1..=12).contains(&month) {
        return None;
    }
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    let lengths = [
        31,
        if leap { 29 } else { 28 },
        31,
        30,
        31,
        30,
        31,
        31,
        30,
        31,
        30,
        31,
    ];
    if !(1..=lengths[month - 1]).contains(&day) {
        return None;
    }
    let prev = year - 1;
    let days = prev * 365 + prev / 4 - prev / 100
        + prev / 400
        + lengths[..month - 1].iter().sum::<i64>()
        + day
        - 1;
    if weekday.is_some_and(|w| w != ((days + 1) % 7) as usize) {
        return None;
    }
    let mut seconds = days * 86400;
    let mut fraction = 0;
    if !time.is_empty() {
        let mut time = time.trim().trim_end_matches(['Z', 'z']);
        if let Some(i) = time.find(['+', '-']) {
            let offset = &time[i + 1..];
            let (h, m) = offset
                .split_once(':')
                .or_else(|| offset.split_at_checked(2))?;
            let h: u8 = h.parse().ok()?;
            let m: u8 = m.parse().ok()?;
            if h > 14 || m >= 60 || (h == 14 && m != 0) {
                return None;
            }
            let sign = if time.as_bytes()[i] == b'+' { -1 } else { 1 };
            seconds += sign * (i64::from(h) * 3600 + i64::from(m) * 60);
            time = &time[..i];
        }
        let (clock, ampm) = time.split_once(' ').unwrap_or((time, ""));
        let (clock, sub) = clock.split_once('.').unwrap_or((clock, ""));
        if !sub.bytes().all(|b| b.is_ascii_digit()) {
            return None;
        }
        if !sub.is_empty() {
            let count = sub.len().min(7);
            fraction = sub[..count].parse::<i64>().ok()? * 10i64.pow(7 - count as u32);
            if sub.as_bytes().get(7).is_some_and(|&n| n >= b'5') {
                fraction += 1
            }
        }
        let mut parts = clock.split(':');
        let mut h: u8 = parts.next()?.parse().ok()?;
        let m: u8 = parts.next()?.parse().ok()?;
        let s: u8 = parts.next().unwrap_or("0").parse().ok()?;
        if !ampm.is_empty() {
            if !(1..=12).contains(&h) {
                return None;
            }
            h = h % 12
                + match ampm.to_ascii_uppercase().as_str() {
                    "AM" => 0,
                    "PM" => 12,
                    _ => return None,
                };
        }
        if parts.next().is_some() || h >= 24 || m >= 60 || s >= 60 {
            return None;
        }
        seconds += i64::from(h) * 3600 + i64::from(m) * 60 + i64::from(s);
    }
    let ticks = seconds * 10_000_000 + fraction;
    (0..=3155378975999999999).contains(&ticks).then_some(ticks)
}
