//! Interned NumberFormatInfo and DateTimeFormatInfo data. The generator
//! checks that separators are single characters and grouping has at most
//! two sizes. The final size repeats unless it is zero.
use super::Value;
use std::collections::BTreeMap;
use std::sync::LazyLock;

#[derive(Clone, Copy)]
struct Style {
    decimal: char,
    group: char,
    first: usize,
    next: usize,
    digits: usize,
    positive: &'static str,
    negative: &'static str,
}

#[derive(Clone, Copy)]
pub(in crate::members) struct Culture {
    pub decimal: char,
    pub group: char,
    symbols: &'static [&'static str; 7],
    style: &'static Style,
    pub calendar: &'static Calendar,
    pub two_digit_max: i64,
    pub era: &'static str,
    pub date: [&'static str; 10],
    months: [&'static [&'static str; 12]; 4],
    weekdays: [&'static [&'static str; 7]; 2],
}

struct DateProfile {
    patterns: [&'static str; 10],
    calendar: &'static str,
    two_digit_max: i64,
    era: &'static str,
}

/// Calendar years are indexed by their starting day since 0001-01-01.
/// The generated month lengths include any partial final year.
pub(in crate::members) struct Calendar {
    first_year: i64,
    minimum: i64,
    starts: Vec<i64>,
    layouts: Vec<u8>,
}

impl Calendar {
    fn new(first_year: i64, start: i64, minimum: i64, encoded: &str, years: &[[u8; 13]]) -> Self {
        let mut starts = Vec::with_capacity(encoded.len() / 2 + 1);
        starts.push(start);
        let (pairs, remainder) = encoded.as_bytes().as_chunks::<2>();
        assert!(remainder.is_empty());
        let layouts = pairs
            .iter()
            .map(|pair| {
                let layout = u8::from_str_radix(std::str::from_utf8(pair).unwrap(), 16).unwrap();
                let days = years[usize::from(layout)]
                    .iter()
                    .copied()
                    .map(i64::from)
                    .sum::<i64>();
                starts.push(starts.last().unwrap() + days);
                layout
            })
            .collect();
        Self {
            first_year,
            minimum,
            starts,
            layouts,
        }
    }

    fn months(&self, index: usize) -> Option<&'static [u8; 13]> {
        TABLE.years.get(usize::from(*self.layouts.get(index)?))
    }

    pub fn components(&self, days: i64) -> Option<(i64, usize, i64)> {
        if days < self.minimum {
            return None;
        }
        let index = self
            .starts
            .partition_point(|&start| start <= days)
            .checked_sub(1)?;
        let mut offset = days - self.starts[index];
        for (month, &length) in self.months(index)?.iter().enumerate() {
            if offset < i64::from(length) {
                return Some((self.first_year + index as i64, month + 1, offset + 1));
            }
            offset -= i64::from(length);
        }
        None
    }

    pub fn day_number(&self, year: i64, month: usize, day: i64) -> Option<i64> {
        let index = usize::try_from(year.checked_sub(self.first_year)?).ok()?;
        let (previous, current) = self
            .months(index)?
            .split_at_checked(month.checked_sub(1)?)?;
        if !(1..=i64::from(*current.first()?)).contains(&day) {
            return None;
        }
        let offset = previous.iter().copied().map(i64::from).sum::<i64>();
        let days = self.starts[index] + offset + day - 1;
        (days >= self.minimum).then_some(days)
    }

    pub fn range_error(&self, ticks: i64) -> String {
        let date = |days| {
            let (y, m, d) = TABLE.calendars["GregorianCalendar"]
                .components(days)
                .unwrap();
            format!("{m:02}/{d:02}/{y:04}")
        };
        let min = date(self.minimum);
        let max = date(self.starts.last().unwrap() - 1);
        format!(
            "Specified time is not supported in this calendar. It should be between {min} 00:00:00 (Gregorian date) and {max} 23:59:59 (Gregorian date), inclusive. (Parameter 'time')\nActual value was {ticks}."
        )
    }
}

#[derive(Default)]
struct Catalog {
    years: Vec<[u8; 13]>,
    calendars: BTreeMap<&'static str, Calendar>,
    gregorian: BTreeMap<&'static str, [usize; 11]>,
    symbols: Vec<[&'static str; 7]>,
    styles: Vec<Style>,
    dates: Vec<DateProfile>,
    months: Vec<[&'static str; 12]>,
    weekdays: Vec<[&'static str; 7]>,
    names: BTreeMap<&'static str, [usize; 11]>,
}

static TABLE: LazyLock<Catalog> = LazyLock::new(|| {
    let mut tab = Catalog::default();
    let mut sequences = Vec::new();
    for line in include_str!("cultures.tsv").lines() {
        let mut fields = line.split('\t');
        let mut next = || fields.next().unwrap();
        match next() {
            "S" => tab.symbols.push(std::array::from_fn(|_| next())),
            "F" => {
                let decimal = next().parse().unwrap();
                let group = next().parse().unwrap();
                let sizes = next();
                let (first, rest) = sizes.split_once(',').unwrap_or((sizes, sizes));
                tab.styles.push(Style {
                    decimal,
                    group,
                    first: first.parse().unwrap(),
                    next: rest.parse().unwrap(),
                    digits: next().parse().unwrap(),
                    positive: next(),
                    negative: next(),
                })
            }
            "Y" => {
                // Leap years of the Hebrew calendar have thirteen months.
                let mut lengths = [0; 13];
                for (i, length) in fields.by_ref().enumerate() {
                    lengths[i] = length.parse().expect("month length");
                }
                tab.years.push(lengths);
            }
            "L" => sequences.push(next()),
            "K" => {
                let name = next();
                let first = next().parse().unwrap();
                let start = next().parse().unwrap();
                let index: usize = next().parse().unwrap();
                tab.calendars.insert(
                    name,
                    Calendar::new(
                        first,
                        start,
                        next().parse().unwrap(),
                        sequences[index],
                        &tab.years,
                    ),
                );
            }
            "D" => tab.dates.push(DateProfile {
                patterns: std::array::from_fn(|_| next()),
                calendar: next(),
                two_digit_max: next().parse().unwrap(),
                era: next(),
            }),
            "M" => tab.months.push(std::array::from_fn(|_| next())),
            "W" => tab.weekdays.push(std::array::from_fn(|_| next())),
            kind @ ("C" | "G") => {
                let names = if kind == "G" {
                    &mut tab.gregorian
                } else {
                    &mut tab.names
                };
                names.insert(next(), std::array::from_fn(|_| next().parse().unwrap()));
            }
            _ => unreachable!("unknown generated culture row"),
        }
        assert!(fields.next().is_none());
    }
    tab
});

impl Culture {
    pub fn calendar_by_name(name: &str) -> Option<&'static Calendar> {
        TABLE.calendars.get(name)
    }
    pub fn provider(provider: &Value) -> Option<Self> {
        Self::for_provider(provider, false, 'N')
    }
    pub fn for_provider(provider: &Value, date: bool, kind: char) -> Option<Self> {
        match provider {
            Value::Null => Self::lookup(&pwsh_runtime::current_culture(), kind),
            Value::Culture(c) => {
                let (name, overrides) = c.format_settings(date);
                Self::lookup_with_overrides(&name, kind, overrides)
            }
            Value::CultureComponent(c)
                if matches!(c.type_name, "NumberFormatInfo" | "DateTimeFormatInfo") =>
            {
                if date == (c.type_name == "DateTimeFormatInfo") {
                    Self::lookup_with_overrides(&c.name, kind, c.use_user_override)
                } else {
                    Self::lookup(&pwsh_runtime::current_culture(), kind)
                }
            }
            _ => None,
        }
    }
    pub fn lookup(name: &str, kind: char) -> Option<Self> {
        Self::lookup_with_overrides(name, kind, true)
    }
    pub fn lookup_with_overrides(name: &str, kind: char, overrides: bool) -> Option<Self> {
        let name = name.to_ascii_lowercase();
        let lookup = |key: &str| match kind {
            'U' => TABLE.gregorian.get(key).or_else(|| TABLE.names.get(key)),
            _ => TABLE.names.get(key),
        };
        let row = lookup(&name)
            .or_else(|| lookup(name.split_once(['-', '_'])?.0))
            .or_else(|| {
                lookup(&pwsh_runtime::host_culture().to_ascii_lowercase())
                    .filter(|_| !pwsh_runtime::host_culture().is_empty())
            })
            .or_else(|| lookup("en-us"))?;
        let date = &TABLE.dates[row[4]];
        let style = &TABLE.styles[row[match kind {
            'C' => 2,
            'P' => 3,
            _ => 1,
        }]];
        Some(Self {
            decimal: style.decimal,
            group: style.group,
            style,
            symbols: &TABLE.symbols[row[0]],
            date: {
                let mut patterns = date.patterns;
                if let Some((pattern, separator)) =
                    crate::members::calendar::short_date(&name, overrides)
                {
                    patterns[0] = pattern;
                    patterns[4] = separator;
                }
                patterns
            },
            era: date.era,
            two_digit_max: date.two_digit_max,
            calendar: &TABLE.calendars[date.calendar],
            months: std::array::from_fn(|i| &TABLE.months[row[5 + i]]),
            weekdays: std::array::from_fn(|i| &TABLE.weekdays[row[9 + i]]),
        })
    }
    pub fn month(&self, number: usize, abbreviated: bool, genitive: bool) -> &'static str {
        self.months[2 * usize::from(genitive) + usize::from(abbreviated)][number - 1]
    }
    pub fn weekday(&self, number: usize, abbreviated: bool) -> &'static str {
        self.weekdays[usize::from(abbreviated)][number]
    }
    pub fn parse_month(&self, text: &str) -> Option<usize> {
        find_name(&self.months, text).map(|i| i + 1)
    }
    pub fn parse_weekday(&self, text: &str) -> Option<usize> {
        find_name(&self.weekdays, text)
    }
    pub fn month_first(&self) -> bool {
        self.date[0].find('M') < self.date[0].find('d')
    }
    pub fn sign(&self, negative: bool) -> &'static str {
        self.symbols[usize::from(negative)]
    }
    pub fn infinity(&self, negative: bool) -> &'static str {
        self.symbols[2 + usize::from(negative)]
    }
    pub fn nan(&self) -> &'static str {
        self.symbols[4]
    }
    pub fn percent(&self) -> &'static str {
        self.symbols[5]
    }
    pub fn per_mille(&self) -> &'static str {
        self.symbols[6]
    }
    pub fn precision(&self) -> usize {
        self.style.digits
    }
    pub fn group_at(&self, remaining: usize) -> bool {
        let Style { first, next, .. } = *self.style;
        first != 0 && remaining >= first && (remaining - first).is_multiple_of(next)
    }
    pub fn group_digits(&self, text: &str) -> String {
        let mut s = String::new();
        for (i, c) in text.chars().enumerate() {
            if i > 0 && self.group_at(text.len() - i) {
                s.push(self.group)
            }
            s.push(c)
        }
        s
    }
    pub fn decorate(&self, number: String, negative: bool) -> String {
        let pattern = if negative {
            self.style.negative
        } else {
            self.style.positive
        };
        if pattern == "#" {
            number
        } else {
            pattern.replace('#', &number)
        }
    }
    pub fn localize(&self, digits: &str) -> String {
        digits
            .replace('.', &self.decimal.to_string())
            .replace('-', self.sign(true))
            .replace('+', self.sign(false))
    }
}

fn find_name<const N: usize>(variants: &[&[&str; N]], text: &str) -> Option<usize> {
    let needle = text.trim_end_matches(['.', ',']);
    if !needle.contains(char::is_alphabetic) {
        return None;
    }
    let folded = needle.to_lowercase();
    variants.iter().find_map(|names| {
        names
            .iter()
            .position(|name| name.trim_end_matches('.').to_lowercase() == folded)
    })
}
