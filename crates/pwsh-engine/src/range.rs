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

fn integer(value: &Value, span: Span) -> Result<i32, Error> {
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
        _ => {
            let number = data::integer(value).ok_or(Error::Unsupported(span))?;
            return i32::try_from(number).map_err(|_| overflow());
        }
    };
    text.trim()
        .parse()
        .map_err(|e: std::num::ParseIntError| match e.kind() {
            IntErrorKind::PosOverflow | IntErrorKind::NegOverflow => overflow(),
            _ => Error::Invocation {
                span,
                id: "System.FormatException",
                message: format!("The input string '{text}' was not in a correct format."),
            },
        })
}

impl Range {
    pub(super) fn new(a: &Value, b: &Value, span: Span) -> Result<Self, Error> {
        let (start, end, characters) = match (character(a), character(b)) {
            (Some(a), Some(b)) => (i32::from(a), i32::from(b), true),
            _ => (integer(a, span)?, integer(b, span)?, false),
        };
        Ok(Self {
            next: Some(start),
            end,
            characters,
        })
    }

    pub(super) fn materialize(self, span: Span) -> Result<Vec<Value>, Error> {
        if self
            .next
            .is_some_and(|start| start.abs_diff(self.end) as usize >= data::MAX_ARRAY_ITEMS)
        {
            return Err(Error::Unsupported(span));
        }
        Ok(self.collect())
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
        for digit in ['١', '１'] {
            assert!(matches!(
                Range::new(&raw(digit), &raw(digit), span),
                Err(Error::Invocation {
                    id: "System.FormatException",
                    ..
                })
            ));
        }
        assert_eq!(
            Range::new(&raw('2'), &raw('1'), span)
                .unwrap()
                .collect::<Vec<_>>(),
            [2, 1].map(Value::Int32)
        );
        assert_eq!(
            Range::new(&raw('²'), &raw('³'), span)
                .unwrap()
                .collect::<Vec<_>>(),
            [0xb2, 0xb3].map(Value::Char)
        );
        assert_eq!(character(&Value::Utf16(vec![0xd800].into())), Some(0xd800));
    }
}
