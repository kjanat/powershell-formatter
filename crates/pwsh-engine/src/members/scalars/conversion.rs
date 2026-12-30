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
    let culture = Culture::for_provider(provider, to == "DateTime", 'N').ok_or_else(|| {
        wrong_type(
            frame,
            provider,
            call,
            "IFormatProvider",
            args.len() - 1,
            "provider",
        )
    })?;
    let from = if matches!(receiver, Value::DateTime(_)) {
        "DateTime"
    } else {
        receiver.scalar_type().unwrap_or("Enum")
    };
    if to == "Object"
        || from == to
        || (matches!(receiver, Value::Enum(..) | Value::TypeCode(_))
            && type_name(frame, receiver, call.span)? == format!("System.{to}"))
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
            | ("DateTime", _)
            | ("Boolean" | "Single" | "Double" | "Decimal", "Char")
            | ("Char", "Boolean" | "Single" | "Double" | "Decimal")
    ) {
        return Err((call.exception)(
            "InvalidCastException",
            format!("Invalid cast from '{from}' to '{to}'."),
        ));
    }
    let source = match receiver {
        Value::Enum(_, bits) => Value::Int32(*bits),
        Value::TypeCode(code) => Value::Int32(i32::from(*code)),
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
            let invalid_date = || {
                error(if text.starts_with(char::is_alphabetic) {
                    format!(
                        "The string '{original}' was not recognized as a valid DateTime. There is an unknown word starting at index '0'."
                    )
                } else {
                    format!("String '{original}' was not recognized as a valid DateTime.")
                })
            };
            let iso = iso_separator(text).is_some();
            let (wall_time, offset) = split_zone(text, iso).ok_or_else(invalid_date)?;
            let ticks = date_ticks(frame, wall_time, culture, iso).ok_or_else(invalid_date)?;
            let local = match offset {
                None => DateTime::new(ticks, DateTimeKind::Unspecified),
                Some(seconds) if seconds.abs() > 14 * 3600 => {
                    return Err(error(format!(
                        "The time zone offset of string '{original}' must be within plus or minus 14 hours."
                    )));
                }
                Some(seconds) => frame.time_zone().local_date(ticks - seconds * 10_000_000),
            };
            return local.map(Value::DateTime).ok_or_else(|| {
                error(format!(
                    "The DateTime represented by the string '{original}' is out of range."
                ))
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

// A zero offset is still a zone. ToDateTime converts zoned input to
// local time, while an absent suffix leaves the kind unspecified.
fn split_zone(text: &str, iso: bool) -> Option<(&str, Option<i64>)> {
    if let Some(prefix) = text.strip_suffix(['Z', 'z']) {
        return Some((prefix.trim_end(), Some(0)));
    }
    if !iso
        && let Some((prefix, word)) = text.split_at_checked(text.len().saturating_sub(3))
        && word.eq_ignore_ascii_case("GMT")
    {
        return Some((prefix.trim_end(), Some(0)));
    }
    let Some(i) = text.rfind(['+', '-']) else {
        return Some((text, None));
    };
    let prefix = text[..i].trim_end();
    // A dash in the date itself cannot follow a complete calendar date.
    if text.as_bytes()[i] == b'-'
        && !prefix.contains(':')
        && prefix.matches(['-', '/', '.', ' ']).count() < 2
    {
        return Some((text, None));
    }
    let zone = &text[i + 1..];
    let (hours, minutes) = if let Some(pair) = zone.split_once(':') {
        pair
    } else if zone.len() <= 2 {
        (zone, "0")
    } else {
        zone.split_at_checked(zone.len() - 2)?
    };
    let component = |s: &str| {
        if s.len() > 2 || !s.bytes().all(|c| c.is_ascii_digit()) {
            return None;
        }
        s.parse::<i64>().ok()
    };
    let (h, m) = (component(hours)?, component(minutes)?);
    if m >= 60 {
        return None;
    }
    let sign = if text.as_bytes()[i] == b'+' { 1 } else { -1 };
    Some((prefix, Some(sign * (h * 3600 + m * 60))))
}

// DateTime.Parse accepts whitespace on both sides of the ISO separator.
// Recognize the numeric date before treating a T in a word as a separator.
fn iso_separator(text: &str) -> Option<(&str, &str)> {
    let (date, time) = text.split_once(['T', 't'])?;
    let date = date.trim_end();
    let mut fields = date.split('-');
    let (year, month, day) = (fields.next()?, fields.next()?, fields.next()?);
    if fields.next().is_some()
        || year.len() != 4
        || !(1..=2).contains(&month.len())
        || !(1..=2).contains(&day.len())
        || ![year, month, day]
            .iter()
            .all(|s| s.bytes().all(|b| b.is_ascii_digit()))
    {
        return None;
    }
    Some((date, time.trim_start()))
}

// Round the input to 100 ns ticks before applying the zone. ISO
// date-times use Gregorian dates regardless of the supplied provider.
fn date_ticks(frame: &Frame<'_>, text: &str, culture: &Culture, iso: bool) -> Option<i64> {
    let invariant = Culture::lookup("", 'N')?;
    let culture = if iso { &invariant } else { culture };
    let text = text
        .strip_prefix(culture.era)
        .or_else(|| text.strip_suffix(culture.era))
        .unwrap_or(text)
        .trim();
    let connector = |token: &str| {
        token == culture.era
            || culture.date[1]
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
    // A localized month such as جمادى الآخرة may include a space.
    let pair = |left: &str, right: &str| {
        if left.contains(char::is_alphabetic) && right.contains(char::is_alphabetic) {
            month_num(&format!("{left} {right}"))
        } else {
            None
        }
    };
    let named = if let Some(month) = pair(first, second) {
        Some((month, words.next()?))
    } else if let Some(month) = month_num(first) {
        Some((month, second))
    } else if let Some(month) = words.peek().and_then(|next| pair(second, next)) {
        words.next();
        Some((month, first))
    } else {
        month_num(second).map(|month| (month, first))
    };
    // Only consult the host clock when a date component was omitted.
    let implicit_year;
    let today = || -> Option<String> {
        let (y, _, _) = culture.calendar.components(frame.local_day()?)?;
        Some(format!("{y:04}"))
    };
    let clock_text;
    let (y, month, d, time, trailing_day) = if let Some((month, a)) = named {
        let (day, year) = match words.peek() {
            Some(b) if !b.contains(':') => {
                let b = words.next()?;
                if a.len() == 4 { (b, a) } else { (a, b) }
            }
            _ if a.len() == 4 => ("1", a),
            _ => {
                implicit_year = today()?;
                (a, implicit_year.as_str())
            }
        };
        let trailing_day = words.peek().and_then(|token| culture.parse_weekday(token));
        if trailing_day.is_some() {
            words.next();
        }
        clock_text = words.collect::<Vec<_>>().join(" ");
        (
            year,
            month,
            day.trim_end_matches([',', '.']),
            clock_text.as_str(),
            trailing_day,
        )
    } else if !iso && first.contains(':') {
        ("", 0, "", text, None)
    } else {
        let (date, time) = if iso {
            iso_separator(text)?
        } else {
            text.split_once(['T', 't', ' ']).unwrap_or((text, ""))
        };
        let mut fields = date
            .trim_end_matches('.')
            .split(['-', '/', '.'])
            .map(|s| s.trim_matches(['\u{200e}', '\u{200f}']));
        let (a, b, c) = (fields.next()?, fields.next()?, fields.next());
        if fields.next().is_some() {
            return None;
        }
        let order = culture.date[0];
        let year_first = order.find('y') < order.find('M') && order.find('y') < order.find('d');
        let (y, m, d) = match c {
            Some(c) if a.len() == 4 || year_first => (a, b, c),
            Some(c) if culture.month_first() => (c, a, b),
            Some(c) => (c, b, a),
            None if iso => return None,
            None if a.len() == 4 => (a, b, "1"),
            None if b.len() == 4 => (b, a, "1"),
            None => {
                implicit_year = today()?;
                if culture.month_first() {
                    (implicit_year.as_str(), a, b)
                } else {
                    (implicit_year.as_str(), b, a)
                }
            }
        };
        (y, m.parse().ok()?, d, time, None)
    };
    let days = if y.is_empty() && d.is_empty() && month == 0 {
        frame.local_day()?
    } else {
        let mut year: i64 = y.parse().ok()?;
        if y.len() <= 2 {
            let max = culture.two_digit_max;
            year = max - (max - year).rem_euclid(100);
        }
        culture.calendar.day_number(year, month, d.parse().ok()?)?
    };
    if weekday
        .into_iter()
        .chain(trailing_day)
        .any(|w| w != ((days + 1) % 7) as usize)
    {
        return None;
    }
    let mut seconds = days * 86400;
    let mut fraction = 0;
    let time = time.trim();
    if iso && time.is_empty() {
        return None;
    }
    if !time.is_empty() {
        let (clock, ampm) = time.split_once(char::is_whitespace).unwrap_or((time, ""));
        let fraction_at = if iso {
            clock.find(['.', ','])
        } else {
            clock.find('.')
        };
        let (clock, sub) = fraction_at.map_or((clock, ""), |i| (&clock[..i], &clock[i + 1..]));
        if iso
            && (!ampm.is_empty()
                || clock
                    .split(':')
                    .any(|p| p.len() != 2 || !p.bytes().all(|b| b.is_ascii_digit()))
                || fraction_at.is_some() && (clock.len() != 8 || sub.is_empty()))
        {
            return None;
        }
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
                + if ampm.eq_ignore_ascii_case("AM") || ampm == culture.date[6] {
                    0
                } else if ampm.eq_ignore_ascii_case("PM") || ampm == culture.date[7] {
                    12
                } else {
                    return None;
                };
        }
        if parts.next().is_some() || h >= 24 || m >= 60 || s >= 60 {
            return None;
        }
        seconds += i64::from(h) * 3600 + i64::from(m) * 60 + i64::from(s);
    }
    let ticks = seconds * 10_000_000 + fraction;
    (ticks <= DateTime::MAX_TICKS).then_some(ticks)
}
