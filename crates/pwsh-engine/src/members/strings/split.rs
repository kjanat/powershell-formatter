use super::*;
use crate::members::catalog::Operation as Op;
use pwsh_runtime::enums::StringSplitOptions;
use std::collections::HashSet;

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
                .find(|s| tail.starts_with(s))
                .map_or(0, |s| s.len()),
        }
    }
}

impl Call<'_> {
    fn variadic_chars(&self, frame: &Frame<'_>, parameter: &str) -> Result<Utf16<'_>> {
        crate::limits::materialized_items::<u16>(frame, self.args.len(), self.span)?;
        self.args
            .iter()
            .enumerate()
            .map(|(i, v)| self.unit(v, i, parameter))
            .collect()
    }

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
                crate::limits::materialized_string(frame, s.len(), self.span)?;
                return from_units(s, self.span);
            }
            [_] if matches!(self.overload.params, [Param::CharArray | Param::ReadChars]) => {
                self.char_array(frame, 0, "trimChars")?
            }
            [v] => Utf16::unit(self.unit(v, 0, "trimChar")?),
            _ => self.variadic_chars(frame, "trimChars")?,
        };
        let units = self.text;
        let trimmed = trim_slice(units, left, right, &chars);
        crate::limits::materialized_string(frame, trimmed.len(), self.span)?;
        from_units(trimmed, self.span)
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
            let chars = self.variadic_chars(frame, "separator")?;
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
                    // The first matching delimiter wins. A later alias
                    // can never win, even with overlapping delimiters.
                    let mut seen = HashSet::new();
                    let mut encoded = HashSet::new();
                    let mut patterns = Vec::new();
                    for arg in a.iter() {
                        let Some(id) = super::enumeration::string_id(arg) else {
                            continue;
                        };
                        if !seen.insert(id) {
                            continue;
                        }
                        match arg {
                            Value::String(s) if !s.is_empty() && encoded.insert(s.as_ref()) => {
                                patterns.push(Utf16::encode(s))
                            }
                            Value::Utf16(u) if !u.is_empty() => {
                                patterns.push(Utf16::Shared(u.clone()))
                            }
                            _ => {}
                        }
                    }
                    Separators::Strings(patterns)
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
        let budget = OutputBudget::new(frame, self.span);
        let mut bytes = pwsh_runtime::Array::allocation_bytes("String", 1, 0);
        budget.bytes(bytes)?;
        // Each token owns a distinct CLR string. Include every previous
        // token until the entire typed array is transferred to the heap.
        let mut append = |parts: &mut Vec<Value>, token: &[u16]| -> Result<()> {
            crate::limits::collection(frame, parts.len() + 1, self.span)?;
            bytes = bytes
                .saturating_add(size_of::<Value>())
                .saturating_add(crate::limits::text_bytes(token.len()));
            budget.bytes(bytes)?;
            parts.push(from_units(token, self.span)?);
            Ok(())
        };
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
                append(&mut parts, token)?;
            }
            i += width;
            start = i;
        }
        let tail = trim_slice(&units[start..], trim, trim, &[]);
        if count > 0 && !(remove_empty && tail.is_empty()) {
            append(&mut parts, tail)?;
        }
        frame
            .typed_array("String", vec![parts.len()], parts)
            .map(Value::Object)
            .map_err(|_| Error::Unsupported(self.span))
    }
}
