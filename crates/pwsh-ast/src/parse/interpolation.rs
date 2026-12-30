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

// Lookahead and parsing must agree about the extent of every variable.
// In particular the second dollar in $$ cannot also start a substitution.
struct Pieces<'a> {
    chars: std::str::Chars<'a>,
    end: usize,
    generic: bool,
    quoted: Option<bool>,
    decoded: bool,
}

enum Piece {
    Literal(char),
    Variable(crate::Token),
    Substitution(Span),
}

impl<'a> Pieces<'a> {
    fn new(source: &'a str, content: Span, style: Style) -> Self {
        Self {
            chars: content.text(source).chars(),
            end: content.end,
            generic: style == Style::BareWord,
            quoted: (style == Style::DoubleQuoted).then_some(false),
            decoded: false,
        }
    }

    fn next(&mut self, input: &pwsh_parser::Cursor<'_>) -> Option<Piece> {
        loop {
            let c = self.chars.next()?;
            if let Some(is_single) = self.quoted {
                let delimiter = if is_single { single } else { double };
                if delimiter(c) {
                    self.decoded = true;
                    if self.chars.as_str().starts_with(delimiter) {
                        return Some(Piece::Literal(self.chars.next()?));
                    }
                    self.quoted = None;
                    continue;
                }
                if is_single {
                    return Some(Piece::Literal(c));
                }
            } else if self.generic && (single(c) || double(c)) {
                self.decoded = true;
                self.quoted = Some(single(c));
                continue;
            }
            if c == '`' {
                self.decoded = true;
                return Some(Piece::Literal(escaped(&mut self.chars)));
            }
            if c != '$' {
                return Some(Piece::Literal(c));
            }
            let rest = self.chars.as_str();
            let at = self.end - rest.len() - 1;
            let remaining = Span::new(at, self.end);
            if rest.starts_with('(') {
                let span = input.subexpression(remaining)?.span;
                self.chars = rest[span.len() - 1..].chars();
                return Some(Piece::Substitution(span));
            }
            let mut probe = input.nested(remaining)?;
            probe.set_mode(Mode::ExprOperand);
            if let Some(t) = probe.peek()
                && t.kind == K::Variable
                && t.span.len() > 1
            {
                self.chars = rest[t.span.len() - 1..].chars();
                return Some(Piece::Variable(t));
            }
            return Some(Piece::Literal(c));
        }
    }
}

impl Parser<'_> {
    // 'inner' is a subslice of the original token with the delimiters removed.
    pub(super) async fn expandable(
        &mut self,
        token: Span,
        content: Span,
        string_constant_type: Style,
    ) -> NodeId {
        let mut pieces = Pieces::new(self.source, content, string_constant_type);
        let here = string_constant_type == Style::DoubleQuotedHereString;
        let mut value = String::new();
        let mut expansions = Vec::new();
        let mut expanded_bytes = 0;
        let mut nested_expressions = vec![];
        let mut literal_segments = vec![];
        let mut literal_start = 0;
        while let Some(piece) = pieces.next(&self.input) {
            let (child, span) = match piece {
                Piece::Literal(c) => {
                    value.push(c);
                    continue;
                }
                Piece::Variable(t) => (self.variable_in_string(t), t.span),
                Piece::Substitution(span) => {
                    let bounds = self
                        .input
                        .subexpression(span)
                        .expect("indexed substitution");
                    let (scan, next) = self.scan_substitution(bounds, here);
                    let previous = std::mem::replace(&mut self.quotes, next);
                    let child = self.substitution(span, scan).await;
                    self.quotes = previous;
                    (child, span)
                }
            };
            literal_segments.push(literal_start..value.len() + expanded_bytes);
            let quotes = self.quotes.as_ref().filter(|q| q.target == span.start);
            let layers = quotes.map_or(0, |q| q.layers);
            pieces.decoded |= layers != 0;
            expansions.push((value.len(), span, layers));
            expanded_bytes += span.len() - quotes.map_or(0, QuoteView::removed);
            nested_expressions.push(child);
            literal_start = value.len() + expanded_bytes;
        }
        let node = if nested_expressions.is_empty() {
            Node::StringConstantExpression {
                value,
                string_constant_type,
            }
        } else {
            literal_segments.push(literal_start..value.len() + expanded_bytes);
            let text = self.tree.shared_source();
            let value = if pieces.decoded {
                crate::AstText::interpolated(text, content, value, expansions)
            } else {
                crate::AstText::slice(text, content)
            };
            Node::ExpandableStringExpression {
                value,
                string_constant_type,
                nested_expressions,
                literal_segments,
            }
        };
        self.add(token, node)
    }

    fn variable_in_string(&mut self, t: crate::Token) -> NodeId {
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
            return self.add(
                span,
                Node::VariableExpression {
                    variable_path: ":Error:".into(),
                    splatted: false,
                },
            );
        }
        // Only the variable belongs to this substitution. A following dot
        // or bracket is literal text unless inside a parenthesized expression.
        let node = self.variable(t, false);
        let variable = self.add(span, node);
        if self.is_using(variable) {
            self.add(
                span,
                Node::UsingExpression {
                    sub_expression: variable,
                },
            )
        } else {
            variable
        }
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

    async fn substitution(&mut self, span: Span, scan: Subexpression) -> NodeId {
        if !scan.complete {
            self.incomplete("IncompleteDollarSubexpressionReference", span);
        }
        // The nested cursor knows whether a missing operand is at EOF.
        // Remapping a diagnostic into its enclosing string must preserve that.
        if scan.skips.is_empty() {
            let child = self
                .input
                .nested(span)
                .expect("subexpression inside its token");
            let outer = std::mem::replace(&mut self.input, child);
            let id = self.parse_substitution(span.end, scan.complete).await;
            self.input = outer;
            id
        } else {
            self.decoded_substitution(span, scan).await
        }
    }

    async fn decoded_substitution(&mut self, span: Span, scan: Subexpression) -> NodeId {
        // Escaped and doubled double quotes lose a character before nested
        // scanning. Parse that spelling, then restore every source location.
        let mark = self.tree.checkpoint();
        let decoded = self.strings.alloc_str(&scan.decoded);
        let mut nested = Parser::new(decoded, self.strings, self.driver.clone(), self.limits);
        nested.uppercase = self.uppercase;
        nested.depth = self.depth;
        nested.context = self.context;
        nested.in_workflow = self.in_workflow;
        self.tree.swap_arena(&mut nested.tree);
        let complete = scan.complete;
        self.driver
            .upgrade()
            .expect("active parser")
            .origins
            .borrow_mut()
            .push((span.start, scan));
        let id = nested.parse_substitution(decoded.len(), complete).await;
        nested.merge_substitution_errors();
        let (_, scan) = self
            .driver
            .upgrade()
            .expect("active parser")
            .origins
            .borrow_mut()
            .pop()
            .expect("decoded string");
        let map = |at| scan.offset(at) + span.start;
        let restore = |s: Span| Span::new(map(s.start), map(s.end));
        self.tree.swap_arena(&mut nested.tree);
        self.tree.remap(mark, restore);
        for e in nested.errors.iter_mut().chain(&mut nested.semantic_errors) {
            e.span = restore(e.span);
        }
        self.errors.extend(nested.errors);
        self.semantic_errors.extend(nested.semantic_errors);
        id
    }

    async fn parse_substitution(&mut self, end: usize, complete: bool) -> NodeId {
        // Save the insertion point in opening order. Inserting a scan at
        // the front on every unwind would move the entire nested suffix.
        let mark = self.errors.len();
        let slot = self.substitution_errors.len();
        self.substitution_errors.push((mark, Vec::new()));
        let outermost_missing = !complete && !self.incomplete_substitution;
        self.incomplete_substitution |= !complete;
        let open = self
            .take(K::DollarParen)
            .expect("substitution starts with $(");
        let id = self.subexpression(open).await;
        scan_errors(
            &mut self.substitution_errors[slot].1,
            self.input.diagnostics().to_vec(),
            end,
        );
        if outermost_missing {
            self.incomplete_substitution = false;
            for e in &mut self.errors[mark..] {
                if e.id == "MissingEndParenthesisInSubexpression" {
                    e.span = Span::new(end, end);
                    e.incomplete_input = true;
                    e.synthetic_eof = true;
                }
            }
        }
        id
    }

    pub(super) fn merge_substitution_errors(&mut self) {
        let count: usize = self
            .substitution_errors
            .iter()
            .map(|(_, errors)| errors.len())
            .sum();
        if count == 0 {
            return;
        }
        let mut merged = Vec::with_capacity(self.errors.len() + count);
        let mut errors = self.errors.drain(..);
        let mut from = 0;
        for (at, scan) in self.substitution_errors.drain(..) {
            merged.extend(errors.by_ref().take(at - from));
            merged.extend(scan);
            from = at;
        }
        merged.extend(errors);
        self.errors = merged;
    }
}

// Match Tokenizer.ScanSubExpression. Parentheses are counted before
// PowerShell parses the interior. Here-strings do not collapse quotes.
#[derive(Default)]
pub(super) struct Subexpression {
    complete: bool,
    decoded: String,
    // (offset in decoded text, total bytes skipped after this point)
    skips: Vec<(usize, usize)>,
}
impl Subexpression {
    fn decode(&mut self, source: &str, span: Span, skips: impl Iterator<Item = Span>) {
        let mut copied = span.start;
        for skip in skips {
            self.decoded.push_str(&source[copied..skip.start]);
            copied = skip.end;
            let offset = self.decoded.len();
            self.skips.push((offset, copied - span.start - offset));
        }
        self.decoded.push_str(&source[copied..span.end]);
    }

    pub(super) fn offset(&self, at: usize) -> usize {
        let count = self.skips.partition_point(|&(offset, _)| offset < at);
        at + self.skips[..count]
            .last()
            .map_or(0, |&(_, skipped)| skipped)
    }
}

// When a quote escape lies inside another protected substitution, decoding
// it cannot change the enclosing token boundaries. Carry the layer count to
// the scanner that will actually see the quote. All intermediate strings
// share cumulative byte counts, so adding another layer takes constant space.
pub(super) struct QuoteView {
    target: usize,
    layers: usize,
    cumulative: std::rc::Rc<[usize]>,
}

impl QuoteView {
    fn removed(&self) -> usize {
        self.cumulative[self.layers.min(self.cumulative.len() - 1)]
    }
}

impl Parser<'_> {
    fn scan_substitution(
        &self,
        bounds: pwsh_parser::Subexpression<'_>,
        here: bool,
    ) -> (Subexpression, Option<QuoteView>) {
        let span = bounds.span;
        let mut scan = Subexpression {
            complete: bounds.complete,
            ..Default::default()
        };
        let Some(first) = bounds.quote_escapes.first() else {
            return (scan, None);
        };
        let prior = self.quotes.as_ref().filter(|q| q.target == span.start);
        let layers = prior.map_or(0, |q| q.layers) + usize::from(!here);
        if layers == 0 {
            return (scan, None);
        }
        if let Some(target) =
            self.protected_child(span, *first, *bounds.quote_escapes.last().unwrap())
        {
            let cumulative = if let Some(view) = prior {
                view.cumulative.clone()
            } else {
                let mut sizes = vec![0];
                for (skip, layer) in pwsh_parser::quote_deletions(span.text(self.source)) {
                    if sizes.len() <= layer {
                        sizes.resize(layer + 1, 0);
                    }
                    sizes[layer] += skip.len();
                }
                for i in 1..sizes.len() {
                    sizes[i] += sizes[i - 1];
                }
                sizes.into()
            };
            return (
                scan,
                Some(QuoteView {
                    target,
                    layers,
                    cumulative,
                }),
            );
        }
        if layers == 1 {
            scan.decode(self.source, span, bounds.quote_escapes.iter().copied());
        } else {
            let removed = pwsh_parser::quote_deletions(span.text(self.source));
            scan.decode(
                self.source,
                span,
                removed
                    .into_iter()
                    .filter(|(_, n)| *n <= layers)
                    .map(|(s, _)| Span::new(s.start + span.start, s.end + span.start)),
            );
        }
        (scan, None)
    }

    // Only defer when a string expression shields every escape
    // inside one child. The lexer skips the child without inspecting
    // its quotes. Stop at any ambiguity and decode before tokenization.
    fn protected_child(&self, span: Span, first: Span, last: Span) -> Option<usize> {
        let mut probe = self.input.nested(span)?;
        probe.advance()?; // $(
        let token = loop {
            let t = probe.advance()?;
            if t.span.end > first.start {
                break t;
            }
        };
        if token.span.start >= first.start || token.span.end <= last.end {
            return None;
        }
        let (content, style) = match token.kind {
            K::StringExpandable => {
                let mut chars = token.text(self.source).chars();
                let start = token.span.start + chars.next()?.len_utf8();
                let end = if token.flags.contains(TokenFlags::UNTERMINATED) {
                    token.span.end
                } else {
                    token.span.end - chars.next_back()?.len_utf8()
                };
                (Span::new(start, end), Style::DoubleQuoted)
            }
            K::Generic => (token.span, Style::BareWord),
            _ => return None,
        };
        let mut pieces = Pieces::new(self.source, content, style);
        while pieces.end - pieces.chars.as_str().len() < first.start {
            if let Piece::Substitution(child) = pieces.next(&probe)?
                && child.contains(first.start)
                && child.contains(last.start)
                && child.end > last.end
            {
                return Some(child.start);
            }
        }
        None
    }
}
