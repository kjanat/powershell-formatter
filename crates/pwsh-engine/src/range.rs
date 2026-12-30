//! The output stream and value-producing expressions use the same iterator.
use super::*;
use std::num::IntErrorKind;

pub(super) struct Range {
    next: Option<i32>,
    end: i32,
    characters: bool,
}

fn character(value: &Value) -> Option<u16> {
    match value {
        Value::Char(unit) => Some(*unit),
        Value::String(text) => {
            let mut chars = text.chars();
            let c = chars.next()?;
            if chars.next().is_some() || c.is_ascii_digit() {
                return None;
            }
            u16::try_from(c).ok()
        }
        Value::Utf16(units) => match units.as_ref() {
            [unit] if !(48..=57).contains(unit) => Some(*unit),
            _ => None,
        },
        _ => None,
    }
}

fn integer(value: &Value, span: Span) -> Result<i32, Error> {
    let overflow = || Error::Invocation {
        span,
        id: "System.OverflowException",
        message: "Value was either too large or too small for an Int32.".into(),
    };
    if let Value::String(text) = value {
        return text
            .trim()
            .parse()
            .map_err(|e: std::num::ParseIntError| match e.kind() {
                IntErrorKind::PosOverflow | IntErrorKind::NegOverflow => overflow(),
                _ => Error::Invocation {
                    span,
                    id: "System.FormatException",
                    message: format!("The input string '{text}' was not in a correct format."),
                },
            });
    }
    let number = data::integer(value).ok_or(Error::Unsupported(span))?;
    i32::try_from(number).map_err(|_| overflow())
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
