//! Windows National Language Support, used when the host selects NLS.
//! Comparison and sort-key generation share the same locale and NLS flags.
use crate::Options;
use crate::Strength;
use std::cmp::Ordering;
use std::ptr::null;
use std::ptr::null_mut;
use windows_sys::Win32::Globalization as nls;

fn locale_name(name: &str) -> Option<Vec<u16>> {
    // The ICU root locale is the Windows invariant locale.
    let name = if name == "und" { "" } else { name };
    if name.contains('\0') {
        return None;
    }
    Some(name.encode_utf16().chain([0]).collect())
}

fn map_case(c: char, flags: u32) -> Option<char> {
    let mut input = [0; 2];
    let units = c.encode_utf16(&mut input);
    let mut output = [0; 2];
    // SAFETY: LCMapStringEx reads one encoded scalar and writes at most two
    // UTF-16 units to a separate buffer. Both lengths are in code units.
    let count = unsafe {
        nls::LCMapStringEx(
            nls::LOCALE_NAME_INVARIANT,
            flags,
            units.as_ptr(),
            units.len() as i32,
            output.as_mut_ptr(),
            output.len() as i32,
            null(),
            null(),
            0,
        )
    };
    let mapped = output.get(..usize::try_from(count).ok()?)?;
    let mut chars = char::decode_utf16(mapped.iter().copied());
    let scalar = chars.next()?.ok()?;
    // An expanding mapping cannot be represented by Char.ToUpper/ToLower.
    Some(if chars.next().is_none() { scalar } else { c })
}

pub fn upper(c: char) -> Option<char> {
    map_case(c, nls::LCMAP_UPPERCASE)
}

pub fn lower(c: char) -> Option<char> {
    map_case(c, nls::LCMAP_LOWERCASE)
}

/// TextInfo uses the complete locale-specific mapping on Windows NLS.
/// The CLR string casing API preserves UTF-16 length.
pub fn change_case(name: &str, input: &[u16], upper: bool) -> Option<Vec<u16>> {
    if input.is_empty() {
        return Some(Vec::new());
    }
    let locale = locale_name(name)?;
    let mut flags = if upper {
        nls::LCMAP_UPPERCASE
    } else {
        nls::LCMAP_LOWERCASE
    };
    if !name.is_empty() {
        flags |= nls::LCMAP_LINGUISTIC_CASING;
    }
    let count = length(input.len());
    let mut output = vec![0; input.len()];
    // SAFETY: Locale is terminated. The input and output are disjoint,
    // and count is the capacity of each buffer in UTF-16 units.
    let written = unsafe {
        nls::LCMapStringEx(
            locale.as_ptr(),
            flags,
            input.as_ptr(),
            count,
            output.as_mut_ptr(),
            count,
            null(),
            null(),
            0,
        )
    };
    (written == count).then_some(output)
}

pub struct Collator {
    locale: Vec<u16>,
    flags: u32,
}

impl Collator {
    pub fn new(name: &str, options: Options) -> Option<Self> {
        let locale = locale_name(name)?;
        // CompareInfo.GetNativeCompareFlags requests linguistic casing even
        // when the caller hasn't asked to ignore case.
        let mut flags = nls::NORM_LINGUISTIC_CASING;
        if options.strength != Strength::Tertiary && !options.case_level {
            flags |= nls::NORM_IGNORECASE;
        }
        if options.strength == Strength::Primary {
            flags |= nls::NORM_IGNORENONSPACE;
        }
        if options.ignore_width {
            flags |= nls::NORM_IGNOREWIDTH;
        }
        if options.ignore_kana {
            flags |= nls::NORM_IGNOREKANATYPE;
        }
        if options.ignore_symbols {
            flags |= nls::NORM_IGNORESYMBOLS;
        }
        if options.numeric {
            flags |= nls::SORT_DIGITSASNUMBERS;
        }
        if options.string_sort {
            flags |= nls::SORT_STRINGSORT;
        }
        let result = Self { locale, flags };
        // Validate the locale and the chosen flags together before a dictionary
        // can store any fingerprints. Some Windows versions lack newer flags.
        result.key_length(&[b'a' as u16])?;
        Some(result)
    }

    pub fn compare(&self, left: &[u16], right: &[u16]) -> Ordering {
        // Windows may dereference the first unit even for zero-length spans.
        static EMPTY: [u16; 1] = [0];
        let input = |units: &[u16]| {
            if units.is_empty() {
                EMPTY.as_ptr()
            } else {
                units.as_ptr()
            }
        };
        // SAFETY: Both strings remain readable for the explicit counts. The
        // empty-string sentinel and the terminated locale are also readable.
        let result = unsafe {
            nls::CompareStringEx(
                self.locale.as_ptr(),
                self.flags,
                input(left),
                length(left.len()),
                input(right),
                length(right.len()),
                null(),
                null(),
                0,
            )
        };
        match result {
            nls::CSTR_EQUAL => Ordering::Equal,
            nls::CSTR_LESS_THAN => Ordering::Less,
            nls::CSTR_GREATER_THAN => Ordering::Greater,
            _ => self.sort_key(left).cmp(&self.sort_key(right)),
        }
    }

    fn key_length(&self, text: &[u16]) -> Option<i32> {
        let (input, count) = key_input(text);
        // SAFETY: The input has count units, or is a terminated empty string
        // when count is -1. A null output and zero size query the byte count.
        let size = unsafe {
            nls::LCMapStringEx(
                self.locale.as_ptr(),
                self.flags | nls::LCMAP_SORTKEY,
                input.as_ptr(),
                count,
                null_mut(),
                0,
                null(),
                null(),
                0,
            )
        };
        (size > 0).then_some(size)
    }

    pub fn sort_key(&self, text: &[u16]) -> Vec<u8> {
        let (input, count) = key_input(text);
        let size = self.key_length(text).expect("NLS sort key length");
        let mut key = vec![0u8; size as usize];
        // SAFETY: LCMAP_SORTKEY makes the output an opaque byte buffer,
        // despite the PWSTR declaration. The size is in bytes, not UChars.
        let written = unsafe {
            nls::LCMapStringEx(
                self.locale.as_ptr(),
                self.flags | nls::LCMAP_SORTKEY,
                input.as_ptr(),
                count,
                key.as_mut_ptr().cast(),
                size,
                null(),
                null(),
                0,
            )
        };
        assert_eq!(written, size, "NLS sort key size changed");
        key
    }
}

// LCMapStringEx rejects a count of zero. Preserve embedded NULs in
// every non-empty input by passing the actual UTF-16 length.
fn key_input(text: &[u16]) -> (&[u16], i32) {
    if text.is_empty() {
        (&[0u16], -1)
    } else {
        (text, length(text.len()))
    }
}

fn length(n: usize) -> i32 {
    n.try_into().expect("NLS inputs must fit a CLR string")
}

// Win32 escapes a literal quote inside quotes by doubling it. DateTime
// patterns use backslash escapes for both quotes and literal backslashes.
fn date_pattern(raw: &str) -> String {
    let mut pattern = String::with_capacity(raw.len());
    let mut quoted = false;
    let mut chars = raw.chars().peekable();
    while let Some(c) = chars.next() {
        match c {
            '\'' if quoted && chars.next_if_eq(&'\'').is_some() => pattern.push('\\'),
            '\'' => quoted = !quoted,
            '\\' => pattern.push('\\'),
            _ => {}
        }
        pattern.push(c);
    }
    pattern
}

/// Enumerate the active calendar's short dates. Only when requested, put
/// the user's preferred pattern first, retaining any two-digit year.
pub fn date_patterns(name: &str, use_overrides: bool) -> Option<Vec<String>> {
    let locale = locale_name(name)?;
    let flags = if use_overrides {
        0
    } else {
        nls::LOCALE_NOUSEROVERRIDE
    };
    let mut calendar = 0u32;
    // SAFETY: LOCALE_RETURN_NUMBER writes a DWORD into an aligned DWORD.
    // Its capacity is expressed in UTF-16 code units.
    let ok = unsafe {
        nls::GetLocaleInfoEx(
            locale.as_ptr(),
            nls::LOCALE_ICALENDARTYPE | nls::LOCALE_RETURN_NUMBER | flags,
            (&raw mut calendar).cast(),
            2,
        )
    };
    if ok == 0 {
        return None;
    }
    let read = |buf: &mut [u16]| {
        // SAFETY: The terminated locale remains live. Zero capacity queries
        // the required size, otherwise buf is writable for the stated count.
        unsafe {
            nls::GetLocaleInfoEx(
                locale.as_ptr(),
                nls::LOCALE_SSHORTDATE | flags,
                if buf.is_empty() {
                    null_mut()
                } else {
                    buf.as_mut_ptr()
                },
                length(buf.len()),
            )
        }
    };
    // Like CalendarData.CallEnumCalendarInfo, use CAL_NOUSEROVERRIDE to
    // suppress the preferred locale pattern. EnumCalendarInfoExEx itself
    // takes CAL_SSHORTDATE alone and returns the calendar's base patterns.
    let mut patterns = Vec::new();
    if flags & nls::CAL_NOUSEROVERRIDE == 0 {
        let mut preferred = vec![0; usize::try_from(read(&mut [])).ok()?];
        if !preferred.is_empty() {
            let size = usize::try_from(read(&mut preferred)).ok()?;
            let raw = preferred.get(..size)?.strip_suffix(&[0])?;
            patterns.push(date_pattern(&String::from_utf16(raw).ok()?));
        }
    }
    unsafe extern "system" fn collect(
        value: *const u16,
        _: u32,
        _: *const u16,
        context: isize,
    ) -> i32 {
        // SAFETY: EnumCalendarInfoExEx calls this synchronously, providing
        // a terminated UTF-16 string and the exclusive context below.
        let (patterns, raw) = unsafe {
            let patterns = &mut *(context as *mut Vec<String>);
            let mut len = 0;
            while *value.add(len) != 0 {
                len += 1;
            }
            (patterns, std::slice::from_raw_parts(value, len))
        };
        if let Ok(raw) = String::from_utf16(raw) {
            let pattern = date_pattern(&raw);
            if patterns.first() != Some(&pattern) {
                patterns.push(pattern);
            }
        }
        1
    }
    // SAFETY: The callback and context types match. Windows does not retain
    // the pointer or call the callback concurrently after this call returns.
    unsafe {
        nls::EnumCalendarInfoExEx(
            Some(collect),
            locale.as_ptr(),
            calendar,
            null(),
            nls::CAL_SSHORTDATE,
            (&raw mut patterns) as isize,
        );
    }
    (!patterns.is_empty()).then_some(patterns)
}

#[cfg(test)]
mod tests {
    use super::*;

    fn options() -> Options {
        Options {
            strength: Strength::Tertiary,
            case_level: false,
            ignore_width: false,
            ignore_kana: false,
            ignore_symbols: false,
            numeric: false,
            string_sort: false,
        }
    }

    fn check(c: &Collator, a: &str, b: &str, expected: Ordering) {
        let a: Vec<_> = a.encode_utf16().collect();
        let b: Vec<_> = b.encode_utf16().collect();
        assert_eq!(c.compare(&a, &b), expected);
        assert_eq!(c.sort_key(&a).cmp(&c.sort_key(&b)), expected);
    }

    #[test]
    fn nls_keys_match_comparisons() {
        let invariant = Collator::new("und", options()).unwrap();
        check(&invariant, "", "", Ordering::Equal);
        check(&invariant, "", "a", Ordering::Less);
        check(&invariant, "a\0b", "a\0c", Ordering::Less);
        check(&invariant, "é", "e\u{301}", Ordering::Equal);
        let c = Collator::new(
            "tr-TR",
            Options {
                strength: Strength::Secondary,
                ..options()
            },
        )
        .unwrap();
        check(&c, "ı", "I", Ordering::Equal);
        check(&c, "i", "İ", Ordering::Equal);
        let c = Collator::new(
            "en-US",
            Options {
                strength: Strength::Primary,
                case_level: true,
                ignore_width: true,
                ignore_kana: true,
                numeric: true,
                ..options()
            },
        )
        .unwrap();
        check(&c, "café", "cafe", Ordering::Equal);
        check(&c, "2", "10", Ordering::Less);
        check(&c, "Ａ", "A", Ordering::Equal);
        check(&c, "か", "カ", Ordering::Equal);
        assert_ne!(c.compare(&[65], &[97]), Ordering::Equal);
        assert!(Collator::new("en\0-US", options()).is_none());
    }

    #[test]
    fn nls_scalar_casing_and_date_patterns() {
        assert_eq!(change_case("tr-TR", &[105], true), Some(vec![0x130]));
        assert_eq!(change_case("tr-TR", &[73], false), Some(vec![0x131]));
        assert_eq!(upper('é'), Some('É'));
        assert_eq!(lower('É'), Some('é'));
        assert_eq!(upper('😀'), Some('😀'));
        assert_eq!(date_pattern(r"dd 'd''un' MM\yyyy"), r"dd 'd\'un' MM\\yyyy");
        for overrides in [true, false] {
            let dates = date_patterns("en-US", overrides).unwrap();
            assert!(!dates[0].is_empty());
            assert!(!dates[1..].contains(&dates[0]));
            assert!(date_patterns("en\0-US", overrides).is_none());
        }
    }

    #[test]
    fn nls_short_dates_match_the_selected_locale_preferences() {
        for overrides in [true, false] {
            let locale = locale_name("en-US").unwrap();
            let mut expected = [0; 256];
            let flags = if overrides {
                0
            } else {
                nls::LOCALE_NOUSEROVERRIDE
            };
            // SAFETY: The locale is terminated. expected holds the specified
            // number of writable UTF-16 code units, including the terminator.
            let count = unsafe {
                nls::GetLocaleInfoEx(
                    locale.as_ptr(),
                    nls::LOCALE_SSHORTDATE | flags,
                    expected.as_mut_ptr(),
                    expected.len() as i32,
                )
            };
            assert!(count > 1);
            let first = String::from_utf16(&expected[..count as usize - 1]).unwrap();
            let dates = date_patterns("en-US", overrides).unwrap();
            assert_eq!(dates[0], date_pattern(&first));
        }
    }
}
