//! Convert an already scanned number to its invariant PowerShell value.
//! Keep literal spelling (including sign, radix and suffixes) in the AST span.

use crate::Constant;
use num_bigint::BigInt;
use num_traits::FromPrimitive;
use num_traits::ToPrimitive;

fn constant(type_name: &str, value: impl ToString) -> Constant {
    Constant {
        type_name: type_name.into(),
        value: value.to_string(),
    }
}

pub(super) fn parse(text: &str) -> Option<Constant> {
    // Avoid arbitrary-precision arithmetic for ordinary integer literals.
    if let Ok(value) = text.parse::<i64>() {
        return Some(signed(value));
    }
    let mut normalized = text.to_ascii_lowercase();
    if !normalized.is_ascii() {
        normalized = normalized.replace(['–', '—', '―'], "-");
    }
    let negative = normalized.starts_with('-');
    let text = normalized.strip_prefix(['+', '-']).unwrap_or(&normalized);
    let (text, multiplier) = ["kb", "mb", "gb", "tb", "pb"]
        .iter()
        .enumerate()
        .find_map(|(i, unit)| Some((text.strip_suffix(unit)?, 1u64 << (10 * (i + 1)))))
        .unwrap_or((text, 1));

    let (digits, radix) = if let Some(hex) = text.strip_prefix("0x") {
        (hex, 16)
    } else if let Some(binary) = text.strip_prefix("0b") {
        (binary, 2)
    } else {
        (text, 10)
    };
    // In a hex literal 'd' belongs to the value, not the decimal suffix.
    let number = digits.trim_end_matches(|ch| {
        matches!(ch, 'u' | 'l' | 's' | 'y' | 'n') || (ch == 'd' && radix != 16)
    });
    let suffix = &digits[number.len()..];
    let (value, suffix) = if radix == 10 && number.contains(['.', 'e']) {
        if suffix == "d" {
            return decimal(number, negative, multiplier);
        }
        let magnitude = number.parse::<f64>().ok()? * multiplier as f64;
        let real = if negative { -magnitude } else { magnitude };
        if suffix.is_empty() {
            return Some(double(real));
        }
        // Explicit integral suffixes round after scaling, ties to even.
        (BigInt::from_f64(real.round_ties_even())?, suffix)
    } else {
        let (value, suffix) = integer(number, radix, suffix)?;
        let value = if negative { -value } else { value };
        (value * multiplier, suffix)
    };
    let kind = match suffix {
        "y" if value.to_i8().is_some() => "System.SByte",
        "uy" if value.to_u8().is_some() => "System.Byte",
        "s" if value.to_i16().is_some() => "System.Int16",
        "us" if value.to_u16().is_some() => "System.UInt16",
        "l" if value.to_i64().is_some() => "System.Int64",
        "u" if value.to_u32().is_some() => "System.UInt32",
        "u" | "ul" if value.to_u64().is_some() => "System.UInt64",
        "n" => "System.Numerics.BigInteger",
        "" if let Some(small) = value.to_i64() => return Some(signed(small)),
        "d" | "" if value.bits() <= 96 && (radix == 10 || suffix == "d") => "System.Decimal",
        "" if radix == 10 => {
            let float = value.to_f64()?;
            return float.is_finite().then(|| double(float));
        }
        _ => return None,
    };
    Some(constant(kind, value))
}

fn signed(value: i64) -> Constant {
    constant(
        if i32::try_from(value).is_ok() {
            "System.Int32"
        } else {
            "System.Int64"
        },
        value,
    )
}

/// Full-width radix literals have an implicit sign bit unless explicitly
/// unsigned. Binary uses 8, 16 and multiples of 32 bits. Hex depends on the
/// destination type and pads shorter values with a leading zero nibble.
fn integer<'a>(digits: &str, radix: u32, suffix: &'a str) -> Option<(BigInt, &'a str)> {
    // Only an explicit BigInteger can exceed a finite double. Reject huge
    // decimal integers before paying for a full decimal-to-binary conversion.
    if radix == 10
        && suffix != "n"
        && digits.trim_start_matches('0').len() > f64::MAX_10_EXP as usize + 1
    {
        return None;
    }
    let width = digits.len();
    let mut value = if radix == 16 && width == 0 {
        BigInt::ZERO
    } else {
        BigInt::parse_bytes(digits.as_bytes(), radix)?
    };
    let signed = !suffix.starts_with('u');
    let (sign_bits, long) = match radix {
        16 => {
            let signed_width = match suffix {
                "y" => 2,
                "s" => 4,
                "l" => 16,
                _ if width <= 8 => 8,
                _ => 16,
            };
            let sign = signed && width == signed_width;
            let padded = width + usize::from(!sign);
            (if sign { width * 4 } else { 0 }, padded == 16)
        }
        2 => {
            let sign = signed && (matches!(width, 8 | 16) || width.is_multiple_of(32));
            (if sign { width } else { 0 }, width == 64)
        }
        _ => (0, false),
    };
    if sign_bits != 0 && value.bits() == sign_bits as u64 {
        value -= BigInt::from(1) << sign_bits;
    }
    let suffix = match suffix {
        "" if long => "l",
        "u" if long => "ul",
        _ => suffix,
    };
    Some((value, suffix))
}

fn double(value: f64) -> Constant {
    // .NET general format switches to a signed, two-digit (or longer)
    // exponent outside the range 10^-4 through 10^16.
    let text = if value.is_infinite() {
        if value.is_sign_negative() {
            "-Infinity"
        } else {
            "Infinity"
        }
        .to_owned()
    } else if value == 0.0 || (1e-4..1e17).contains(&value.abs()) {
        let shortest = value.to_string();
        // Rust's shortest display rounds equidistant decimals upwards.
        // Reuse its precision with fixed formatting for .NET's ties-to-even.
        if let Some((_, fraction)) = shortest.split_once('.') {
            format!("{value:.places$}", places = fraction.len())
        } else {
            shortest
        }
    } else {
        let scientific = format!("{value:E}");
        let (mantissa, exp) = scientific.split_once('E').unwrap();
        format!("{mantissa}E{:+03}", exp.parse::<i32>().unwrap())
    };
    constant("System.Double", text)
}

// System.Decimal stores a 96-bit coefficient and up to 28 fractional
// places. Round once at the selected scale, retaining trailing zeroes.
fn fit_decimal(digits: &str, scale: i64) -> Option<(u128, usize)> {
    let digits = digits.trim_start_matches('0');
    let len = digits.len() as i64;
    if digits.is_empty() || scale > len + 28 {
        return Some((0, scale.clamp(0, 28) as usize));
    }
    if len - scale > 29 {
        return None;
    }
    if scale < 0 {
        let n = digits.parse::<u128>().ok()? * 10u128.pow((-scale) as u32);
        return (n < 1 << 96).then_some((n, 0));
    }
    for places in (0..=scale.min(28).min(29 + scale - len)).rev() {
        let (whole, tail) = digits.split_at((len - scale + places) as usize);
        let mut n = if whole.is_empty() {
            0
        } else {
            whole.parse::<u128>().ok()?
        };
        if let Some((first, rest)) = tail.as_bytes().split_first()
            && (*first > b'5'
                || (*first == b'5' && (n % 2 != 0 || rest.iter().any(|&d| d != b'0'))))
        {
            n += 1;
        }
        if n < 1 << 96 {
            return Some((n, places as usize));
        }
    }
    None
}

/// Parse signed base-ten text with an optional exponent using the decimal
/// literal rounding rules. The input has no suffix or unit multiplier.
pub fn parse_decimal(text: &str) -> Option<Constant> {
    let magnitude = text.strip_prefix(['+', '-']).unwrap_or(text);
    decimal(magnitude, text.starts_with('-'), 1)
}

fn decimal(number: &str, negative: bool, multiplier: u64) -> Option<Constant> {
    let (mantissa, exponent) = match number.split_once(['e', 'E']) {
        Some((mantissa, exponent)) => {
            // An exponent larger than a source string can only overflow or
            // round to zero. Saturate it without constructing a power of ten.
            // Integer parsing can overflow before seeing an invalid suffix.
            let digits = exponent.strip_prefix(['+', '-']).unwrap_or(exponent);
            if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
                return None;
            }
            let exp = exponent.parse::<i32>().unwrap_or_else(|_| {
                if exponent.starts_with('-') {
                    i32::MIN
                } else {
                    i32::MAX
                }
            });
            (mantissa, exp)
        }
        None => (number, 0),
    };
    let (whole, fraction) = mantissa.split_once('.').unwrap_or((mantissa, ""));
    let digits = format!("{whole}{fraction}");
    if digits.is_empty() || !digits.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let (mut n, mut places) = fit_decimal(&digits, fraction.len() as i64 - i64::from(exponent))?;
    if n == 0 && multiplier > u32::MAX as u64 {
        // System.Decimal's wide multiplication canonicalizes a zero product.
        places = 0;
    } else if multiplier != 1 {
        let product = BigInt::from(n) * multiplier;
        (n, places) = fit_decimal(&product.to_string(), places as i64)?;
    }
    let mut text = format!("{n:0width$}", width = places + 1);
    if places > 0 {
        text.insert(text.len() - places, '.');
    }
    if negative && n != 0 {
        text.insert(0, '-');
    }
    Some(constant("System.Decimal", text))
}

#[cfg(test)]
mod tests {
    use super::parse;
    use super::parse_decimal;

    #[test]
    fn decimal_exponents_must_be_complete_even_when_they_overflow() {
        for text in ["1e-9999999999x", "0e+9999999999x", "1e-", "1e++3", "1e2.0"] {
            assert!(parse_decimal(text).is_none(), "{text}");
        }
        assert_eq!(
            parse_decimal("1E-9999999999").unwrap().value,
            "0.0000000000000000000000000000"
        );
    }

    #[test]
    fn numeric_values_match_powershell() {
        for (source, kind, value) in [
            ("0x1d", "Int32", "29"),
            ("0xffY", "SByte", "-1"),
            ("0xffuy", "Byte", "255"),
            ("0xffffs", "Int16", "-1"),
            ("0xffffUS", "UInt16", "65535"),
            ("0xffffffff", "Int32", "-1"),
            ("0xffffffffL", "Int64", "4294967295"),
            ("0b11111111", "Int32", "-1"),
            ("0b11111111u", "UInt32", "255"),
            ("0x0000000000000001", "Int64", "1"),
            ("—2147483648", "Int32", "-2147483648"),
            ("2147483648", "Int64", "2147483648"),
            ("4294967296u", "UInt64", "4294967296"),
            ("2ulKB", "UInt64", "2048"),
            ("2.5L", "Int64", "2"),
            ("3.5n", "Numerics.BigInteger", "4"),
            (
                "0x100000000000000000000000000000000n",
                "Numerics.BigInteger",
                "340282366920938463463374607431768211456",
            ),
            ("9223372036854775808", "Decimal", "9223372036854775808"),
            ("1.20dKB", "Decimal", "1228.80"),
            ("1.5e–2D", "Decimal", "0.015"),
            ("1.5e-28d", "Decimal", "0.0000000000000000000000000002"),
            ("0.0dPB", "Decimal", "0"),
            ("1e-5", "Double", "1E-05"),
            ("-0.0", "Double", "-0"),
            (".8PB", "Double", "900719925474099.2"),
        ] {
            let result = parse(source).unwrap_or_else(|| panic!("invalid literal {source}"));
            assert_eq!(result.type_name, format!("System.{kind}"), "{source}");
            assert_eq!(result.value, value, "{source}");
        }
    }

    #[test]
    fn rejects_out_of_range_values_after_applying_units() {
        assert!(parse(&"9".repeat(310)).is_none());
        for source in [
            "-129y",
            "-1u",
            "1yKB",
            "65536us",
            "9223372036854775808l",
            "0x10000000000000000",
            "79228162514264337593543950336d",
            "1e10000000000d",
            "1e309n",
            "-.",
        ] {
            assert!(parse(source).is_none(), "{source}");
        }
    }
}
