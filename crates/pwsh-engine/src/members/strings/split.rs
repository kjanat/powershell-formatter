use super::*;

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

enum Separators {
    Whitespace,
    Chars(Vec<u16>),
    Strings(Vec<Vec<u16>>),
}

impl Separators {
    fn width(&self, tail: &[u16]) -> usize {
        match self {
            Self::Whitespace => usize::from(whitespace(tail[0])),
            Self::Chars(chars) => usize::from(chars.contains(&tail[0])),
            Self::Strings(strings) => strings
                .iter()
                .find(|s| !s.is_empty() && tail.starts_with(s))
                .map_or(0, Vec::len),
        }
    }
}

impl Call<'_> {
    pub(super) fn trim(&self, frame: &Frame<'_>) -> Result<Value> {
        let left = self.method != "TrimEnd";
        let right = self.method != "TrimStart";
        let chars = match self.args {
            [] => vec![],
            [Value::Boolean(_)] => return Err(self.ambiguous()),
            [Value::Rune(c)] => {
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
            [Value::Object(_) | Value::Utf16(_) | Value::String(_) | Value::Null] => {
                self.char_array(frame, 0, "trimChars")?
            }
            [v] => vec![self.unit(v, 0, "trimChar")?],
            args => args
                .iter()
                .enumerate()
                .map(|(i, v)| self.unit(v, i, "trimChars"))
                .collect::<Result<_>>()?,
        };
        let units = self.text;
        from_units(trim_slice(units, left, right, &chars), self.span)
    }

    fn split_args(&self, frame: &mut Frame<'_>) -> Result<(Separators, usize, i32)> {
        let args = self.args;
        let mut count = usize::MAX;
        let mut flags = 0;
        if args.is_empty() {
            return Ok((Separators::Whitespace, count, flags));
        }
        if args.len() > 3 || args.iter().all(|arg| matches!(arg, Value::Char(_))) {
            let chars = args
                .iter()
                .enumerate()
                .map(|(i, v)| self.unit(v, i, "separator"))
                .collect::<Result<_>>()?;
            return Ok((Separators::Chars(chars), count, flags));
        }
        if matches!(
            args,
            [Value::Null, _, _] | [Value::String(_), Value::Char(_)] | [Value::Boolean(_)]
        ) {
            return Err(self.ambiguous());
        }
        // With only one argument, String[] binds to the String overload
        // through PowerShell's normal conversion of an array to text.
        let mut string_array = false;
        let separator = match &args[0] {
            Value::Null => Separators::Whitespace,
            Value::Object(h)
                if let Ok(Object::Array(a)) = frame.inspect(*h)
                    && a.has_type("Char[]") =>
            {
                if a.is_empty() {
                    Separators::Whitespace
                } else {
                    Separators::Chars(self.char_array(frame, 0, "separator")?)
                }
            }
            Value::Object(h)
                if args.len() > 1
                    && let Ok(Object::Array(a)) = frame.inspect(*h)
                    && a.has_type("String[]") =>
            {
                string_array = true;
                if a.is_empty() {
                    Separators::Whitespace
                } else {
                    Separators::Strings(
                        a.iter()
                            .filter_map(|v| match v {
                                Value::String(s) => Some(s.encode_utf16().collect()),
                                Value::Utf16(u) => Some(u.to_vec()),
                                _ => None,
                            })
                            .collect(),
                    )
                }
            }
            Value::String(_) | Value::Utf16(_) | Value::Object(_) | Value::Rune(_) => {
                Separators::Strings(vec![self.string_arg(frame, 0)?])
            }
            v => Separators::Chars(vec![self.unit(v, 0, "separator")?]),
        };
        if args.len() == 2
            && (string_array || matches!(args[1], Value::Enum("StringSplitOptions", _)))
        {
            flags = self.enumeration(1, "StringSplitOptions")?;
        } else if args.len() >= 2 {
            let n = self.int(1, "count")?;
            if args.len() == 3 && args[2] != Value::Null {
                flags = self.enumeration(2, "StringSplitOptions")?
            }
            count = self.nonnegative(n, "count")?;
        }
        Ok((separator, count, flags))
    }

    pub(super) fn split(&self, frame: &mut Frame<'_>) -> Result<Value> {
        let (separator, count, flags) = self.split_args(frame)?;
        let remove_empty = flags & 1 != 0;
        let trim = flags & 2 != 0;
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
