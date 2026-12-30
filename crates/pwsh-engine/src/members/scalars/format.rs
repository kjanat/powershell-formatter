use super::*;
use pwsh_runtime::ClrString;
use std::borrow::Cow;
mod culture;
pub(in crate::members) use culture::Culture;

pub(super) fn to_string(
    frame: &mut Frame<'_>,
    value: &Value,
    args: &[Value],
    call: &Call<'_>,
) -> Result<Value, Error> {
    let missing = || call.count_error(args.len());
    let (fmt, provider) = match args {
        [] => (None, &Value::Null),
        [p @ (Value::Null | Value::Culture(_) | Value::CultureComponent(_))] => (None, p),
        // A single Char or Boolean prefers the IFormatProvider overload.
        // With two arguments the first is always the format string.
        [p @ (Value::Char(_) | Value::Boolean(_))]
        | [_, p @ (Value::Char(_) | Value::Boolean(_))] => {
            let text = match p {
                Value::Char(c) => String::from_utf16_lossy(&[*c]),
                _ => data::scalar_string(p).ok_or_else(missing)?,
            };
            let ty = type_name(frame, p, call.span)?;
            return Err(call.invalid_argument(
                call.parameter(args.len()-1, "provider"),
                &text,
                "IFormatProvider",
                &format!(r#"Cannot convert value "{text}" to type "System.IFormatProvider". Error: "Invalid cast from '{ty}' to 'System.IFormatProvider'.""#),
            ));
        }
        [f] => (Some(f), &Value::Null),
        [f, p] => (Some(f), p),
        _ => return Err(missing()),
    };
    if !matches!(
        provider,
        Value::Culture(_) | Value::CultureComponent(_) | Value::Null
    ) {
        return Err(missing());
    }
    if let Value::Char(c) = value
        && (0xd800..=0xdfff).contains(c)
        && fmt.is_none()
    {
        return Ok(Value::Utf16(vec![*c].into()));
    }
    if matches!(value, Value::Boolean(_) | Value::Char(_) | Value::String(_)) {
        if fmt.is_some() {
            return Err(missing());
        }
        return Ok(string(
            data::scalar_string(value).ok_or(Error::Unsupported(call.span))?,
        ));
    }
    let format = match fmt {
        None => ClrString::Null,
        Some(v) => data::bind_string(frame, v, call.span)?.ok_or_else(missing)?,
    };
    if let Value::DateTime(date) = value {
        return date::date_text(
            *date,
            &format,
            provider,
            args.len(),
            call,
            frame.time_zone(),
        );
    }
    let culture = Culture::provider(provider).ok_or_else(missing)?;
    // Borrow ordinary formats. In a CLR format string every unpaired unit
    // before the first NUL forces custom formatting, so it must reach the
    // tokenizer unchanged. A valid UTF-16 prefix may still be a standard spec.
    let text = match &format {
        ClrString::Null => Cow::Borrowed(""),
        ClrString::Text(s) => Cow::Borrowed(s.as_ref()),
        ClrString::Utf16(units) => {
            let prefix = units.split(|&u| u == 0).next().unwrap();
            match String::from_utf16(prefix) {
                Ok(s) => Cow::Owned(s),
                Err(_) if matches!(value, Value::Enum(..)) => {
                    return Err((call.exception)(
                        "FormatException",
                        r#"Format string can be only "G", "g", "X", "x", "F", "f", "D" or "d"."#
                            .into(),
                    ));
                }
                Err(_) => {
                    let special = match value {
                        Value::Double(n) => Some(*n),
                        Value::Single(n) => Some(f64::from(*n)),
                        _ => None,
                    };
                    if let Some(n) = special
                        && !n.is_finite()
                    {
                        return Ok(string(if n.is_nan() {
                            culture.nan()
                        } else {
                            culture.infinity(n.is_sign_negative())
                        }));
                    }
                    let mut digits = Digits::new(value, true).ok_or_else(missing)?;
                    return Ok(digits.custom(prefix.iter().copied(), &culture));
                }
            }
        }
    };
    let fmt = text.split('\0').next().unwrap();
    if let Value::Enum(n) = value {
        let bits = n.bits();
        return Ok(string(match fmt {
            "" | "g" | "G" | "f" | "F" => n.to_string(),
            "d" | "D" => bits.to_string(),
            "x" | "X" => format!("{bits:08X}"),
            _ => {
                return Err((call.exception)(
                    "FormatException",
                    r#"Format string can be only "G", "g", "X", "x", "F", "f", "D" or "d"."#.into(),
                ));
            }
        }));
    }
    let standard = fmt
        .as_bytes()
        .first()
        .is_some_and(|c| c.is_ascii_alphabetic())
        && fmt[1..].bytes().all(|c| c.is_ascii_digit());
    let spec = if standard {
        fmt.as_bytes()[0] as char
    } else if fmt.is_empty() {
        'G'
    } else {
        ' '
    };
    let kind = spec.to_ascii_uppercase();
    let invalid = || (call.exception)("FormatException", "Format specifier was invalid.".into());
    // G and R bound significant digits but do not pad the result. Check
    // formats that actually generate padding before allocating it.
    let precision = if standard && fmt.len() > 1 {
        let n = fmt[1..].parse::<usize>().map_err(|_| invalid())?;
        if n > 999_999_999 {
            return Err(invalid());
        }
        Some(n)
    } else {
        None
    };
    if matches!(kind, 'D' | 'B' | 'X')
        && let Some(width) = integer_width(value)
    {
        // Rust's formatting machinery bounds field widths at u16::MAX.
        // Generate only the digits and pad separately for .NET precisions.
        let Value::String(raw) =
            integer_format(data::integer(value).unwrap(), width, &fmt[..1], call.span)?
        else {
            unreachable!()
        };
        let digits = raw.trim_start_matches('-');
        let padding = precision.unwrap_or(0).saturating_sub(digits.len());
        let sign = if raw.starts_with('-') {
            culture.sign(true)
        } else {
            ""
        };
        crate::limits::materialized_string(
            frame,
            sign.encode_utf16().count() + padding + digits.len(),
            call.span,
        )?;
        return Ok(string(format!("{sign}{}{digits}", "0".repeat(padding))));
    }
    let roundtrip = match value {
        Value::Single(f) => Some(pwsh_runtime::invariant_single(*f)),
        Value::Double(f) => Some(pwsh_runtime::invariant_double(*f)),
        _ => None,
    };
    if let Some(mut out) = roundtrip {
        if out.ends_with("Infinity") {
            return Ok(string(culture.infinity(out.starts_with('-'))));
        }
        if out == "NaN" {
            return Ok(string(culture.nan()));
        }
        if kind == 'X' {
            let n = match value {
                Value::Single(f) => f64::from(*f),
                Value::Double(f) => *f,
                _ => unreachable!(),
            };
            if let Some(places) = precision {
                crate::limits::materialized_string(frame, places + 1, call.span)?;
            }
            return Ok(string(hex_float(n, spec, precision, &culture)));
        }
        if kind == 'R' || (kind == 'G' && precision.unwrap_or(0) == 0) {
            if spec.is_ascii_lowercase() {
                out = out.replace('E', "e")
            }
            return Ok(string(culture.localize(&out)));
        }
    } else if matches!(kind, 'G' | 'R') && precision.is_none() {
        return Ok(string(
            culture.localize(&data::scalar_string(value).ok_or_else(missing)?),
        ));
    }
    let culture = if matches!(kind, 'C' | 'P') {
        Culture::for_provider(provider, false, kind).ok_or_else(missing)?
    } else {
        culture
    };
    let mut digits = Digits::new(value, kind == ' ').ok_or_else(missing)?;
    let body = match kind {
        'C' | 'F' | 'P' | 'N' => {
            let places = precision.unwrap_or(culture.precision());
            crate::limits::materialized_string(frame, places + 1, call.span)?;
            if kind == 'P' {
                digits.shift(2)
            }
            digits.round(digits.point + places as i32);
            digits.fixed(places, &culture, kind != 'F')
        }
        'E' => {
            let places = precision.unwrap_or(6);
            crate::limits::materialized_string(frame, places + 1, call.span)?;
            digits.round(places as i32 + 1);
            digits.scientific(places, spec, 3, &culture)
        }
        'G' | 'R' => {
            let sig = precision.filter(|n| *n != 0).unwrap_or(29);
            digits.round(sig as i32);
            let exponent = digits.point - 1;
            if exponent < -4 || exponent >= sig as i32 {
                digits.scientific(
                    digits.digits.len() - 1,
                    if spec.is_ascii_uppercase() { 'E' } else { 'e' },
                    2,
                    &culture,
                )
            } else {
                digits.fixed(
                    (digits.digits.len() as i32 - digits.point).max(0) as usize,
                    &culture,
                    false,
                )
            }
        }
        ' ' => return Ok(digits.custom(fmt.encode_utf16(), &culture)),
        _ => return Err(invalid()),
    };
    Ok(string(culture.decorate(body, digits.negative)))
}

// Keep a decimal point position separately from the coefficient. Rounding
// happens once, including when a precision change carries into an exponent.
struct Digits {
    digits: Vec<u8>,
    point: i32,
    negative: bool,
    float: bool,
    even: bool,
}
impl Digits {
    fn new(value: &Value, custom: bool) -> Option<Self> {
        let float = matches!(value, Value::Single(_) | Value::Double(_));
        let raw = match value {
            Value::Single(n) if custom => pwsh_runtime::powershell_single(*n),
            Value::Double(n) if custom => pwsh_runtime::powershell_double(*n),
            // These are exact decimal expansions: the smallest binary
            // exponent is -149 for a Single and -1074 for a Double.
            Value::Single(n) => format!("{n:.149}"),
            Value::Double(n) => format!("{n:.1074}"),
            _ => data::scalar_string(value)?,
        };
        let text = raw.trim_start_matches('-');
        let (s, exponent) = text
            .split_once('E')
            .map_or((text, 0), |(s, e)| (s, e.parse::<i32>().unwrap()));
        let mut point = s.find('.').unwrap_or(s.len()) as i32 + exponent;
        let mut digits = s.replace('.', "").into_bytes();
        let leading = digits.iter().take_while(|&&n| n == b'0').count();
        digits.drain(..leading);
        point -= leading as i32;
        if digits.is_empty() {
            digits.push(b'0');
            point = 1
        }
        let mut result = Self {
            digits,
            point,
            negative: raw.starts_with('-'),
            float,
            even: float && !custom,
        };
        result.trim();
        Some(result)
    }
    fn trim(&mut self) {
        while self.digits.len() > 1 && self.digits.last() == Some(&b'0') {
            self.digits.pop();
        }
    }
    fn shift(&mut self, power: i32) {
        if self.digits != b"0" {
            self.point += power
        }
    }
    fn round(&mut self, keep: i32) {
        if keep >= self.digits.len() as i32 {
            return;
        }
        let k = keep.max(0) as usize;
        let next = self.digits[k];
        let up = keep >= 0
            && (next > b'5'
                || (next == b'5'
                    && (!self.even
                        || k + 1 < self.digits.len()
                        || (k > 0 && self.digits[k - 1] % 2 == 1))));
        self.digits.truncate(k);
        if up {
            while self.digits.last() == Some(&b'9') {
                self.digits.pop();
            }
            if let Some(last) = self.digits.last_mut() {
                *last += 1
            } else {
                self.digits.push(b'1');
                self.point += 1
            }
        }
        if self.digits.is_empty() {
            self.digits.push(b'0');
            self.point = 1;
            self.negative &= self.float;
        }
        self.trim()
    }
    fn digit(&self, pos: i32) -> char {
        self.digits.get(pos as usize).copied().unwrap_or(b'0') as char
    }
    fn fixed(&self, places: usize, culture: &Culture, group: bool) -> String {
        let mut out: String = (0..self.point.max(1))
            .map(|n| if self.point <= 0 { '0' } else { self.digit(n) })
            .collect();
        if group {
            out = culture.group_digits(&out)
        }
        if places > 0 {
            out.push(culture.decimal);
            out.extend((0..places as i32).map(|i| self.digit(self.point + i)))
        }
        out
    }
    fn scientific(&self, places: usize, spec: char, width: usize, culture: &Culture) -> String {
        let mut out = self.digit(0).to_string();
        if places > 0 {
            out.push(culture.decimal);
            out.extend((1..=places as i32).map(|i| self.digit(i)))
        }
        let exponent = self.point - 1;
        out.push(spec);
        out.push_str(culture.sign(exponent < 0));
        out.push_str(&format!("{:0width$}", exponent.unsigned_abs()));
        out
    }
}
mod custom;

// A Single widens exactly, so normalizing the binary significand in a
// Double also covers Single subnormals. Round retained nibbles to even.
fn hex_float(n: f64, spec: char, precision: Option<usize>, culture: &Culture) -> String {
    let mut exponent = 0;
    let mut mantissa = 0;
    if n != 0.0 {
        let p = parts(&Value::Double(n)).unwrap();
        let leading = 127 - p.significand.leading_zeros();
        let shift = 52 - leading;
        exponent = i32::from(p.exponent).max(-1022) - shift as i32;
        mantissa = p.significand << shift;
    }
    let places = precision.unwrap_or(13);
    let retained = places.min(13);
    let shift = (13 - retained) * 4;
    if shift != 0 {
        let half = 1u128 << (shift - 1);
        let tail = mantissa & ((1u128 << shift) - 1);
        mantissa >>= shift;
        if tail > half || (tail == half && mantissa & 1 == 1) {
            mantissa += 1
        }
        if retained != 0 && mantissa == (2u128 << (4 * retained)) {
            exponent += 1;
            mantissa >>= 1;
        }
    }
    let mut digits = format!("{mantissa:0width$x}", width = retained + 1);
    if precision.is_none() {
        while digits.len() > 1 && digits.ends_with('0') {
            digits.pop();
        }
    }
    digits.extend(std::iter::repeat_n('0', places - retained));
    if digits.len() > 1 {
        digits.insert(1, culture.decimal)
    }
    let sign = if n.is_sign_negative() {
        culture.sign(true)
    } else {
        ""
    };
    let text = format!(
        "{sign}0x{digits}p{}{}",
        culture.sign(exponent < 0),
        exponent.unsigned_abs()
    );
    if spec == 'X' {
        text.to_ascii_uppercase()
    } else {
        text
    }
}
