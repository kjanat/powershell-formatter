//! Invariant .NET general formatting. The default format uses the shortest
//! round-trip precision. PowerShell's string casts request G7 or G15 instead.

pub fn invariant_single(n: f32) -> String {
    general(f64::from(n), precision(&format!("{n:E}")), 9)
}

pub fn invariant_double(n: f64) -> String {
    general(n, precision(&format!("{n:E}")), 17)
}

pub fn powershell_single(n: f32) -> String {
    general(f64::from(n), 7, 7)
}

pub fn powershell_double(n: f64) -> String {
    general(n, 15, 15)
}

fn precision(scientific: &str) -> usize {
    scientific
        .split('E')
        .next()
        .unwrap()
        .bytes()
        .filter(u8::is_ascii_digit)
        .count()
}

fn general(n: f64, precision: usize, threshold: i32) -> String {
    if n.is_nan() {
        return "NaN".into();
    }
    if n.is_infinite() {
        return if n.is_sign_negative() {
            "-Infinity"
        } else {
            "Infinity"
        }
        .into();
    }
    // Reformat using explicit precision for ties to even. Moving the decimal
    // point in the rounded digits avoids rounding twice at a power of ten.
    let text = format!("{:.places$E}", n.abs(), places = precision - 1);
    let (mantissa, exponent) = text.split_once('E').unwrap();
    let exponent: i32 = exponent.parse().unwrap();
    let sign = if n.is_sign_negative() { "-" } else { "" };
    let mantissa = if mantissa.contains('.') {
        mantissa.trim_end_matches('0').trim_end_matches('.')
    } else {
        mantissa
    };
    if !(-4..threshold).contains(&exponent) {
        return format!("{sign}{mantissa}E{exponent:+03}");
    }
    let mut digits = mantissa.replace('.', "");
    if exponent < 0 {
        return format!("{sign}0.{}{digits}", "0".repeat((-exponent - 1) as usize));
    }
    let point = exponent as usize + 1;
    if point < digits.len() {
        digits.insert(point, '.');
    } else {
        digits.push_str(&"0".repeat(point - digits.len()));
    }
    format!("{sign}{digits}")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn general_precision_and_exponent_boundaries() {
        assert_eq!(invariant_double(-0.0), "-0");
        assert_eq!(invariant_double(f64::INFINITY), "Infinity");
        assert_eq!(invariant_single(f32::NAN), "NaN");
        assert_eq!(invariant_double(f64::from_bits(1)), "5E-324");
        assert_eq!(invariant_single(f32::from_bits(1)), "1E-45");
        assert_eq!(invariant_double(1e-4), "0.0001");
        assert_eq!(invariant_double(1e-5), "1E-05");
        assert_eq!(invariant_double(1e16), "10000000000000000");
        assert_eq!(invariant_double(1e17), "1E+17");
        assert_eq!(invariant_single(1e8), "100000000");
        assert_eq!(invariant_single(1e9), "1E+09");
        assert_eq!(invariant_single(f32::MAX), "3.4028235E+38");
        assert_eq!(powershell_single(f32::MAX), "3.402823E+38");
        assert_eq!(invariant_double(f64::MAX), "1.7976931348623157E+308");
        assert_eq!(powershell_double(f64::MAX), "1.79769313486232E+308");
    }
}
