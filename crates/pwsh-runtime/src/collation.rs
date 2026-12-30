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
    #[cfg(target_os = "linux")]
    Native(std::rc::Rc<pwsh_icu::Collator>),
    Portable(Box<CollatorBorrowed<'static>>),
}

impl Collator {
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
        let mut options = CollatorOptions::default();
        let strength = if flags.contains(CompareOptions::IGNORE_NON_SPACE) {
            Strength::Primary
        } else if ignore_case
            || flags.intersects(CompareOptions::IGNORE_WIDTH | CompareOptions::IGNORE_KANA_TYPE)
        {
            Strength::Secondary
        } else {
            Strength::Tertiary
        };
        #[cfg(target_os = "linux")]
        if let Some(c) = pwsh_icu::Collator::new(
            name,
            pwsh_icu::Options {
                ignore_width: flags.contains(CompareOptions::IGNORE_WIDTH),
                ignore_kana: flags.contains(CompareOptions::IGNORE_KANA_TYPE),
                strength: match strength {
                    Strength::Primary => pwsh_icu::Strength::Primary,
                    Strength::Secondary if ignore_case => pwsh_icu::Strength::Secondary,
                    _ => pwsh_icu::Strength::Tertiary,
                },
                case_level: !ignore_case && strength == Strength::Primary,
                numeric: flags.contains(CompareOptions::NUMERIC_ORDERING),
                ignore_symbols: flags.contains(CompareOptions::IGNORE_SYMBOLS),
            },
        ) {
            return Some(Self(Backend::Native(c), flags));
        }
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
    fn compare(&self, left: &[u16], right: &[u16]) -> Ordering {
        match &self.0 {
            #[cfg(target_os = "linux")]
            Backend::Native(c) => c.compare(left, right),
            Backend::Portable(c) => c.compare_utf16(left, right),
        }
    }
    pub fn compare_utf16(&self, left: &[u16], right: &[u16]) -> Ordering {
        // The native rules already include the requested distinctions.
        #[cfg(target_os = "linux")]
        if let Backend::Native(c) = &self.0 {
            return c.compare(left, right);
        }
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
                        Ok('\u{3000}' | '\u{ff01}'..='\u{ff60}' | '\u{ffe0}'..='\u{ffe6}') => 1,
                        Ok('\u{ff61}'..='\u{ffdc}' | '\u{ffe8}'..='\u{ffee}') => 2,
                        Ok('\u{30a1}'..='\u{30fa}' | '\u{30fd}'..='\u{30ff}') => 3,
                        _ => return None,
                    };
                    let flags = collator.1;
                    if flags.contains(CompareOptions::IGNORE_SYMBOLS)
                        && collator.compare(&text[i..at], &[]).is_eq()
                    {
                        return None;
                    }
                    let kind = match kind {
                        2 if flags.contains(CompareOptions::IGNORE_WIDTH)
                            && matches!(code, Ok('\u{ff66}'..='\u{ff9d}')) =>
                        {
                            3
                        }
                        1 | 2 if flags.contains(CompareOptions::IGNORE_WIDTH) => return None,
                        _ => kind,
                    };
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
            #[cfg(target_os = "linux")]
            Backend::Native(c) => c.sort_key(units),
            Backend::Portable(c) => {
                let mut key = Vec::new();
                let Ok(()) = c.write_sort_key_utf16_to(units, &mut key);
                key
            }
        }
    }
}
