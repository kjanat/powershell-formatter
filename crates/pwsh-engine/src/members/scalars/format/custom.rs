use super::*;

// Quoted and escaped symbols never participate in scaling, grouping,
// exponent detection or section selection.
#[derive(Clone, Copy)]
enum Token {
    Digit(bool),
    Point,
    Comma,
    Percent,
    PerMille,
    Exponent(char, bool, usize),
    Literal(char),
}

fn parse(pattern: &str) -> Vec<Vec<Token>> {
    let mut sections = Vec::new();
    let mut tokens = Vec::new();
    let mut input = pattern.chars().peekable();
    while let Some(c) = input.next() {
        tokens.push(match c {
            ';' => {
                sections.push(std::mem::take(&mut tokens));
                if sections.len() == 3 {
                    return sections;
                }
                continue;
            }
            '"' | '\'' => {
                for ch in input.by_ref() {
                    if ch == c {
                        break;
                    }
                    tokens.push(Token::Literal(ch));
                }
                continue;
            }
            '\\' => Token::Literal(input.next().unwrap_or('\\')),
            '0' | '#' => Token::Digit(c == '0'),
            '.' => Token::Point,
            ',' => Token::Comma,
            '%' => Token::Percent,
            '‰' => Token::PerMille,
            'E' | 'e' => {
                let mut tail = input.clone();
                let plus = tail.peek() == Some(&'+');
                if matches!(tail.peek(), Some('+' | '-')) {
                    tail.next();
                }
                let mut width: usize = 0;
                while tail.peek() == Some(&'0') {
                    width += 1;
                    tail.next();
                }
                if width > 0 {
                    input = tail;
                    Token::Exponent(c, plus, width.min(10))
                } else {
                    Token::Literal(c)
                }
            }
            _ => Token::Literal(c),
        })
    }
    sections.push(tokens);
    sections
}

impl Digits {
    pub(super) fn custom(&mut self, pattern: &str, culture: &Culture) -> String {
        let sections = parse(pattern);
        let mut section = if self.digits == b"0" {
            2
        } else if self.negative {
            1
        } else {
            0
        };
        loop {
            if sections.get(section).is_none_or(Vec::is_empty) {
                section = 0
            }
            let tokens = &sections[section];
            let mut whole = 0;
            let mut places = 0;
            let mut required = 0;
            let mut first_zero = None;
            let mut decimal = false;
            let mut commas = 0;
            let mut grouped = false;
            let mut scientific = false;
            let mut scale = 0;
            for token in tokens {
                match token {
                    Token::Digit(zero) if decimal => {
                        places += 1;
                        if *zero {
                            required = places
                        }
                    }
                    Token::Digit(zero) => {
                        if *zero && first_zero.is_none() {
                            first_zero = Some(whole)
                        }
                        grouped |= commas != 0;
                        commas = 0;
                        whole += 1;
                    }
                    Token::Point => decimal = true,
                    Token::Comma if !decimal && whole > 0 => commas += 1,
                    Token::Percent => scale += 2,
                    Token::PerMille => scale += 3,
                    Token::Exponent(..) => scientific = true,
                    _ => {}
                }
            }
            self.shift(scale - 3 * commas);
            self.round(if scientific {
                (whole + places) as i32
            } else {
                self.point + places as i32
            });
            if self.digits == b"0"
                && section != 2
                && (section == 1 || sections.get(2).is_some_and(|s| !s.is_empty()))
            {
                section = 2;
                self.negative = false;
                continue;
            }
            let mut exponent = 0;
            if scientific {
                if self.digits != b"0" {
                    exponent = self.point - whole as i32;
                }
                self.point = whole as i32;
            }
            let text = self.fixed(places, culture, false);
            let (integer, frac) = text.split_once(culture.decimal).unwrap_or((&text, ""));
            let min = if scientific {
                whole
            } else {
                whole - first_zero.unwrap_or(whole)
            };
            let integer = if min == 0 && integer == "0" {
                String::new()
            } else {
                "0".repeat(min.saturating_sub(integer.len())) + integer
            };
            let frac = &frac[..required.max(frac.trim_end_matches('0').len())];
            let mut out = String::new();
            let mut left = whole;
            let mut after = 0;
            let mut point = false;
            let mut i = 0;
            for token in tokens {
                // Extra leading digits go before the first integer placeholder.
                if !point && matches!(token, Token::Digit(_) | Token::Point) {
                    let needed = left.saturating_sub(usize::from(matches!(token, Token::Digit(_))));
                    while integer.len() - i > needed {
                        let rem = integer.len() - i;
                        if grouped && i != 0 && culture.group_at(rem) {
                            out.push(culture.group)
                        }
                        out.push(integer.as_bytes()[i] as char);
                        i += 1;
                    }
                }
                match *token {
                    Token::Digit(_) if point => {
                        if let Some(c) = frac.as_bytes().get(after) {
                            out.push(*c as char)
                        }
                        after += 1;
                    }
                    Token::Digit(_) => left = left.saturating_sub(1),
                    Token::Point => {
                        if !point && !frac.is_empty() {
                            out.push(culture.decimal)
                        }
                        point = true
                    }
                    Token::Comma => {}
                    Token::Percent => out.push_str(culture.percent()),
                    Token::PerMille => out.push_str(culture.per_mille()),
                    Token::Literal(c) => out.push(c),
                    Token::Exponent(c, plus, width) => {
                        out.push(c);
                        if exponent < 0 {
                            out.push_str(culture.sign(true))
                        } else if plus {
                            out.push_str(culture.sign(false))
                        }
                        out.push_str(&format!("{:0width$}", exponent.unsigned_abs()))
                    }
                }
            }
            if self.negative && section == 0 && !out.is_empty() {
                out.insert_str(0, culture.sign(true))
            }
            return out;
        }
    }
}
