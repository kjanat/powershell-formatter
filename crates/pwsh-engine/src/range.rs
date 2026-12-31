//! The output stream and value-producing expressions use the same iterator.
use super::*;
use std::num::IntErrorKind;

pub(super) struct Range {
    next: Option<i32>,
    end: i32,
    characters: bool,
}

fn character(value: &Value) -> Option<u16> {
    use icu_properties::CodePointMapData;
    use icu_properties::props::GeneralCategory;

    // Explicit Char endpoints bypass the string digit test. A string
    // endpoint must be one UTF-16 unit, including a lone surrogate.
    let unit = match value {
        Value::Char(unit) => return Some(*unit),
        Value::String(_) | Value::Utf16(_) => value.code_unit().ok()?,
        _ => return None,
    };
    let digit = char::from_u32(u32::from(unit)).is_some_and(|c| {
        CodePointMapData::<GeneralCategory>::new().get(c) == GeneralCategory::DecimalNumber
    });
    (!digit).then_some(unit)
}

fn integer(frame: &Frame<'_>, value: &Value, span: Span) -> Result<i32, Error> {
    let overflow = || Error::Invocation {
        span,
        id: "System.OverflowException",
        message: "Value was either too large or too small for an Int32.".into(),
    };
    let decoded;
    let text = match value {
        Value::String(s) => s.as_ref(),
        Value::Utf16(units) => {
            decoded = String::from_utf16_lossy(units);
            &decoded
        }
        Value::Object(_) | Value::BigInteger(_) => {
            let ty = members::type_name(frame, value, span)?;
            return Err(Error::Invocation {
                span,
                id: "System.InvalidCastException",
                message: format!(
                    "Unable to cast object of type '{ty}' to type 'System.IConvertible'."
                ),
            });
        }
        Value::Double(n) if !n.is_finite() => return Err(overflow()),
        Value::Single(n) if !n.is_finite() => return Err(overflow()),
        _ => {
            let number = data::integer(value).ok_or(Error::Unsupported(span))?;
            return i32::try_from(number).map_err(|_| overflow());
        }
    };
    let invalid = || Error::Invocation {
        span,
        id: "System.FormatException",
        message: format!("The input string '{text}' was not in a correct format."),
    };
    // Int32.Parse permits only the ASCII NumberStyles.Integer whitespace.
    let number = text.trim_matches(|c| matches!(c, ' ' | '\t'..='\r'));
    let digits = number.strip_prefix(['+', '-']).unwrap_or(number);
    if !digits.bytes().all(|b| b.is_ascii_digit()) {
        return Err(invalid());
    }
    number
        .parse()
        .map_err(|e: std::num::ParseIntError| match e.kind() {
            IntErrorKind::PosOverflow | IntErrorKind::NegOverflow => overflow(),
            _ => invalid(),
        })
}

impl Range {
    pub(super) fn new(frame: &Frame<'_>, a: &Value, b: &Value, span: Span) -> Result<Self, Error> {
        let (start, end, characters) = match (character(a), character(b)) {
            (Some(a), Some(b)) => (i32::from(a), i32::from(b), true),
            _ => (integer(frame, a, span)?, integer(frame, b, span)?, false),
        };
        Ok(Self {
            next: Some(start),
            end,
            characters,
        })
    }

    pub(super) fn materialize(self, frame: &Frame<'_>, span: Span) -> Result<Vec<Value>, Error> {
        let len = self.next.map_or(0, |start| {
            (start.abs_diff(self.end) as usize).saturating_add(1)
        });
        limits::array::<Value>(frame, len, span)?;
        let mut values = Vec::new();
        values
            .try_reserve_exact(len)
            .map_err(|_| Error::Unsupported(span))?;
        values.extend(self);
        Ok(values)
    }
}

impl Iterator for Range {
    type Item = Value;
    fn next(&mut self) -> Option<Value> {
        let n = self.next?;
        self.next = match n.cmp(&self.end) {
            std::cmp::Ordering::Equal => None,
            std::cmp::Ordering::Less => Some(n + 1),
            std::cmp::Ordering::Greater => Some(n - 1),
        };
        Some(if self.characters {
            Value::Char(n as u16)
        } else {
            Value::Int32(n)
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn raw_utf16_endpoints_distinguish_digits_from_other_numbers() {
        let raw = |c: char| Value::Utf16(vec![c as u16].into());
        let span = Span::default();
        let mut session = Session::default();
        let frame = session.frame();
        for digit in ['١', '１'] {
            assert!(matches!(
                Range::new(&frame, &raw(digit), &raw(digit), span),
                Err(Error::Invocation {
                    id: "System.FormatException",
                    ..
                })
            ));
        }
        assert_eq!(
            Range::new(&frame, &raw('2'), &raw('1'), span)
                .unwrap()
                .collect::<Vec<_>>(),
            [2, 1].map(Value::Int32)
        );
        assert_eq!(
            Range::new(&frame, &raw('²'), &raw('³'), span)
                .unwrap()
                .collect::<Vec<_>>(),
            [0xb2, 0xb3].map(Value::Char)
        );
        assert_eq!(character(&Value::Utf16(vec![0xd800].into())), Some(0xd800));
    }
}
