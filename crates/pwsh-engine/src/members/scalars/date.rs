use super::*;
use pwsh_runtime::ClrString;
use std::borrow::Cow;

pub(super) fn date_text(
    timestamp: DateTime,
    fmt: &ClrString,
    provider: &Value,
    argc: usize,
    call: &Call<'_>,
    zone: &pwsh_runtime::TimeZone,
) -> Result<Value, Error> {
    let error = || {
        (call.exception)(
            "FormatException",
            "Input string was not in a correct format.".into(),
        )
    };
    // Only a single UTF-16 code unit denotes a standard format specifier.
    // Custom patterns may include supplementary or unpaired units verbatim.
    let units: Cow<'_, [u16]> = match fmt {
        ClrString::Null => Cow::Borrowed(&[]),
        ClrString::Text(s) => Cow::Owned(s.encode_utf16().collect()),
        ClrString::Utf16(s) => Cow::Borrowed(s),
    };
    let spec = match units.as_ref() {
        [] => Some('G'),
        [unit] => Some(char::from_u32(u32::from(*unit)).ok_or_else(error)?),
        _ => None,
    };
    let timestamp = if spec == Some('U') {
        zone.to_utc(timestamp)
    } else {
        timestamp
    };
    let ticks = timestamp.ticks();
    let seconds = ticks / 10_000_000;
    let days = seconds / 86400;
    let hour = seconds / 3600 % 24;
    let min = seconds / 60 % 60;
    let sec = seconds % 60;
    let frac = format!("{:07}", ticks % 10_000_000);
    let weekday = ((days + 1) % 7) as usize;
    let profile = if matches!(spec, Some('o' | 'O' | 'r' | 'R' | 's' | 'u')) {
        Culture::lookup("", 'N')
    } else {
        Culture::for_provider(provider, true, if spec == Some('U') { 'U' } else { 'N' })
    }
    .ok_or_else(|| call.count_error(argc))?;
    let zone_text = |n: usize| {
        let minutes = if timestamp.kind() == DateTimeKind::Utc {
            0
        } else {
            zone.at_local(timestamp).minutes()
        };
        let sign = if minutes < 0 { '-' } else { '+' };
        let (h, m) = (minutes.abs() / 60, minutes.abs() % 60);
        match n {
            1 => format!("{sign}{h}"),
            2 => format!("{sign}{h:02}"),
            _ => format!("{sign}{h:02}:{m:02}"),
        }
    };
    // Only calendar-dependent fields can fail for dates outside this
    // calendar's supported range. Weekdays and clocks still render.
    let date = profile.calendar.components(days);
    let components = || {
        date.ok_or_else(|| {
            (call.exception)(
                "ArgumentOutOfRangeException",
                profile.calendar.range_error(ticks),
            )
        })
    };
    let [
        short,
        long,
        short_time,
        long_time,
        separator,
        time_sep,
        am,
        pm,
        md,
        ym,
    ] = *profile.date;
    let pattern = if let Some(spec) = spec {
        let pattern: Cow<'_, str> = match spec {
            'G' => format!("{short} {long_time}").into(),
            'g' => format!("{short} {short_time}").into(),
            'F' | 'U' => format!("{long} {long_time}").into(),
            'f' => format!("{long} {short_time}").into(),
            'd' => short.into(),
            'D' => long.into(),
            't' => short_time.into(),
            'T' => long_time.into(),
            'M' | 'm' => md.into(),
            'Y' | 'y' => ym.into(),
            'o' | 'O' => "yyyy-MM-dd'T'HH:mm:ss.fffffffK".into(),
            'r' | 'R' => "ddd, dd MMM yyyy HH:mm:ss 'GMT'".into(),
            's' => "yyyy-MM-dd'T'HH:mm:ss".into(),
            'u' => "yyyy-MM-dd HH:mm:ss'Z'".into(),
            _ => return Err(error()),
        };
        Cow::Owned(pattern.encode_utf16().collect())
    } else {
        units
    };
    // A numeric day in the format selects the genitive month name.
    // Weekday tokens ddd and dddd do not.
    let mut genitive = false;
    let mut scan = pattern.iter().copied().peekable();
    while let Some(c) = scan.next() {
        match char::from_u32(u32::from(c)) {
            Some('\'' | '"') => {
                for next in scan.by_ref() {
                    if next == c {
                        break;
                    }
                }
            }
            Some('\\') => {
                scan.next();
            }
            Some('d') => {
                let mut count = 1;
                while scan.peek() == Some(&c) {
                    count += 1;
                    scan.next();
                }
                if count < 3 {
                    genitive = true;
                    break;
                }
            }
            _ => {}
        }
    }
    let mut stream = pattern.iter().copied().peekable();
    let mut out = Vec::with_capacity(pattern.len());
    while let Some(unit) = stream.next() {
        let single = unit == u16::from(b'%');
        let unit = if single {
            stream
                .next()
                .filter(|&u| u != u16::from(b'%'))
                .ok_or_else(error)?
        } else {
            unit
        };
        let Some(c) = char::from_u32(u32::from(unit)) else {
            out.push(unit);
            continue;
        };
        match c {
            '\'' | '"' => {
                let unmatched = || {
                    (call.exception)(
                        "FormatException",
                        format!("Cannot find a matching quote character for the character '{c}'."),
                    )
                };
                if single {
                    return Err(unmatched());
                }
                loop {
                    let Some(ch) = stream.next() else {
                        return Err(unmatched());
                    };
                    if ch == unit {
                        break;
                    }
                    if ch == u16::from(b'\\') {
                        out.push(stream.next().ok_or_else(error)?)
                    } else {
                        out.push(ch)
                    }
                }
                continue;
            }
            '\\' => {
                if single {
                    return Err(error());
                }
                out.push(stream.next().ok_or_else(error)?);
                continue;
            }
            ':' => {
                out.extend(time_sep.encode_utf16());
                continue;
            }
            '/' => {
                out.extend(separator.encode_utf16());
                continue;
            }
            _ => {}
        }
        let mut n: usize = 1;
        while !single && stream.peek() == Some(&unit) {
            stream.next();
            n += 1;
        }
        match c {
            'y' => {
                let (year, _, _) = components()?;
                let digits = if n <= 2 { year % 100 } else { year }.to_string();
                out.extend(std::iter::repeat_n(
                    u16::from(b'0'),
                    n.saturating_sub(digits.len()),
                ));
                out.extend(digits.encode_utf16());
            }
            'M' if n >= 3 => out.extend(
                profile
                    .month(components()?.1, n == 3, genitive)
                    .encode_utf16(),
            ),
            'd' if n >= 3 => out.extend(profile.weekday(weekday, n == 3).encode_utf16()),
            'H' | 'h' | 'm' | 's' | 'd' | 'M' => {
                let field = match c {
                    'H' => hour,
                    'h' => (hour + 11) % 12 + 1,
                    'm' => min,
                    's' => sec,
                    'd' => components()?.2,
                    _ => components()?.1 as i64,
                };
                out.extend(format!("{field:0width$}", width = n.min(2)).encode_utf16())
            }
            't' => {
                let meridian = if hour < 12 { am } else { pm };
                if n == 1 {
                    out.extend(meridian.encode_utf16().take(1))
                } else {
                    out.extend(meridian.encode_utf16())
                }
            }
            'f' | 'F' => {
                let raw = frac.get(..n).ok_or_else(error)?;
                let text = if c == 'F' {
                    raw.trim_end_matches('0')
                } else {
                    raw
                };
                if text.is_empty() && out.last() == Some(&u16::from(b'.')) {
                    out.pop();
                }
                out.extend(text.encode_utf16())
            }
            'K' => {
                let suffix = match timestamp.kind() {
                    DateTimeKind::Unspecified => "",
                    DateTimeKind::Utc => "Z",
                    DateTimeKind::Local => &zone_text(3),
                };
                for _ in 0..n {
                    out.extend(suffix.encode_utf16());
                }
            }
            'g' => {
                components()?;
                out.extend(profile.era.encode_utf16())
            }
            'z' => out.extend(zone_text(n).encode_utf16()),
            _ => out.extend(std::iter::repeat_n(unit, n)),
        }
    }
    Ok(Value::from_utf16(&out))
}
