use super::*;
use std::fmt::Write;

fn components(days: i64) -> (i64, usize, i64) {
    // Split Gregorian cycles at their final leap day.
    let centuries = days % 146097;
    let century = (centuries / 36524).min(3);
    let years = centuries - century * 36524;
    let quad = years / 1461;
    let year = (years % 1461 / 365).min(3);
    let mut offset = years % 1461 - year * 365;
    let year = days / 146097 * 400 + century * 100 + quad * 4 + year + 1;
    let leap = year % 4 == 0 && (year % 100 != 0 || year % 400 == 0);
    for (i, length) in [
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
    ]
    .into_iter()
    .enumerate()
    {
        if offset < length {
            return (year, i + 1, offset + 1);
        }
        offset -= length;
    }
    unreachable!()
}

pub(in crate::members) fn date_text(
    ticks: i64,
    args: &[Value],
    span: Span,
) -> Result<String, Error> {
    let error = |detail: &str| Error::Invocation {
        span,
        id: "FormatException",
        message: format!(
            r#"Exception calling "ToString" with "{}" argument(s): "{detail}""#,
            args.len()
        ),
    };
    let (fmt, culture) = match args {
        [] | [Value::Null] | [Value::Null, Value::Null] => ("", "en-US"),
        [Value::String(s)] | [Value::String(s), Value::Null] => (s.as_ref(), "en-US"),
        [Value::Culture(c)] | [Value::Null, Value::Culture(c)] => ("", c.as_ref()),
        [Value::String(s), Value::Culture(c)] => (s.as_ref(), c.as_ref()),
        _ => {
            return Err(Error::Invocation {
                span,
                id: "MethodCountCouldNotFindBest",
                message: invoke::count_error("ToString", args.len()),
            });
        }
    };
    let seconds = ticks / 10_000_000;
    let days = seconds / 86400;
    let (year, month, day) = components(days);
    let hour = seconds / 3600 % 24;
    let min = seconds / 60 % 60;
    let sec = seconds % 60;
    let frac = format!("{:07}", ticks % 10_000_000);
    let weekday = ((days + 1) % 7) as usize;
    let culture = if matches!(fmt, "o" | "O" | "r" | "R" | "s" | "u") {
        ""
    } else {
        culture
    };
    let profile = format::Culture::lookup(culture, 'N').ok_or(Error::Unsupported(span))?;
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
    let pattern = match fmt {
        "" | "G" => format!("{short} {long_time}"),
        "g" => format!("{short} {short_time}"),
        "F" | "U" => format!("{long} {long_time}"),
        "f" => format!("{long} {short_time}"),
        "d" => short.into(),
        "D" => long.into(),
        "t" => short_time.into(),
        "T" => long_time.into(),
        "M" | "m" => md.into(),
        "Y" | "y" => ym.into(),
        "o" | "O" => "yyyy-MM-dd'T'HH:mm:ss.fffffffK".into(),
        "r" | "R" => "ddd, dd MMM yyyy HH:mm:ss 'GMT'".into(),
        "s" => "yyyy-MM-dd'T'HH:mm:ss".into(),
        "u" => "yyyy-MM-dd HH:mm:ss'Z'".into(),
        _ if fmt.chars().count() == 1 => {
            return Err(error("Input string was not in a correct format."));
        }
        _ => fmt.to_owned(),
    };
    // A numeric day in the format selects the genitive month name.
    // Weekday tokens ddd and dddd do not.
    let mut genitive = false;
    let mut scan = pattern.chars().peekable();
    while let Some(c) = scan.next() {
        match c {
            '\'' | '"' => {
                for next in scan.by_ref() {
                    if next == c {
                        break;
                    }
                }
            }
            '\\' => {
                scan.next();
            }
            'd' => {
                let mut count = 1;
                while scan.peek() == Some(&'d') {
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
    let mut stream = pattern.chars().peekable();
    let mut out = String::new();
    while let Some(c) = stream.next() {
        match c {
            '\'' | '"' => {
                loop {
                    let Some(ch) = stream.next() else {
                        return Err(error("Input string was not in a correct format."));
                    };
                    if ch == c {
                        break;
                    }
                    if ch == '\\' {
                        out.push(
                            stream.next().ok_or_else(|| {
                                error("Input string was not in a correct format.")
                            })?,
                        )
                    } else {
                        out.push(ch)
                    }
                }
                continue;
            }
            '\\' => {
                out.push(
                    stream
                        .next()
                        .ok_or_else(|| error("Input string was not in a correct format."))?,
                );
                continue;
            }
            '%' => continue,
            ':' => {
                out.push_str(time_sep);
                continue;
            }
            '/' => {
                out.push_str(separator);
                continue;
            }
            _ => {}
        }
        let mut n: usize = 1;
        while stream.peek() == Some(&c) {
            stream.next();
            n += 1;
        }
        match c {
            'y' => {
                let digits = if n <= 2 { year % 100 } else { year }.to_string();
                out.extend(std::iter::repeat_n('0', n.saturating_sub(digits.len())));
                out.push_str(&digits);
            }
            'M' if n >= 3 => out.push_str(profile.month(month, n == 3, genitive)),
            'd' if n >= 3 => out.push_str(profile.weekday(weekday, n == 3)),
            'H' | 'h' | 'm' | 's' | 'd' | 'M' => {
                let field = match c {
                    'H' => hour,
                    'h' => (hour + 11) % 12 + 1,
                    'm' => min,
                    's' => sec,
                    'd' => day,
                    _ => month as i64,
                };
                write!(out, "{:0width$}", field, width = n.min(2)).unwrap()
            }
            't' => {
                let meridian = if hour < 12 { am } else { pm };
                if n == 1 {
                    out.extend(meridian.chars().take(1))
                } else {
                    out.push_str(meridian)
                }
            }
            'f' | 'F' => {
                let raw = frac
                    .get(..n)
                    .ok_or_else(|| error("Input string was not in a correct format."))?;
                let text = if c == 'F' {
                    raw.trim_end_matches('0')
                } else {
                    raw
                };
                if text.is_empty() && out.ends_with('.') {
                    out.pop();
                }
                out.push_str(text)
            }
            'K' => {}
            'g' => out.push_str("AD"),
            'z' => out.push_str(match n {
                1 => "+0",
                2 => "+00",
                _ => "+00:00",
            }),
            _ => out.extend(std::iter::repeat_n(c, n)),
        }
    }
    Ok(out)
}
