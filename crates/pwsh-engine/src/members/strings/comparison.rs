use super::*;
use crate::members::catalog::Operation as Op;
use pwsh_runtime::Collator;
use pwsh_runtime::enums::StringComparison;
use std::cmp::Ordering;
use std::hash::BuildHasher;
use std::hash::Hash;
use std::hash::Hasher;
use std::hash::RandomState;
use std::ops::Range;
use std::sync::LazyLock;
use unicode_normalization::char::canonical_combining_class;

pub(crate) fn compare_strings(left: &str, right: &str, comparison: StringComparison) -> Ordering {
    Mode::new(comparison, None).compare(&Utf16::encode(left), &Utf16::encode(right))
}

// Structural array comparisons expose the actual difference between
// the first unequal ordinal code units, even for malformed UTF-16.
pub(crate) fn compare_collection_strings(
    left: &Value,
    right: &Value,
    comparison: StringComparison,
) -> Option<i32> {
    Mode::new(comparison, None).compare_values(left, right)
}

impl Mode {
    pub(in crate::members) fn from_comparer(comparer: &pwsh_runtime::StringComparer) -> Self {
        if comparer.mode().ordinal() {
            Self::new(comparer.mode(), None)
        } else {
            Self::Culture(Box::new(
                Collator::with_options(comparer.culture(), comparer.options())
                    .expect("validated culture comparer"),
            ))
        }
    }

    pub(in crate::members) fn compare_values(&self, left: &Value, right: &Value) -> Option<i32> {
        fn ordinal(left: &[u16], right: &[u16]) -> i32 {
            left.iter()
                .zip(right)
                .find_map(|(&a, &b)| (a != b).then(|| i32::from(a) - i32::from(b)))
                .unwrap_or_else(|| left.len() as i32 - right.len() as i32)
        }
        let left = Utf16::string(left)?;
        let right = Utf16::string(right)?;
        Some(match self {
            Mode::Ordinal => ordinal(&left, &right),
            Mode::Folded => ordinal(&fold(&left), &fold(&right)),
            mode => mode.compare(&left, &right) as i32,
        })
    }
}
pub(in crate::members) enum Mode {
    Ordinal,
    Folded,
    Culture(Box<Collator>),
}

// Ordinary ASCII characters always contribute to collation. Let the active
// collator decide for control characters and non-ASCII scalars.
fn ignorable(collator: &Collator, c: char) -> bool {
    (!c.is_ascii() || c.is_ascii_control())
        && collator
            .compare_utf16(c.encode_utf16(&mut [0; 2]), &[])
            .is_eq()
}

fn fold(units: &[u16]) -> Buffer {
    let mut result = Buffer::with_capacity(units.len());
    for code in char::decode_utf16(units.iter().copied()) {
        match code {
            Ok(c) => result
                .extend_from_slice(pwsh_runtime::ordinal_uppercase(c).encode_utf16(&mut [0; 2])),
            Err(e) => result.push(e.unpaired_surrogate()),
        }
    }
    result
}

impl Mode {
    fn new(comparison: StringComparison, culture: Option<&str>) -> Self {
        if comparison == StringComparison::Ordinal {
            return Self::Ordinal;
        }
        if comparison == StringComparison::OrdinalIgnoreCase {
            return Self::Folded;
        }
        let current;
        let name = match culture {
            Some(name) => name,
            None if comparison.current() => {
                current = pwsh_runtime::current_culture();
                current.as_ref()
            }
            None => "und",
        };
        let collator =
            Collator::new(name, comparison.ignore_case()).expect("compiled ICU root locale");
        Self::Culture(Box::new(collator))
    }

    pub(in crate::members) fn compare(&self, left: &[u16], right: &[u16]) -> Ordering {
        match self {
            Self::Ordinal => left.cmp(right),
            Self::Folded => fold(left).cmp(&fold(right)),
            Self::Culture(c) => c.compare_utf16(left, right),
        }
    }

    pub(in crate::members) fn hash(&self, units: &[u16]) -> i32 {
        // String hashes are stable within a process only.
        static SEED: LazyLock<RandomState> = LazyLock::new(RandomState::new);
        let mut hash = SEED.build_hasher();
        match self {
            Self::Ordinal => units.hash(&mut hash),
            Self::Folded => fold(units).hash(&mut hash),
            Self::Culture(c) => {
                c.sort_key(units).hash(&mut hash);
            }
        }
        hash.finish() as i32
    }

    fn find(&self, text: &[u16], pattern: &[u16], reverse: bool) -> Result<Option<Range<usize>>> {
        if self.compare(pattern, &[]).is_eq() {
            let at = if reverse { text.len() } else { 0 };
            return Ok(Some(at..at));
        }
        let mut found = None;
        self.visit_matches(text, pattern, |range| {
            found = Some(range);
            Ok(reverse)
        })?;
        Ok(found)
    }

    // Visit overlapping UTF-16 ranges, preserving the original extent of
    // composed and decomposed text. Returning false stops at the first hit.
    fn visit_matches(
        &self,
        text: &[u16],
        pattern: &[u16],
        mut visit: impl FnMut(Range<usize>) -> Result<bool>,
    ) -> Result<()> {
        let mut fixed = |text: &[u16], query: &[u16]| {
            for (i, candidate) in text.windows(query.len()).enumerate() {
                if candidate == query && !visit(i..i + query.len())? {
                    break;
                }
            }
            Ok(())
        };
        let collator = match self {
            Self::Ordinal => return fixed(text, pattern),
            Self::Folded => return fixed(&fold(text), &fold(pattern)),
            Self::Culture(c) => c,
        };
        // Use decomposed base characters for candidate boundaries, retaining
        // combining marks on their base and skipping ignorable characters.
        // ICU checks the original slices for case, accents and locale rules.
        let spans = |units: &[u16]| {
            let mut list = Vec::new();
            let mut pos = 0;
            for code in char::decode_utf16(units.iter().copied()) {
                let start = pos;
                match code {
                    Ok(c) => {
                        pos += c.len_utf16();
                        if canonical_combining_class(c) != 0
                            && let Some((_, end, _)) = list.last_mut()
                        {
                            *end = pos;
                            continue;
                        }
                        if !c.is_ascii_control() && c.is_ascii() {
                            list.push((start, pos, 1));
                            continue;
                        }
                        if ignorable(collator, c) {
                            continue;
                        }
                        let weight = std::iter::once(c)
                            .nfkd()
                            .filter(|c| canonical_combining_class(*c) == 0)
                            .count()
                            .max(1);
                        list.push((start, pos, weight));
                    }
                    Err(_) => {
                        pos += 1;
                        list.push((start, pos, 1))
                    }
                }
            }
            list
        };
        let target: usize = spans(pattern).iter().map(|(_, _, weight)| weight).sum();
        if target == 0 {
            return Ok(());
        }
        let spans = spans(text);
        let mut left = 0;
        let mut total = 0;
        for &(_, end, n) in &spans {
            total += n;
            while total > target {
                total -= spans[left].2;
                left += 1;
            }
            if total == target {
                let first = spans[left].0;
                if self.compare(&text[first..end], pattern).is_eq() && !visit(first..end)? {
                    break;
                }
            }
        }
        Ok(())
    }
}

impl Call<'_> {
    fn mode(&self, frame: &mut Frame<'_>, at: usize, default: StringComparison) -> Result<Mode> {
        let trailing = &self.args[at..];
        Ok(match trailing {
            [] => Mode::new(default, None),
            [_] => Mode::new(self.enumeration::<StringComparison>(frame, at)?, None),
            [_, _] => Mode::new(
                if self.boolean(frame, at)? {
                    StringComparison::CurrentCultureIgnoreCase
                } else {
                    StringComparison::CurrentCulture
                },
                Some(&self.culture(at + 1)?),
            ),
            _ => return Err(self.no_overload()),
        })
    }

    pub(super) fn compare(&self, frame: &mut Frame<'_>) -> Result<Value> {
        let text = self.text;
        match self.method {
            Op::CompareTo => {
                return Ok(Value::Int32(match &self.args[0] {
                    Value::Null | Value::NullString => 1,
                    Value::String(_) | Value::Utf16(_) => {
                        Mode::new(StringComparison::CurrentCulture, None)
                            .compare(text, &self.string_arg(frame, 0)?)
                            as i32
                    }
                    _ => {
                        return Err((self.exception)(
                            "ArgumentException",
                            "Object must be of type String.".into(),
                        ));
                    }
                }));
            }
            Op::GetHashCode => {
                return Ok(Value::Int32(
                    self.mode(frame, 0, StringComparison::Ordinal)?
                        .hash(self.text),
                ));
            }
            Op::Equals if self.args.len() == 1 => {
                return Ok(Value::Boolean(
                    matches!(&self.args[0], Value::String(_) | Value::Utf16(_))
                        && &*self.string_arg(frame, 0)? == text,
                ));
            }
            Op::Equals => {
                // The two-argument overload binds String. PowerShell converts
                // $null to "", but NullString.Value passes a real CLR null.
                let mode = self.mode(frame, 1, StringComparison::Ordinal)?;
                if self.args[0] == Value::NullString {
                    return Ok(Value::Boolean(false));
                }
                let rhs = self.string_arg(frame, 0)?;
                return Ok(Value::Boolean(mode.compare(text, &rhs).is_eq()));
            }
            Op::Replace => return self.replace(frame, text),
            _ => {}
        }
        let any = matches!(self.method, Op::IndexOfAny | Op::LastIndexOfAny);
        let character = matches!(
            self.overload.params.first(),
            Some(Param::Char | Param::Rune)
        );
        // Parameter conversion precedes the method's null check.
        let query = |frame: &mut Frame<'_>| {
            if self.args[0] == Value::NullString && !any {
                Err(self.null_argument("value"))
            } else if any {
                if self.args[0] == Value::Null {
                    return Err(self.null_argument("anyOf"));
                }
                self.char_array(frame, 0, "anyOf")
            } else if self.overload.params.first() == Some(&Param::Rune) {
                Ok(Utf16::rune(self.rune(frame, 0, "value")?))
            } else if character {
                Ok(Utf16::unit(self.unit(&self.args[0], 0, "value")?))
            } else {
                self.string_arg(frame, 0)
            }
        };
        if matches!(self.method, Op::StartsWith | Op::EndsWith | Op::Contains) {
            let default = if character || self.method == Op::Contains {
                StringComparison::Ordinal
            } else {
                StringComparison::CurrentCulture
            };
            let mode = self.mode(frame, 1, default)?;
            let found = mode.find(text, &query(frame)?, self.method == Op::EndsWith)?;
            return Ok(Value::Boolean(match self.method {
                Op::StartsWith => {
                    found.is_some_and(|r| mode.compare(&text[..r.start], &[]).is_eq())
                }
                Op::EndsWith => found.is_some_and(|r| mode.compare(&text[r.end..], &[]).is_eq()),
                _ => found.is_some(),
            }));
        }
        let reverse = matches!(self.method, Op::LastIndexOf | Op::LastIndexOfAny);
        let has_mode = self.overload.params.last() == Some(&Param::StringComparison);
        let params = self.args.len() - usize::from(has_mode);
        let start = if params >= 2 {
            self.int(1, "startIndex")?
        } else if reverse {
            text.len() as i32 - 1
        } else {
            0
        };
        let count = if params >= 3 {
            Some(self.int(2, "count")?)
        } else {
            None
        };
        let mode = self.mode(
            frame,
            params,
            if character || any {
                StringComparison::Ordinal
            } else {
                StringComparison::CurrentCulture
            },
        )?;
        let query = query(frame)?;
        let char_only = any || (character && !has_mode);
        if reverse && char_only && text.is_empty() {
            return Ok(Value::Int32(-1));
        }
        let range = self.search_range(text.len(), start, count, reverse, char_only)?;
        let part = &text[range.clone()];
        let pos = if any {
            if reverse {
                part.iter().rposition(|c| query.contains(c))
            } else {
                part.iter().position(|c| query.contains(c))
            }
        } else {
            mode.find(part, &query, reverse)?.map(|r| r.start)
        };
        Ok(Value::Int32(pos.map_or(-1, |i| (range.start + i) as i32)))
    }

    fn search_range(
        &self,
        len: usize,
        start: i32,
        count: Option<i32>,
        reverse: bool,
        char_only: bool,
    ) -> Result<Range<usize>> {
        let bad_count = || {
            self.range("Count must be positive and count must refer to a location within the string/array/collection. (Parameter 'count')")
        };
        if reverse {
            if len == 0 && (-1..=0).contains(&start) {
                return Ok(0..0);
            }
            if start < 0 || start as usize > len || (char_only && start as usize == len) {
                return Err(self.range("Index was out of range. Must be non-negative and less than the size of the collection. (Parameter 'startIndex')"));
            }
            let end = start as usize + 1;
            let n = count.map_or(end, |n| n as usize);
            let from = end.checked_sub(n).ok_or_else(bad_count)?;
            Ok(from.min(len)..end.min(len))
        } else {
            let from = start as usize;
            if from > len {
                return Err(self.range("Index was out of range. Must be non-negative and less than or equal to the size of the collection. (Parameter 'startIndex')"));
            }
            let n = count.map_or(len - from, |n| n as usize);
            if n > len - from {
                return Err(bad_count());
            }
            Ok(from..from + n)
        }
    }

    fn replace(&self, frame: &mut Frame<'_>, text: &[u16]) -> Result<Value> {
        let mode = self.mode(frame, 2, StringComparison::Ordinal)?;
        let (old, new) = match self.args {
            [_, _] if self.overload.params == [Param::Rune, Param::Rune] => (
                Utf16::rune(self.rune(frame, 0, "oldRune")?),
                Utf16::rune(self.rune(frame, 1, "newRune")?),
            ),
            [a, b] if self.overload.params == [Param::Char, Param::Char] => (
                Utf16::unit(self.unit(a, 0, "oldChar")?),
                Utf16::unit(self.unit(b, 1, "newChar")?),
            ),
            _ => {
                if self.args[0] == Value::NullString {
                    return Err(self.null_argument("oldValue"));
                }
                let old = self.string_arg(frame, 0)?;
                let new = if self.args[1] == Value::NullString {
                    Utf16::Borrowed(&[])
                } else {
                    self.string_arg(frame, 1)?
                };
                (old, new)
            }
        };
        if old.is_empty() {
            return Err((self.exception)(
                "ArgumentException",
                "The value cannot be an empty string. (Parameter 'oldValue')".into(),
            ));
        }
        let mut result = Buffer::with_capacity(text.len());
        let mut start = 0;
        mode.visit_matches(text, &old, |found| {
            if found.start < start {
                return Ok(true);
            }
            let len = result
                .len()
                .saturating_add(found.start - start)
                .saturating_add(new.len());
            crate::limits::string(frame, len, self.span)?;
            result.extend_from_slice(&text[start..found.start]);
            result.extend_from_slice(&new);
            start = found.end;
            Ok(true)
        })?;
        crate::limits::string(
            frame,
            result.len().saturating_add(text.len() - start),
            self.span,
        )?;
        result.extend_from_slice(&text[start..]);
        from_units(&result, self.span)
    }
}
