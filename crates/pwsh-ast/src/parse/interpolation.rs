//! Expand one protected string or generic token without splicing the inner
//! scanner's tokens into the formatter stream.
use super::K;
use super::Mode;
use super::Node;
use super::NodeId;
use super::ParseError;
use super::Parser;
use super::Span;
use super::scan_errors;
use crate::StringConstantType as Style;
use crate::TokenFlags;

fn single(c: char) -> bool {
    matches!(c, '\'' | '\u{2018}'..='\u{201b}')
}
fn double(c: char) -> bool {
    matches!(c, '"' | '\u{201c}'..='\u{201e}')
}
pub(super) fn is_special(c: char) -> bool {
    matches!(c, '$' | '`') || single(c) || double(c)
}

fn escaped(chars: &mut std::str::Chars<'_>) -> char {
    match chars.next().unwrap_or('`') {
        '0' => '\0',
        'a' => '\x07',
        'b' => '\x08',
        'e' => '\x1b',
        'f' => '\x0c',
        'n' => '\n',
        'r' => '\r',
        't' => '\t',
        'v' => '\x0b',
        'u' if chars.as_str().starts_with('{') => {
            let mut digits = chars.as_str()[1..].chars();
            let mut value = 0;
            for n in 0..=6 {
                match digits.next() {
                    Some('}') if n > 0 => {
                        *chars = digits;
                        return char::from_u32(value).unwrap_or(char::REPLACEMENT_CHARACTER);
                    }
                    Some(c) if c.is_ascii_hexdigit() => {
                        value = 16 * value + c.to_digit(16).unwrap()
                    }
                    _ => break,
                }
            }
            'u'
        }
        other => other,
    }
}

impl Parser<'_> {
    // 'inner' is a subslice of the original token with the delimiters removed.
    pub(super) fn expandable(
        &mut self,
        token: Span,
        content: Span,
        string_constant_type: Style,
    ) -> NodeId {
        let Span { start, end } = content;
        let inner = content.text(self.source);
        let here = string_constant_type == Style::DoubleQuotedHereString;
        let generic = string_constant_type == Style::BareWord;
        let mut quoted = (!generic && !here).then_some(false);
        let mut value = String::with_capacity(inner.len());
        let mut nested_expressions = vec![];
        let mut literal_segments = vec![];
        let mut literal_start = 0;
        let mut chars = inner.chars();
        while let Some(c) = chars.next() {
            if let Some(is_single) = quoted {
                let delimiter = if is_single { single } else { double };
                if delimiter(c) {
                    if chars.as_str().starts_with(delimiter) {
                        value.push(chars.next().unwrap());
                    } else {
                        quoted = None;
                    }
                    continue;
                }
                if is_single {
                    value.push(c);
                    continue;
                }
            } else if generic && (single(c) || double(c)) {
                quoted = Some(single(c));
                continue;
            }
            if c == '`' {
                value.push(escaped(&mut chars));
                continue;
            }
            if c == '$' {
                let at = end - chars.as_str().len() - 1;
                let rest = &inner[at - start..];
                let expansion = if rest.starts_with("$(") {
                    let scan = Subexpression::scan(rest, here);
                    let span = Span::new(at, at + scan.len);
                    let child = self.substitution(span, scan);
                    Some((child, span))
                } else {
                    self.variable_in_string(Span::new(at, end))
                };
                if let Some((child, span)) = expansion {
                    literal_segments.push(literal_start..value.len());
                    value.push_str(span.text(self.source));
                    nested_expressions.push(child);
                    literal_start = value.len();
                    chars = inner[span.end - start..].chars();
                    continue;
                }
            }
            value.push(c);
        }
        let node = if nested_expressions.is_empty() {
            Node::StringConstantExpression {
                value,
                string_constant_type,
            }
        } else {
            literal_segments.push(literal_start..value.len());
            Node::ExpandableStringExpression {
                value,
                string_constant_type,
                nested_expressions,
                literal_segments,
            }
        };
        self.add(token, node)
    }

    fn variable_in_string(&mut self, remaining: Span) -> Option<(NodeId, Span)> {
        let mut input = self.input.nested(remaining)?;
        input.set_mode(Mode::ExprOperand);
        let t = input.peek()?;
        if t.kind != K::Variable || t.span.len() == 1 {
            return None;
        }
        let span = t.span;
        let text = t.text(self.source);
        if t.flags.contains(TokenFlags::UNTERMINATED) {
            // Generic words already scan braced variables. Quoted strings
            // skip their contents, so only those need a nested diagnostic.
            if !self
                .input
                .diagnostics()
                .iter()
                .any(|d| d.code == super::DiagnosticCode::UnterminatedVariable && d.span == span)
            {
                self.incomplete(
                    "IncompleteDollarVariableReference",
                    Span::new(span.start + 1, span.end),
                );
            }
        } else if text.ends_with(':') {
            self.error(
                if text == "$:" {
                    "InvalidVariableReference"
                } else {
                    "InvalidVariableReferenceWithDrive"
                },
                span,
            );
        } else if text == "${}" {
            self.error("EmptyVariableReference", Span::new(span.end - 1, span.end));
            let id = self.add(
                span,
                Node::VariableExpression {
                    variable_path: ":Error:".into(),
                    splatted: false,
                },
            );
            return Some((id, span));
        }
        // Only the variable belongs to this substitution. A following dot
        // or bracket is literal text unless inside a parenthesized expression.
        let child = self.input.nested(span)?;
        let outer = std::mem::replace(&mut self.input, child);
        let variable = self.primary(false);
        let id = self.member_access(variable);
        self.input = outer;
        Some((id, span))
    }

    fn incomplete(&mut self, id: &'static str, span: Span) {
        self.errors.push(ParseError {
            phase: super::DiagnosticPhase::Lexical,
            id,
            span,
            incomplete_input: true,
            synthetic_eof: false,
        });
    }

    fn substitution(&mut self, span: Span, scan: Subexpression) -> NodeId {
        if !scan.complete {
            self.incomplete("IncompleteDollarSubexpressionReference", span);
        }
        let mark = self.errors.len();
        let id = if scan.skips.is_empty() {
            let child = self
                .input
                .nested(span)
                .expect("subexpression inside its token");
            let outer = std::mem::replace(&mut self.input, child);
            let id = self.parse_substitution(span.end, scan.complete);
            self.input = outer;
            id
        } else {
            self.decoded_substitution(span, &scan)
        };
        // IsAtEndOfScript compares the absolute UTF-16 diagnostic offset
        // with the length of the innermost decoded substitution. Wait until
        // all enclosing strings have restored the original source offsets.
        if self.substitution_units.is_none() {
            let errors = self.errors[mark..]
                .iter_mut()
                .filter(|e| e.id == "ExpectedValueExpression");
            for (error, units) in errors.zip(self.value_error_limits.drain(..)) {
                error.incomplete_input = self.source[..error.span.end]
                    .encode_utf16()
                    .take(units)
                    .count()
                    == units;
            }
        }
        id
    }

    fn decoded_substitution(&mut self, span: Span, scan: &Subexpression) -> NodeId {
        // Escaped and doubled double quotes lose a character before nested
        // scanning. Parse that spelling, then restore every source location.
        let mark = self.tree.checkpoint();
        let mut nested = Parser::new(&scan.decoded);
        nested.depth = self.depth;
        nested.context = self.context;
        nested.in_workflow = self.in_workflow;
        self.tree.swap_arena(&mut nested.tree);
        let id = nested.parse_substitution(scan.decoded.len(), scan.complete);
        let map = |at| scan.offset(at) + span.start;
        let restore = |s: Span| Span::new(map(s.start), map(s.end));
        self.tree.swap_arena(&mut nested.tree);
        self.tree.remap(mark, restore);
        for e in nested.errors.iter_mut().chain(&mut nested.semantic_errors) {
            e.span = restore(e.span);
        }
        self.errors.extend(nested.errors);
        self.value_error_limits.extend(nested.value_error_limits);
        self.semantic_errors.extend(nested.semantic_errors);
        id
    }

    fn parse_substitution(&mut self, end: usize, complete: bool) -> NodeId {
        let mark = self.errors.len();
        let open = self
            .take(K::DollarParen)
            .expect("substitution starts with $(");
        let units = self.source[open.span.start..end].encode_utf16().count();
        let outer = self.substitution_units.replace(units);
        let id = self.subexpression(open);
        self.substitution_units = outer;
        let mut scan = vec![];
        scan_errors(&mut scan, self.input.diagnostics().to_vec(), end);
        self.errors.splice(mark..mark, scan);
        for e in &mut self.errors[mark..] {
            if e.id == "MissingEndParenthesisInSubexpression" && !complete {
                e.span = Span::new(end, end);
                e.incomplete_input = true;
                e.synthetic_eof = true;
            }
        }
        id
    }
}

// Match Tokenizer.ScanSubExpression. Parentheses are counted before
// PowerShell parses the interior. Here-strings do not collapse quotes.
#[derive(Default)]
struct Subexpression {
    len: usize,
    complete: bool,
    decoded: String,
    // (offset in decoded text, total bytes skipped after this point)
    skips: Vec<(usize, usize)>,
}
impl Subexpression {
    fn scan(text: &str, here: bool) -> Self {
        let mut result = Self::default();
        let mut chars = text.char_indices().peekable();
        let mut depth = 0;
        let mut copied = 0;
        while let Some((at, c)) = chars.next() {
            if !here && (c == '`' || double(c)) && chars.peek().is_some_and(|&(_, q)| double(q)) {
                result.decoded.push_str(&text[copied..at]);
                copied = chars.next().unwrap().0;
                let offset = result.decoded.len();
                result.skips.push((offset, copied - offset));
            } else if c == '(' {
                depth += 1;
            } else if c == ')' {
                depth -= 1;
                if depth == 0 {
                    result.complete = true;
                    result.len = at + 1;
                    break;
                }
            }
        }
        if !result.complete {
            result.len = text.len()
        }
        if copied != 0 {
            result.decoded.push_str(&text[copied..result.len]);
        }
        result
    }
    fn offset(&self, at: usize) -> usize {
        let count = self.skips.partition_point(|&(offset, _)| offset < at);
        at + self.skips[..count]
            .last()
            .map_or(0, |&(_, skipped)| skipped)
    }
}
