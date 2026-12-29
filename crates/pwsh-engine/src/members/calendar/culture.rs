//! The pinned ICU profile supplies public culture metadata and all date patterns.
use super::*;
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
        .or_else(|| exact(name.split('-').next()?))
        .or_else(|| exact("en-US"))
}

fn custom_field(c: &CultureInfo, key: &str) -> Option<Value> {
    let mut parts = c.split('-');
    let language = parts.next()?;
    let region = parts.next();
    let base = exact(language);
    let neutral = region.is_none_or(|s| s.len() == 4);
    Some(match key {
        "PARENT" => Value::Culture(c.parent(c.rsplit_once('-').map_or("", |(p, _)| p))),
        "ISNEUTRALCULTURE" => Value::Boolean(neutral),
        "CULTURETYPES" => Value::Enum(
            "System.Globalization.CultureTypes",
            if neutral { 9 } else { 10 },
        ),
        "LCID" => Value::Int32(4096),
        "KEYBOARDLAYOUTID" => Value::Int32(1033),
        "IETFLANGUAGETAG" => string(c.as_ref()),
        "TWOLETTERISOLANGUAGENAME" => string(language),
        "THREELETTERISOLANGUAGENAME" => string(base.map_or("", |p| p.three)),
        "THREELETTERWINDOWSLANGUAGENAME" => string("ZZZ"),
        "DISPLAYNAME" | "ENGLISHNAME" | "NATIVENAME" => {
            let label = base.map_or(language, |p| {
                if key == "NATIVENAME" {
                    p.native
                } else {
                    p.english
                }
            });
            if let Some(region) = region {
                static REGIONS: LazyLock<HashMap<&str, &str>> = LazyLock::new(|| {
                    include_str!("regions.tsv")
                        .lines()
                        .map(|line| line.split_once('\t').expect("generated region"))
                        .collect()
                });
                let territory = REGIONS.get(region).copied().unwrap_or(region);
                string(format!("{label} ({territory})"))
            } else {
                string(label)
            }
        }
        _ => return None,
    })
}
pub(in crate::members) fn culture_info(name: &str, overrides: bool) -> CultureInfo {
    let canonical = exact(name).map_or(name, |p| p.name);
    CultureInfo::new(canonical, false, overrides)
}
pub(super) fn field(
    frame: &mut Frame<'_>,
    c: &CultureInfo,
    key: &str,
    span: Span,
) -> Result<Output, Error> {
    let component = |name| Value::CultureComponent(c.component(name));
    Ok(Some(match key {
        "NAME" => string(c.as_ref()),
        "ISREADONLY" => Value::Boolean(c.is_read_only()),
        "USEUSEROVERRIDE" => Value::Boolean(c.use_user_override()),
        "DATETIMEFORMAT" => component("DateTimeFormatInfo"),
        "NUMBERFORMAT" => component("NumberFormatInfo"),
        "TEXTINFO" => component("TextInfo"),
        "COMPAREINFO" => component("CompareInfo"),
        _ => {
            if exact(c).is_none()
                && let Some(field) = custom_field(c, key)
            {
                return Ok(Some(field));
            }
            let Some(p) = profile(c) else { return Ok(None) };
            match key {
                "DISPLAYNAME" => string(p.display),
                "ENGLISHNAME" => string(p.english),
                "NATIVENAME" => string(p.native),
                "IETFLANGUAGETAG" => string(p.tag),
                "TWOLETTERISOLANGUAGENAME" => string(p.two),
                "THREELETTERISOLANGUAGENAME" => string(p.three),
                "THREELETTERWINDOWSLANGUAGENAME" => string(p.windows),
                "LCID" => Value::Int32(p.lcid),
                "KEYBOARDLAYOUTID" => Value::Int32(p.keyboard),
                "CULTURETYPES" => Value::Enum("System.Globalization.CultureTypes", p.flags),
                "ISNEUTRALCULTURE" => Value::Boolean(p.flags & 1 != 0),
                "PARENT" => Value::Culture(c.parent(p.parent)),
                "CALENDAR" => component(p.calendar),
                "OPTIONALCALENDARS" => {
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
pub(super) fn component_field(c: &CultureComponent, key: &str) -> Option<Value> {
    Some(match (c.type_name, key) {
        ("CompareInfo", "NAME") | ("TextInfo", "CULTURENAME") => string(c.name.clone()),
        ("NumberFormatInfo", "NUMBERDECIMALSEPARATOR") => {
            string(Culture::lookup(&c.name, 'N')?.decimal.to_string())
        }
        ("NumberFormatInfo", "NUMBERGROUPSEPARATOR") => {
            string(Culture::lookup(&c.name, 'N')?.group.to_string())
        }
        ("DateTimeFormatInfo", key) => {
            let f = match key {
                "SHORTDATEPATTERN" => 'd',
                "LONGDATEPATTERN" => 'D',
                "LONGTIMEPATTERN" => 'T',
                "SHORTTIMEPATTERN" => 't',
                "MONTHDAYPATTERN" => 'm',
                "YEARMONTHPATTERN" => 'y',
                "ISREADONLY" => return Some(Value::Boolean(c.read_only)),
                _ => return None,
            };
            string(profile(&c.name)?.patterns(f).next()?)
        }
        (_, "ISREADONLY") => Value::Boolean(c.read_only),
        (_, "TWODIGITYEARMAX") if c.type_name.ends_with("Calendar") => {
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
            ("ToString", []) => string(c.as_ref()),
            ("Clone", []) => Value::Culture(c.writable_copy()),
            ("ClearCachedData", []) => {
                frame.clear_culture_cache();
                return Ok(None);
            }
            ("GetConsoleFallbackUICulture", []) => {
                let name = exact(c).map_or("", |p| p.fallback);
                Value::Culture(c.console_fallback(name))
            }
            ("GetFormat", [Value::Null]) => Value::Null,
            ("GetFormat", [v]) => {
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
            ("set_NumberFormat" | "set_DateTimeFormat", [v]) => {
                let ty = if self.method == "set_NumberFormat" {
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
