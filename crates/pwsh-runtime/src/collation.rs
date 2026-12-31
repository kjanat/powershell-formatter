//! One collation strategy for culture-aware comparisons and hash keys.
use icu_collator::CollatorBorrowed;
use icu_collator::options::CollatorOptions;
use icu_collator::options::Strength;
use icu_locale::Locale;

use crate::enums::CompareOptions;
use icu_collator::CollatorPreferences;
use icu_collator::options::AlternateHandling;
use icu_collator::options::CaseLevel;
use icu_collator::options::MaxVariable;
use icu_collator::preferences::CollationNumericOrdering;
use std::cmp::Ordering;

pub struct Collator(Backend, CompareOptions);
enum Backend {
    #[cfg(any(unix, windows))]
    Native(std::rc::Rc<pwsh_icu::Collator>),
    #[cfg(windows)]
    Nls(pwsh_icu::nls::Collator),
    Portable(Box<CollatorBorrowed<'static>>),
}

// ICU width tailoring covers a subset of the Unicode width variants.
// Use exactly the same pairs for folding and for retaining distinctions.
fn width_base(unit: u16) -> u16 {
    use std::sync::LazyLock;
    static WIDTH: LazyLock<[u16; 256]> = LazyLock::new(|| {
        let mut table = std::array::from_fn(|i| 0xff00 | i as u16);
        for (normal, variant) in pwsh_icu::width_pairs() {
            table[(variant - 0xff00) as usize] = normal;
        }
        table
    });
    if unit >= 0xff00 {
        WIDTH[(unit - 0xff00) as usize]
    } else {
        unit
    }
}

impl Collator {
    pub(crate) fn account(&self, usage: &mut crate::HeapUsage) {
        // Native collation services own their opaque platform data.
        match &self.0 {
            #[cfg(any(unix, windows))]
            Backend::Native(collator) => {
                usage.unique(collator);
            }
            #[cfg(windows)]
            Backend::Nls(_) => {}
            Backend::Portable(collator) => usage.boxed(collator.as_ref()),
        }
    }

    /// Whether comparison and sort keys use a native host service.
    pub fn is_native(&self) -> bool {
        !matches!(self.0, Backend::Portable(_))
    }

    pub fn new(name: &str, ignore_case: bool) -> Option<Self> {
        Self::with_options(
            name,
            if ignore_case {
                CompareOptions::IGNORE_CASE
            } else {
                CompareOptions::NONE
            },
        )
    }
    pub fn with_options(name: &str, flags: CompareOptions) -> Option<Self> {
        if flags.intersects(CompareOptions::ORDINAL | CompareOptions::ORDINAL_IGNORE_CASE) {
            return None;
        }
        let ignore_case = flags.contains(CompareOptions::IGNORE_CASE);
        let strength = if flags.contains(CompareOptions::IGNORE_NON_SPACE) {
            Strength::Primary
        } else if ignore_case {
            Strength::Secondary
        } else {
            Strength::Tertiary
        };
        #[cfg(any(unix, windows))]
        {
            let options = pwsh_icu::Options {
                string_sort: flags.contains(CompareOptions::STRING_SORT),
                ignore_width: flags.contains(CompareOptions::IGNORE_WIDTH),
                ignore_kana: flags.contains(CompareOptions::IGNORE_KANA_TYPE),
                strength: match strength {
                    Strength::Primary => pwsh_icu::Strength::Primary,
                    Strength::Secondary => pwsh_icu::Strength::Secondary,
                    _ => pwsh_icu::Strength::Tertiary,
                },
                case_level: !ignore_case && strength == Strength::Primary,
                numeric: flags.contains(CompareOptions::NUMERIC_ORDERING),
                ignore_symbols: flags.contains(CompareOptions::IGNORE_SYMBOLS),
            };
            #[cfg(windows)]
            if pwsh_icu::version().is_none()
                && let Some(c) = pwsh_icu::nls::Collator::new(name, options)
            {
                return Some(Self(Backend::Nls(c), flags));
            }
            if let Some(c) = pwsh_icu::Collator::new(name, options) {
                return Some(Self(Backend::Native(c), flags));
            }
        }
        Self::portable(name, flags, strength)
    }

    fn portable(name: &str, flags: CompareOptions, strength: Strength) -> Option<Self> {
        let mut options = CollatorOptions::default();
        let ignore_case = flags.contains(CompareOptions::IGNORE_CASE);
        options.strength = Some(strength);
        if !ignore_case && strength != Strength::Tertiary {
            options.case_level = Some(CaseLevel::On);
        }
        if flags.contains(CompareOptions::IGNORE_SYMBOLS) {
            options.alternate_handling = Some(AlternateHandling::Shifted);
            options.max_variable = Some(MaxVariable::Currency);
        }
        let locale = name
            .replace('_', "-")
            .parse::<Locale>()
            .unwrap_or(Locale::UNKNOWN);
        let mut preferences = CollatorPreferences::from(locale);
        if flags.contains(CompareOptions::NUMERIC_ORDERING) {
            preferences.numeric_ordering = Some(CollationNumericOrdering::True);
        }
        let c = icu_collator::Collator::try_new(preferences, options).ok()?;
        Some(Self(Backend::Portable(Box::new(c)), flags))
    }
    // ICU4X cannot install ICU rule strings. Fold only the requested pairs
    // before both comparison and key generation, leaving ligatures alone.
    fn portable_units<'a>(&self, text: &'a [u16]) -> std::borrow::Cow<'a, [u16]> {
        use std::borrow::Cow;
        let width = self.1.contains(CompareOptions::IGNORE_WIDTH);
        let kana = self.1.contains(CompareOptions::IGNORE_KANA_TYPE);
        let mut output = Cow::Borrowed(text);
        if width || kana {
            for (i, &original) in text.iter().enumerate() {
                let mut unit = original;
                if width {
                    unit = width_base(unit);
                }
                if kana && matches!(unit, 0x30a1..=0x30f6 | 0x30fd..=0x30fe) {
                    unit -= 0x60;
                }
                if unit != original {
                    output.to_mut()[i] = unit;
                }
            }
        }
        output
    }

    fn compare(&self, left: &[u16], right: &[u16]) -> Ordering {
        match &self.0 {
            #[cfg(any(unix, windows))]
            Backend::Native(c) => c.compare(left, right),
            #[cfg(windows)]
            Backend::Nls(c) => c.compare(left, right),
            Backend::Portable(c) => c.compare_utf16(left, right),
        }
    }
    pub fn compare_utf16(&self, left: &[u16], right: &[u16]) -> Ordering {
        // The native rules already include the requested distinctions.
        #[cfg(any(unix, windows))]
        if !matches!(&self.0, Backend::Portable(_)) {
            return self.compare(left, right);
        }
        let a_units = self.portable_units(left);
        let b_units = self.portable_units(right);
        let (left, right) = (a_units.as_ref(), b_units.as_ref());
        self.compare(left, right).then_with(|| {
            // IgnoreCase retains width and kana distinctions. Locate marks
            // by equivalent preceding text, since collation can equate
            // prefixes with different scalar or decomposed lengths.
            fn marks<'a>(
                collator: &'a Collator,
                text: &'a [u16],
            ) -> impl Iterator<Item = (usize, u16)> + 'a {
                let mut at = 0;
                char::decode_utf16(text.iter().copied()).filter_map(move |code| {
                    let i = at;
                    at += code.as_ref().map_or(1, |c| c.len_utf16());
                    let kind = match code {
                        Err(ref e) => e.unpaired_surrogate(),
                        Ok('\u{fffd}') => 0xfffd,
                        Ok(_)
                            if !collator.1.intersects(
                                CompareOptions::IGNORE_CASE | CompareOptions::IGNORE_NON_SPACE,
                            ) =>
                        {
                            return None;
                        }
                        Ok('\u{ff00}'..='\u{ffff}') if width_base(text[i]) != text[i] => {
                            if (0xff61..=0xffdc).contains(&text[i]) {
                                2
                            } else {
                                1
                            }
                        }
                        Ok('\u{30a1}'..='\u{30f6}' | '\u{30fd}'..='\u{30fe}') => 3,
                        _ => return None,
                    };
                    let flags = collator.1;
                    if flags.contains(CompareOptions::IGNORE_SYMBOLS)
                        && collator.compare(&text[i..at], &[]).is_eq()
                    {
                        return None;
                    }
                    if kind == 3 && flags.contains(CompareOptions::IGNORE_KANA_TYPE) {
                        return None;
                    }
                    Some((i, kind))
                })
            }
            let (mut a, mut b) = (marks(self, left), marks(self, right));
            let (mut start_a, mut start_b) = (0, 0);
            loop {
                let ((i, x), (j, y)) = match (a.next(), b.next()) {
                    (Some(x), Some(y)) => (x, y),
                    (None, None) => return Ordering::Equal,
                    (None, _) => return Ordering::Less,
                    (_, None) => return Ordering::Greater,
                };
                let order = self
                    .compare(&left[start_a..i], &right[start_b..j])
                    .then(x.cmp(&y));
                if !order.is_eq() {
                    return order;
                }
                (start_a, start_b) = (i + 1, j + 1);
            }
        })
    }
    /// ICU equality is necessary for comparison equality. The additional
    /// width and kana distinctions can share a bucket and compare unequal.
    pub fn sort_key(&self, units: &[u16]) -> Vec<u8> {
        match &self.0 {
            #[cfg(any(unix, windows))]
            Backend::Native(c) => c.sort_key(units),
            #[cfg(windows)]
            Backend::Nls(c) => c.sort_key(units),
            Backend::Portable(c) => {
                let mut key = Vec::new();
                let Ok(()) = c.write_sort_key_utf16_to(&self.portable_units(units), &mut key);
                key
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn ignore_case_only_retains_width_distinctions_in_the_tailoring() {
        let flags = CompareOptions::IGNORE_CASE;
        for c in [
            Collator::portable("en-US", flags, Strength::Secondary).unwrap(),
            Collator::with_options("en-US", flags).unwrap(),
        ] {
            for (a, b) in [('＼', '\\'), ('　', ' '), ('ｰ', 'ー')] {
                let (a, b) = ([a as u16], [b as u16]);
                assert_eq!(c.compare_utf16(&a, &b), Ordering::Equal, "{a:?} {b:?}");
                assert_eq!(c.sort_key(&a), c.sort_key(&b));
            }
            for (a, b) in pwsh_icu::width_pairs() {
                assert_ne!(c.compare_utf16(&[a], &[b]), Ordering::Equal, "{a:x} {b:x}");
            }
        }
    }

    #[test]
    fn portable_comparison_and_index_keys_use_the_same_width_and_kana_rules() {
        for (locale, flags, width, kana) in [
            ("ja-JP", CompareOptions::NONE, true, true),
            ("en-US", CompareOptions::IGNORE_WIDTH, true, false),
            ("en-US", CompareOptions::IGNORE_KANA_TYPE, false, true),
            (
                "en-US",
                CompareOptions::IGNORE_WIDTH | CompareOptions::IGNORE_KANA_TYPE,
                true,
                true,
            ),
        ] {
            let c = Collator::portable(locale, flags, Strength::Tertiary).unwrap();
            for (a, b, equal) in [
                ("Ａ", "A", width),
                ("か", "カ", kana),
                ("ﬀ", "ff", false),
                ("a", "A", false),
            ] {
                let a: Vec<_> = a.encode_utf16().collect();
                let b: Vec<_> = b.encode_utf16().collect();
                assert_eq!(
                    c.compare_utf16(&a, &b).is_eq(),
                    equal,
                    "{locale} {flags:?} {a:?} {b:?}"
                );
                if equal {
                    assert_eq!(c.sort_key(&a), c.sort_key(&b));
                }
            }
            assert!(!c.compare_utf16(&[0xd800], &[0xfffd]).is_eq());
        }
    }
}
