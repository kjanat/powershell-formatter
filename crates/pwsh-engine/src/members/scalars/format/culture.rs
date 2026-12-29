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
pub(in crate::members::scalars) struct Culture {
    pub decimal: char,
    pub group: char,
    symbols: &'static [&'static str; 7],
    style: &'static Style,
    pub date: &'static [&'static str; 10],
    months: [&'static [&'static str; 12]; 4],
    weekdays: [&'static [&'static str; 7]; 2],
}

struct Catalog {
    symbols: Vec<[&'static str; 7]>,
    styles: Vec<Style>,
    dates: Vec<[&'static str; 10]>,
    months: Vec<[&'static str; 12]>,
    weekdays: Vec<[&'static str; 7]>,
    names: BTreeMap<&'static str, [usize; 11]>,
}

static TABLE: LazyLock<Catalog> = LazyLock::new(|| {
    let mut tab = Catalog {
        symbols: vec![],
        styles: vec![],
        dates: vec![],
        months: vec![],
        weekdays: vec![],
        names: BTreeMap::new(),
    };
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
            "D" => tab.dates.push(std::array::from_fn(|_| next())),
            "M" => tab.months.push(std::array::from_fn(|_| next())),
            "W" => tab.weekdays.push(std::array::from_fn(|_| next())),
            "C" => {
                tab.names
                    .insert(next(), std::array::from_fn(|_| next().parse().unwrap()));
            }
            _ => unreachable!("unknown generated culture row"),
        }
        assert!(fields.next().is_none());
    }
    tab
});

impl Culture {
    pub fn provider(provider: &Value) -> Option<Self> {
        Self::lookup(
            match provider {
                Value::Null => "en-US",
                Value::Culture(s) => s.as_ref(),
                _ => return None,
            },
            'N',
        )
    }
    pub fn lookup(name: &str, kind: char) -> Option<Self> {
        let row = TABLE.names.get(name.to_ascii_lowercase().as_str())?;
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
            date: &TABLE.dates[row[4]],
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
