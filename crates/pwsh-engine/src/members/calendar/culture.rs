//! The pinned ICU profile supplies public culture metadata and all date patterns.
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
}
impl Profile {
    pub(super) fn patterns(&self, format: char) -> impl Iterator<Item = &'static str> {
        self.patterns[match format {
            'd' => 0,
            'D' => 1,
            't' => 2,
            'T' => 3,
            'm' | 'M' => 4,
            'y' | 'Y' => 5,
            _ => unreachable!(),
        }]
        .split('|')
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
                },
            )
        })
        .collect()
});
fn exact(name: &str) -> Option<&'static Profile> {
    CULTURES.get(name.to_ascii_lowercase().as_str())
}
pub(super) fn profile(name: &str) -> Option<&'static Profile> {
    // ICU resolves an unlisted regional culture through the language
    // profile and ultimately the session's default formatting culture.
    exact(name)
        .or_else(|| exact(name.split(['-', '_']).next()?))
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
        Property::Parent => {
            Value::Culture(c.parent(c.rsplit_once(['-', '_']).map_or("", |(p, _)| p)))
        }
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
pub(super) fn field(
    frame: &mut Frame<'_>,
    c: &CultureInfo,
    key: Property,
    span: Span,
) -> Result<Output, Error> {
    let component = |name| Value::CultureComponent(c.component(name));
    Ok(Some(match key {
        Property::Name => string(c.as_ref()),
        Property::IsReadOnly => Value::Boolean(c.is_read_only()),
        Property::UseUserOverride => Value::Boolean(c.use_user_override()),
        Property::DateTimeFormat => component("DateTimeFormatInfo"),
        Property::NumberFormat => component("NumberFormatInfo"),
        Property::TextInfo => component("TextInfo"),
        Property::CompareInfo => component("CompareInfo"),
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
                Property::Parent => Value::Culture(c.parent(p.parent)),
                Property::Calendar => component(p.calendar),
                Property::OptionalCalendars => {
                    let items: Vec<_> = p
                        .optional
                        .split('|')
                        .map(|type_name| {
                            Value::CultureComponent(Rc::new(CultureComponent {
                                type_name,
                                name: c.as_ref().into(),
                                read_only: false,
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
                Property::ShortDatePattern => 'd',
                Property::LongDatePattern => 'D',
                Property::LongTimePattern => 'T',
                Property::ShortTimePattern => 't',
                Property::MonthDayPattern => 'm',
                Property::YearMonthPattern => 'y',
                Property::IsReadOnly => return Some(Value::Boolean(c.read_only)),
                _ => return None,
            };
            string(profile(&c.name)?.patterns(f).next()?)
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
            (Op::Clone, []) => Value::Culture(c.writable_copy()),
            (Op::ClearCachedData, []) => {
                frame.clear_culture_cache();
                return Ok(None);
            }
            (Op::GetConsoleFallbackUICulture, []) => {
                let name = exact(c).map_or("", |p| p.fallback);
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
                        Value::CultureComponent(c.component("DateTimeFormatInfo"))
                    }
                    "System.Globalization.NumberFormatInfo" => {
                        Value::CultureComponent(c.component("NumberFormatInfo"))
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

pub(in crate::members) fn known_lcid(id: i32) -> bool {
    CULTURES.values().any(|c| c.lcid == id)
}
