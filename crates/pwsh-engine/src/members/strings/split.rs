use super::*;
use crate::members::catalog::Operation as Op;
use pwsh_runtime::enums::StringSplitOptions;

fn whitespace(unit: u16) -> bool {
    char::from_u32(u32::from(unit)).is_some_and(char::is_whitespace)
}

fn trim_slice<'a>(mut units: &'a [u16], left: bool, right: bool, chars: &[u16]) -> &'a [u16] {
    let matches = |c| {
        if chars.is_empty() {
            whitespace(c)
        } else {
            chars.contains(&c)
        }
    };
    if left {
        while let Some((&c, tail)) = units.split_first()
            && matches(c)
        {
            units = tail;
        }
    }
    if right {
        while let Some((&c, head)) = units.split_last()
            && matches(c)
        {
            units = head;
        }
    }
    units
}

enum Separators<'a> {
    Whitespace,
    Chars(Utf16<'a>),
    Pattern(Utf16<'a>),
    Strings(Vec<Utf16<'a>>),
}

impl Separators<'_> {
    fn width(&self, tail: &[u16]) -> usize {
        match self {
            Self::Whitespace => usize::from(whitespace(tail[0])),
            Self::Chars(chars) => usize::from(chars.contains(&tail[0])),
            Self::Pattern(pattern) => {
                if tail.starts_with(pattern) {
                    pattern.len()
                } else {
                    0
                }
            }
            Self::Strings(strings) => strings
                .iter()
                .find(|s| !s.is_empty() && tail.starts_with(s))
                .map_or(0, |s| s.len()),
        }
    }
}

impl Call<'_> {
    pub(super) fn trim(&self, frame: &Frame<'_>) -> Result<Value> {
        let left = self.method != Op::TrimEnd;
        let right = self.method != Op::TrimStart;
        let chars = match self.args {
            [] => Utf16::Borrowed(&[]),
            [_] if self.overload.params == [Param::Rune] => {
                let c = self.rune(frame, 0, "trimRune")?;
                let mut s = self.text;
                let mut buf = [0; 2];
                let pattern: &[u16] = c.encode_utf16(&mut buf);
                if left {
                    while let Some(tail) = s.strip_prefix(pattern) {
                        s = tail
                    }
                }
                if right {
                    while let Some(head) = s.strip_suffix(pattern) {
                        s = head
                    }
                }
                return from_units(s, self.span);
            }
            [_] if matches!(self.overload.params, [Param::CharArray | Param::ReadChars]) => {
                self.char_array(frame, 0, "trimChars")?
            }
            [v] => Utf16::unit(self.unit(v, 0, "trimChar")?),
            args => args
                .iter()
                .enumerate()
                .map(|(i, v)| self.unit(v, i, "trimChars"))
                .collect::<Result<_>>()?,
        };
        let units = self.text;
        from_units(trim_slice(units, left, right, &chars), self.span)
    }

    fn split_args(
        &self,
        frame: &mut Frame<'_>,
    ) -> Result<(Separators<'_>, usize, StringSplitOptions)> {
        let args = self.args;
        let mut count = usize::MAX;
        let mut flags = StringSplitOptions::NONE;
        if args.is_empty() {
            return Ok((Separators::Whitespace, count, flags));
        }
        if self.overload.variadic && (args.len() > 1 || matches!(args[0], Value::Char(_))) {
            let chars = args
                .iter()
                .enumerate()
                .map(|(i, v)| self.unit(v, i, "separator"))
                .collect::<Result<_>>()?;
            return Ok((Separators::Chars(chars), count, flags));
        }
        // A single String[] can bind to String through normal PowerShell
        // text conversion. The String[] overload preserves each delimiter.
        let separator = match (self.overload.params.first(), &args[0]) {
            (_, Value::Null) => Separators::Whitespace,
            (Some(Param::Rune), _) => {
                Separators::Pattern(Utf16::rune(self.rune(frame, 0, "separator")?))
            }
            (Some(Param::Char), v) => {
                Separators::Chars(Utf16::unit(self.unit(v, 0, "separator")?))
            }
            (Some(Param::CharArray | Param::ReadChars), _) => {
                let chars = self.char_array(frame, 0, "separator")?;
                if chars.is_empty() {
                    Separators::Whitespace
                } else {
                    Separators::Chars(chars)
                }
            }
            (Some(Param::StringArray), Value::Object(h))
                if let Ok(Object::Array(a)) = frame.inspect(*h)
                    && a.has_type("String[]") =>
            {
                if a.is_empty() {
                    Separators::Whitespace
                } else {
                    Separators::Strings(
                        a.iter()
                            .filter_map(|v| match v {
                                Value::String(s) => Some(Utf16::encode(s)),
                                Value::Utf16(u) => Some(Utf16::Shared(u.clone())),
                                _ => None,
                            })
                            .collect(),
                    )
                }
            }
            (_, Value::NullString) => Separators::Strings(Vec::new()),
            _ => Separators::Pattern(self.string_arg(frame, 0)?),
        };
        if args.len() == 2 && self.overload.params.get(1) == Some(&Param::StringSplitOptions) {
            flags = self.enumeration(frame, 1)?;
        } else if args.len() >= 2 {
            let n = self.int(1, "count")?;
            if args.len() == 3 && args[2] != Value::Null {
                flags = self.enumeration(frame, 2)?
            }
            count = self.nonnegative(n, "count")?;
        }
        Ok((separator, count, flags))
    }

    pub(super) fn split(&self, frame: &mut Frame<'_>) -> Result<Value> {
        let (separator, count, flags) = self.split_args(frame)?;
        let remove_empty = flags.contains(StringSplitOptions::REMOVE_EMPTY_ENTRIES);
        let trim = flags.contains(StringSplitOptions::TRIM_ENTRIES);
        let units = self.text;
        let mut parts = Vec::new();
        let mut start = 0;
        let mut i = 0;
        // Count limits returned fields. After consuming count-1 fields,
        // skip empty fields only, then preserve all subsequent separators.
        while i < units.len() && count > 1 {
            let width = separator.width(&units[i..]);
            if width == 0 {
                i += 1;
                continue;
            }
            let token = trim_slice(&units[start..i], trim, trim, &[]);
            if !(remove_empty && token.is_empty()) {
                if parts.len() == count - 1 {
                    break;
                }
                if parts.len() >= data::MAX_ARRAY_ITEMS {
                    return Err(Error::Unsupported(self.span));
                }
                parts.push(from_units(token, self.span)?);
            }
            i += width;
            start = i;
        }
        let tail = trim_slice(&units[start..], trim, trim, &[]);
        if count > 0 && !(remove_empty && tail.is_empty()) {
            parts.push(from_units(tail, self.span)?);
        }
        frame
            .typed_array("String", vec![parts.len()], parts)
            .map(Value::Object)
            .map_err(|_| Error::Unsupported(self.span))
    }
}
