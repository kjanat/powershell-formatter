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
    Literal(u16),
}

fn parse(pattern: impl Iterator<Item = u16> + Clone) -> Vec<Vec<Token>> {
    let mut sections = Vec::new();
    let mut tokens = Vec::new();
    let mut input = pattern.peekable();
    while let Some(unit) = input.next() {
        // Only BMP symbols have syntax. Preserve every other code unit,
        // including both paired and unpaired surrogates, as a literal.
        let Some(c) = char::from_u32(u32::from(unit)) else {
            tokens.push(Token::Literal(unit));
            continue;
        };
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
                    if ch == unit {
                        break;
                    }
                    tokens.push(Token::Literal(ch));
                }
                continue;
            }
            '\\' => match input.next() {
                Some(escaped) => Token::Literal(escaped),
                None => break,
            },
            '0' | '#' => Token::Digit(c == '0'),
            '.' => Token::Point,
            ',' => Token::Comma,
            '%' => Token::Percent,
            '‰' => Token::PerMille,
            'E' | 'e' => {
                let mut tail = input.clone();
                let plus = tail.peek() == Some(&u16::from(b'+'));
                if plus || tail.peek() == Some(&u16::from(b'-')) {
                    tail.next();
                }
                let mut width: usize = 0;
                while tail.peek() == Some(&u16::from(b'0')) {
                    width += 1;
                    tail.next();
                }
                if width > 0 {
                    input = tail;
                    Token::Exponent(c, plus, width.min(10))
                } else {
                    Token::Literal(unit)
                }
            }
            _ => Token::Literal(unit),
        })
    }
    sections.push(tokens);
    sections
}

impl Digits {
    pub(super) fn custom(
        &mut self,
        pattern: impl Iterator<Item = u16> + Clone,
        culture: &Culture,
    ) -> Value {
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
            let mut out = Vec::new();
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
                            out.push(culture.group as u16)
                        }
                        out.push(u16::from(integer.as_bytes()[i]));
                        i += 1;
                    }
                }
                match *token {
                    Token::Digit(_) if point => {
                        if let Some(c) = frac.as_bytes().get(after) {
                            out.push(u16::from(*c))
                        }
                        after += 1;
                    }
                    Token::Digit(_) => left = left.saturating_sub(1),
                    Token::Point => {
                        if !point && !frac.is_empty() {
                            out.push(culture.decimal as u16)
                        }
                        point = true
                    }
                    Token::Comma => {}
                    Token::Percent => out.extend(culture.percent().encode_utf16()),
                    Token::PerMille => out.extend(culture.per_mille().encode_utf16()),
                    Token::Literal(c) => out.push(c),
                    Token::Exponent(c, plus, width) => {
                        out.push(c as u16);
                        if exponent < 0 {
                            out.extend(culture.sign(true).encode_utf16())
                        } else if plus {
                            out.extend(culture.sign(false).encode_utf16())
                        }
                        out.extend(format!("{:0width$}", exponent.unsigned_abs()).encode_utf16())
                    }
                }
            }
            if self.negative && section == 0 && !out.is_empty() {
                out.splice(..0, culture.sign(true).encode_utf16());
            }
            return Value::from_utf16(&out);
        }
    }
}
