//! Culture metadata and date patterns, with pinned data for hosts without ICU.
use super::*;
use crate::members::catalog::Operation as Op;
use pwsh_runtime::enums::CultureTypes;
use std::collections::HashMap;
use std::sync::LazyLock;

pub(super) struct Profile {
    name: &'static str,
    display: &'static str,
    english: &'static str,
    native: &'static str,
    tag: &'static str,
    two: &'static str,
    three: &'static str,
    windows: &'static str,
    lcid: i32,
    keyboard: i32,
    flags: i32,
    parent: &'static str,
    fallback: &'static str,
    calendar: &'static str,
    optional: &'static str,
    patterns: [&'static str; 6],
    host_short: [std::sync::OnceLock<Option<ShortDates>>; 2],
}

struct ShortDates {
    patterns: Vec<String>,
    separator: String,
}

impl ShortDates {
    #[cfg(any(windows, test))]
    fn prefer(mut self, first: String) -> Option<Self> {
        self.separator = Self::separator(&first)?;
        if let Some(i) = self.patterns.iter().position(|p| *p == first) {
            self.patterns.swap(0, i);
        } else {
            self.patterns.insert(0, first);
        }
        Some(self)
    }

    fn from_icu(raw: [String; 3]) -> Option<Self> {
        // ICU short, medium and yMd are deduplicated before translating
        // format fields. Distinct ICU eras can project to the same CLR "g".
        let mut patterns = Vec::with_capacity(4);
        for (i, source) in raw.iter().enumerate() {
            if !raw[..i].contains(source) {
                patterns.push(Self::translate(source, false)?);
            }
        }
        // Promote the expanded year to the first position. If another
        // pattern already supplied it, move the original into that slot.
        let preferred = Self::translate(&raw[0], true)?;
        if preferred != patterns[0] {
            let original = std::mem::replace(&mut patterns[0], preferred);
            if let Some(index) = patterns.iter().skip(1).position(|p| *p == patterns[0]) {
                patterns[index + 1] = original;
            } else {
                patterns.push(original);
            }
        }
        let separator = Self::separator(&patterns[0])?;
        Some(Self {
            patterns,
            separator,
        })
    }

    fn translate(raw: &str, expand: bool) -> Option<String> {
        let mut out = String::with_capacity(raw.len() + 3);
        let mut chars = raw.chars().peekable();
        let mut quoted = false;
        while let Some(c) = chars.next() {
            if c == '\'' {
                quoted = !quoted;
                out.push(c);
                continue;
            }
            if quoted || !c.is_ascii_alphabetic() {
                out.push(c);
                continue;
            }
            let mut count = 1;
            while chars.next_if_eq(&c).is_some() {
                count += 1;
            }
            let field = match c {
                'y' if count == 1 || (count == 2 && expand) => "yyyy",
                'y' | 'M' | 'd' => {
                    out.extend(std::iter::repeat_n(c, count));
                    continue;
                }
                'L' => {
                    out.extend(std::iter::repeat_n('M', count));
                    continue;
                }
                'G' => "g",
                _ => return None,
            };
            out.push_str(field);
        }
        (!quoted).then_some(out)
    }

    // DateSeparator is the literal between the first two date fields.
    // Keep all of it, including spaces and directionality marks.
    fn separator(pattern: &str) -> Option<String> {
        let mut quoted = false;
        let mut chars = pattern.chars().peekable();
        let mut separator = None;
        while let Some(c) = chars.next() {
            if c == '\'' {
                quoted = !quoted;
            } else if !quoted && matches!(c, 'y' | 'M' | 'd') {
                if separator.is_some() {
                    return separator;
                }
                while chars.next_if_eq(&c).is_some() {}
                separator = Some(String::new());
            } else if let Some(text) = &mut separator {
                text.push(c);
            }
        }
        None
    }
}

pub(in crate::members) fn short_date(
    name: &str,
    overrides: bool,
) -> Option<(&'static str, &'static str)> {
    let local = profile(name)?.short_dates(overrides)?;
    Some((&local.patterns[0], &local.separator))
}

impl Profile {
    fn short_dates(&'static self, overrides: bool) -> Option<&'static ShortDates> {
        if self.name.is_empty() {
            return None;
        }
        let custom = cfg!(windows)
            && overrides
            && self.name.eq_ignore_ascii_case(pwsh_runtime::host_culture());
        self.host_short[usize::from(custom)]
            .get_or_init(|| {
                #[cfg(windows)]
                if pwsh_runtime::icu_version().is_none() {
                    let patterns = pwsh_runtime::nls_date_patterns(self.name, custom)?;
                    let separator = ShortDates::separator(patterns.first()?)?;
                    return Some(ShortDates {
                        patterns,
                        separator,
                    });
                }
                let dates = ShortDates::from_icu(pwsh_runtime::icu_short_dates(self.name)?)?;
                // Even in ICU mode, .NET honors the Windows user's selected
                // date pattern for their default culture. Keep ICU alternates.
                #[cfg(windows)]
                if custom
                    && let Some(preferred) = pwsh_runtime::nls_date_patterns(self.name, true)
                        .and_then(|v| v.into_iter().next())
                {
                    return dates.prefer(preferred);
                }
                Some(dates)
            })
            .as_ref()
    }

    pub(super) fn patterns(
        &'static self,
        format: char,
        overrides: bool,
    ) -> impl Iterator<Item = &'static str> {
        let short = if format == 'd' {
            self.short_dates(overrides)
        } else {
            None
        };
        let index = match format {
            'd' => 0,
            'D' => 1,
            't' => 2,
            'T' => 3,
            'm' | 'M' => 4,
            'y' | 'Y' => 5,
            _ => unreachable!(),
        };
        short
            .into_iter()
            .flat_map(|s| s.patterns.iter().map(String::as_str))
            .chain(
                self.patterns[index]
                    .split('|')
                    .filter(move |_| short.is_none()),
            )
    }
}

static CULTURES: LazyLock<HashMap<&str, Profile>> = LazyLock::new(|| {
    include_str!("cultures.tsv")
        .lines()
        .map(|line| {
            let [
                key,
                name,
                display,
                english,
                native,
                tag,
                two,
                three,
                windows,
                lcid,
                keyboard,
                flags,
                parent,
                fallback,
                calendar,
                optional,
                d,
                dd,
                t,
                tt,
                m,
                y,
            ]: [&str; 22] = line
                .split('\t')
                .collect::<Vec<_>>()
                .try_into()
                .expect("generated culture columns");
            (
                key,
                Profile {
                    name,
                    display,
                    english,
                    native,
                    tag,
                    two,
                    three,
                    windows,
                    lcid: lcid.parse().expect("LCID"),
                    keyboard: keyboard.parse().expect("KEYBOARD"),
                    flags: flags.parse().expect("FLAGS"),
                    parent,
                    fallback,
                    calendar,
                    optional,
                    patterns: [d, dd, t, tt, m, y],
                    host_short: Default::default(),
                },
            )
        })
        .collect()
});
fn exact(name: &str) -> Option<&'static Profile> {
    CULTURES.get(name.to_ascii_lowercase().as_str())
}
pub(super) fn profile(name: &str) -> Option<&'static Profile> {
    // An unlisted language resolves against ICU's host locale, even if
    // the caller has changed the session's current formatting culture.
    fn localized(name: &str) -> Option<&'static Profile> {
        exact(name).or_else(|| exact(name.split_once(['-', '_'])?.0))
    }
    localized(name)
        .or_else(|| {
            let host = pwsh_runtime::host_culture();
            if host.is_empty() {
                None
            } else {
                localized(host)
            }
        })
        .or_else(|| exact("en-US"))
}

fn custom_field(c: &CultureInfo, key: Property) -> Option<Value> {
    let (main, sort) = c
        .split_once('_')
        .map_or((c.as_ref(), None), |(main, sort)| (main, Some(sort)));
    let mut parts = main.split('-');
    let language = parts.next()?;
    let mut parts = parts.peekable();
    let script = parts.next_if(|s| s.len() == 4 && s.bytes().all(|b| b.is_ascii_alphabetic()));
    let region = parts.next_if(|s| matches!(s.len(), 2 | 3));
    let base = exact(language);
    let neutral = region.is_none();
    Some(match key {
        Property::IsNeutralCulture => Value::Boolean(neutral),
        Property::CultureTypes => Value::from(
            CultureTypes::USER_CUSTOM
                | if neutral {
                    CultureTypes::NEUTRAL
                } else {
                    CultureTypes::SPECIFIC
                },
        ),
        Property::Lcid => Value::Int32(4096),
        Property::KeyboardLayoutId => Value::Int32(1033),
        Property::IetfLanguageTag => string(c.as_ref()),
        Property::TwoLetterISOLanguageName => string(language),
        Property::ThreeLetterISOLanguageName => string(base.map_or("", |p| p.three)),
        Property::ThreeLetterWindowsLanguageName => string("ZZZ"),
        Property::DisplayName | Property::EnglishName | Property::NativeName => {
            let label = base.map_or(language, |p| {
                if key == Property::NativeName {
                    p.native
                } else {
                    p.english
                }
            });
            fn labels(table: &'static str) -> HashMap<&'static str, &'static str> {
                table
                    .lines()
                    .map(|line| line.split_once('\t').expect("generated label"))
                    .collect()
            }
            static REGIONS: LazyLock<HashMap<&str, &str>> =
                LazyLock::new(|| labels(include_str!("regions.tsv")));
            static SCRIPTS: LazyLock<HashMap<&str, &str>> =
                LazyLock::new(|| labels(include_str!("scripts.tsv")));
            let sort_label = sort.map(|code| {
                if key != Property::DisplayName {
                    return format!("Sort Order={code}");
                }
                if code.len() == 4 && code.is_ascii() {
                    let mut script = code.to_ascii_lowercase();
                    script[..1].make_ascii_uppercase();
                    return SCRIPTS
                        .get(script.as_str())
                        .map_or(script, |s| s.to_string());
                }
                REGIONS.get(code).copied().unwrap_or(code).to_owned()
            });
            let details = script
                .map(|s| SCRIPTS.get(s).copied().unwrap_or(s))
                .into_iter()
                .chain(region.map(|s| REGIONS.get(s).copied().unwrap_or(s)))
                .chain(parts)
                .chain(sort_label.as_deref())
                .collect::<Vec<_>>();
            if details.is_empty() {
                string(label)
            } else {
                string(format!("{label} ({})", details.join(", ")))
            }
        }
        _ => return None,
    })
}
/// CultureInfo allows unregistered language tags and an optional sort
/// suffix. Use the same casing for casts, constructors and cached instances.
pub(in crate::members) fn culture_info(name: &str, overrides: bool) -> Option<CultureInfo> {
    if name.eq_ignore_ascii_case("C") {
        return Some(CultureInfo::new("", false, false));
    }
    if let Some(p) = exact(name) {
        return Some(CultureInfo::new(p.name, false, overrides));
    }
    if !(2..=85).contains(&name.len())
        || name.matches('_').count() > 1
        || name
            .split(['-', '_'])
            .any(|s| s.is_empty() || !s.bytes().all(|b| b.is_ascii_alphanumeric()))
    {
        return None;
    }
    let (main, sort) = name
        .split_once('_')
        .map_or((name, None), |(a, b)| (a, Some(b)));
    let mut parts = main.split('-');
    let language = parts.next()?;
    if language.len() > 11 {
        return None;
    }
    let mut canonical = language.to_ascii_lowercase();
    let mut extension = false;
    for (i, s) in parts.enumerate() {
        canonical.push('-');
        if i == 0 && s.len() == 4 && s.bytes().all(|b| b.is_ascii_alphabetic()) {
            canonical.push_str(&s[..1].to_ascii_uppercase());
            canonical.push_str(&s[1..].to_ascii_lowercase());
        } else {
            extension |=
                s.len() == 1 && (s.eq_ignore_ascii_case("u") || s.eq_ignore_ascii_case("x"));
            if extension {
                canonical.push_str(&s.to_ascii_lowercase())
            } else {
                canonical.push_str(&s.to_ascii_uppercase())
            }
        }
    }
    if let Some(sort) = sort {
        canonical.push('_');
        if sort.len() == 2 {
            canonical.push_str(&sort.to_ascii_uppercase())
        } else {
            canonical.push_str(sort)
        }
    }
    Some(CultureInfo::new(canonical, false, overrides))
}
fn checked_component(
    frame: &Frame<'_>,
    c: &CultureInfo,
    name: &'static str,
    span: Span,
) -> Result<Value, Error> {
    if frame.execution_limits().heap_bytes.is_some() {
        crate::limits::heap(frame, c.component_growth(name), span)?;
    }
    Ok(Value::CultureComponent(c.component(name)))
}

pub(super) fn field(
    frame: &mut Frame<'_>,
    c: &CultureInfo,
    key: Property,
    span: Span,
) -> Result<Output, Error> {
    let component = |name| checked_component(frame, c, name, span);
    Ok(Some(match key {
        Property::Name => string(c.as_ref()),
        Property::IsReadOnly => Value::Boolean(c.is_read_only()),
        Property::UseUserOverride => Value::Boolean(c.use_user_override()),
        Property::Parent => {
            let name = exact(c).map_or_else(
                || c.rsplit_once(['-', '_']).map_or("", |(p, _)| p),
                |p| p.parent,
            );
            if frame.execution_limits().heap_bytes.is_some() {
                crate::limits::heap(frame, c.parent_growth(name), span)?;
            }
            Value::Culture(c.parent(name))
        }
        Property::DateTimeFormat => component("DateTimeFormatInfo")?,
        Property::NumberFormat => component("NumberFormatInfo")?,
        Property::TextInfo => component("TextInfo")?,
        Property::CompareInfo => component("CompareInfo")?,
        _ => {
            if exact(c).is_none()
                && let Some(field) = custom_field(c, key)
            {
                return Ok(Some(field));
            }
            let Some(p) = profile(c) else { return Ok(None) };
            match key {
                Property::DisplayName => string(p.display),
                Property::EnglishName => string(p.english),
                Property::NativeName => string(p.native),
                Property::IetfLanguageTag => string(p.tag),
                Property::TwoLetterISOLanguageName => string(p.two),
                Property::ThreeLetterISOLanguageName => string(p.three),
                Property::ThreeLetterWindowsLanguageName => string(p.windows),
                Property::Lcid => Value::Int32(p.lcid),
                Property::KeyboardLayoutId => Value::Int32(p.keyboard),
                Property::CultureTypes => {
                    Value::from(CultureTypes::try_from(p.flags).expect("catalog culture flags"))
                }
                Property::IsNeutralCulture => Value::Boolean(p.flags & 1 != 0),
                Property::Calendar => component(p.calendar)?,
                Property::OptionalCalendars => {
                    let items: Vec<_> = p
                        .optional
                        .split('|')
                        .map(|type_name| {
                            Value::CultureComponent(Rc::new(CultureComponent {
                                type_name,
                                name: c.as_ref().into(),
                                read_only: false,
                                use_user_override: c.use_user_override(),
                            }))
                        })
                        .collect();
                    Value::Object(
                        frame
                            .typed_array("Globalization.Calendar", vec![items.len()], items)
                            .map_err(|_| Error::Unsupported(span))?,
                    )
                }
                _ => return Ok(None),
            }
        }
    }))
}
pub(super) fn component_field(c: &CultureComponent, key: Property) -> Option<Value> {
    Some(match (c.type_name, key) {
        ("CompareInfo", Property::Name) | ("TextInfo", Property::CultureName) => {
            string(c.name.clone())
        }
        ("NumberFormatInfo", Property::NumberDecimalSeparator) => {
            string(Culture::lookup(&c.name, 'N')?.decimal.to_string())
        }
        ("NumberFormatInfo", Property::NumberGroupSeparator) => {
            string(Culture::lookup(&c.name, 'N')?.group.to_string())
        }
        ("DateTimeFormatInfo", key) => {
            let f = match key {
                Property::DateSeparator => {
                    return Some(string(
                        Culture::lookup_with_overrides(&c.name, 'N', c.use_user_override)?.date[4],
                    ));
                }
                Property::ShortDatePattern => 'd',
                Property::LongDatePattern => 'D',
                Property::LongTimePattern => 'T',
                Property::ShortTimePattern => 't',
                Property::MonthDayPattern => 'm',
                Property::YearMonthPattern => 'y',
                Property::IsReadOnly => return Some(Value::Boolean(c.read_only)),
                _ => return None,
            };
            string(profile(&c.name)?.patterns(f, c.use_user_override).next()?)
        }
        (_, Property::IsReadOnly) => Value::Boolean(c.read_only),
        (_, Property::TwoDigitYearMax) if c.type_name.ends_with("Calendar") => {
            // Optional calendars can have a different year window than the default.
            Value::Int32(match c.type_name {
                "GregorianCalendar" => 2049,
                "HebrewCalendar" => 5790,
                "HijriCalendar" | "UmAlQuraCalendar" => 1451,
                "JapaneseCalendar" | "TaiwanCalendar" => 99,
                "KoreanCalendar" => 4362,
                "PersianCalendar" => 1410,
                "ThaiBuddhistCalendar" => 2572,
                _ => return None,
            })
        }
        _ => return None,
    })
}

impl Call<'_> {
    pub(super) fn culture(&self, frame: &mut Frame<'_>, c: &CultureInfo) -> Result<Output, Error> {
        Ok(Some(match (self.method, self.args) {
            (Op::ToString, []) => string(c.as_ref()),
            (Op::Clone, []) => {
                if frame.execution_limits().heap_bytes.is_some() {
                    crate::limits::heap(frame, c.writable_copy_growth(), self.span)?;
                }
                Value::Culture(c.writable_copy())
            }
            (Op::ClearCachedData, []) => {
                frame.clear_culture_cache();
                return Ok(None);
            }
            (Op::GetConsoleFallbackUICulture, []) => {
                let name = exact(c).map_or("", |p| p.fallback);
                if frame.execution_limits().heap_bytes.is_some() {
                    crate::limits::heap(frame, c.console_fallback_growth(name), self.span)?;
                }
                Value::Culture(c.console_fallback(name))
            }
            (Op::GetFormat, [Value::Null]) => Value::Null,
            (Op::GetFormat, [v]) => {
                let ty = match v {
                    Value::Type(t) => t.clone(),
                    Value::String(t) if let Ok(Value::Type(ty)) = types::literal(t, self.span) => {
                        ty
                    }
                    _ => {
                        let text = data::scalar_string(v).unwrap_or_default();
                        let reason = format!(
                            r#"Cannot convert the "{text}" value of type "System.String" to type "System.Type"."#
                        );
                        return Err(self.invalid("formatType", &text, "Type", &reason));
                    }
                };
                match ty.as_ref() {
                    "System.Globalization.DateTimeFormatInfo" => {
                        checked_component(frame, c, "DateTimeFormatInfo", self.span)?
                    }
                    "System.Globalization.NumberFormatInfo" => {
                        checked_component(frame, c, "NumberFormatInfo", self.span)?
                    }
                    _ => Value::Null,
                }
            }
            (Op::WriteNumberFormat | Op::WriteDateTimeFormat, [v]) => {
                let ty = if self.method == Op::WriteNumberFormat {
                    "NumberFormatInfo"
                } else {
                    "DateTimeFormatInfo"
                };
                match v {
                    Value::Null => {
                        return Err(self.fail(
                            "ArgumentNullException",
                            "Value cannot be null. (Parameter 'value')",
                        ));
                    }
                    Value::CultureComponent(f) if f.type_name == ty => {
                        if frame.execution_limits().heap_bytes.is_some() {
                            crate::limits::heap(frame, c.set_format_growth(ty), self.span)?;
                        }
                        if !c.set_format(f.clone()) {
                            return Err(
                                self.fail("InvalidOperationException", "Instance is read-only.")
                            );
                        }
                    }
                    _ => {
                        let text = data::scalar_string(v).unwrap_or_default();
                        let source = type_name(frame, v, self.span)?;
                        return Err(self.invalid("value",&text,&format!("Globalization.{ty}"),&format!(r#"Cannot convert the "{text}" value of type "{source}" to type "System.Globalization.{ty}"."#)));
                    }
                }
                return Ok(None);
            }
            _ => return Err(self.missing()),
        }))
    }
}

pub(in crate::members) fn culture_by_lcid(id: i32) -> Option<&'static str> {
    // 4096 identifies all custom locales and cannot identify any one of them.
    if id == 4096 {
        return None;
    }
    CULTURES
        .values()
        .filter(|c| c.lcid == id)
        .map(|c| c.name)
        .min()
}

pub(in crate::members) fn known_lcid(id: i32) -> bool {
    CULTURES.values().any(|c| c.lcid == id)
}

#[cfg(test)]
mod tests {
    use super::ShortDates;

    #[test]
    fn short_date_projection_deduplicates_before_year_expansion() {
        for (raw, expected, separator) in [
            (
                ["M/d/yy", "MMM d, y", "M/d/y"],
                "M/d/yyyy|MMM d, yyyy|M/d/yy",
                "/",
            ),
            (
                ["y-MM-dd", "MMM d, y", "y-MM-dd"],
                "yyyy-MM-dd|MMM d, yyyy",
                "-",
            ),
            (
                ["dd.MM.yy", "dd.MM.y", "d.M.y"],
                "dd.MM.yyyy|dd.MM.yy|d.M.yyyy",
                ".",
            ),
            (
                ["d. M. yy", "d. MMM y", "d. MMM y"],
                "d. M. yyyy|d. MMM yyyy|d. M. yy",
                ". ",
            ),
            (
                ["d 'my' M y", "d 'my' M y", "d 'my' M y"],
                "d 'my' M yyyy",
                " my ",
            ),
            (
                [
                    "d\u{200f}/M\u{200f}/y GGGGG",
                    "d MMM y G",
                    "d\u{200f}/M\u{200f}/y G",
                ],
                "d\u{200f}/M\u{200f}/yyyy g|d MMM yyyy g|d\u{200f}/M\u{200f}/yyyy g",
                "\u{200f}/",
            ),
        ] {
            let actual = ShortDates::from_icu(raw.map(str::to_owned)).unwrap();
            assert_eq!(actual.patterns.join("|"), expected);
            assert_eq!(actual.separator, separator);
        }
    }
}

#[test]
fn windows_user_date_promotes_an_alternate_or_inserts_a_new_pattern() {
    let standard =
        || ShortDates::from_icu(["M/d/yy".into(), "MMM d, y".into(), "M/d/y".into()]).unwrap();
    let mut expected = standard().patterns;
    let preferred = "yyyy-MM-dd".to_owned();
    expected.insert(0, preferred.clone());
    let selected = standard().prefer(preferred).unwrap();
    assert_eq!(selected.patterns, expected);
    assert_eq!(selected.separator, "-");
    let mut expected = standard().patterns;
    expected.swap(0, 1);
    assert_eq!(
        standard().prefer(expected[0].clone()).unwrap().patterns,
        expected
    );
}
