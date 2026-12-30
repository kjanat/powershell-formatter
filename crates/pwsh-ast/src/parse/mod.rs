//! PowerShell grammar over the same lossless scanner as the formatter.
mod blocks;
mod classes;
mod command;
mod directives;
mod expression;
mod flow;
mod interpolation;
mod legacy;
mod number;
mod pipeline;
mod redirection;
mod requirements;
mod statement;
mod types;

use crate::Ast;
use crate::Builder;
use crate::Node;
use crate::NodeId;
use crate::Span;
use crate::SyntaxToken;
use crate::Token;
use crate::TokenKind as K;
pub use number::parse_decimal;
use pwsh_parser::Cursor;
use pwsh_parser::DiagnosticCode;
use pwsh_parser::Operator as Op;
use pwsh_parser::ScanMode as Mode;

// PowerShell accepts case-insensitive prefixes for keyword parameters.
// Callers supply names in resolution order (e.g. PSSnapin before PSEdition).
fn option_name(raw: &str, names: &[&'static str]) -> Option<&'static str> {
    names.iter().copied().find(|name| {
        raw.len() > 1
            && name
                .get(..raw.len())
                .is_some_and(|prefix| prefix.eq_ignore_ascii_case(raw))
    })
}

const MAX_DEPTH: usize = 64;

/// Which part of parsing produced a diagnostic.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiagnosticPhase {
    /// Scanning tokens, including substitutions in expandable strings.
    Lexical,
    /// Recognizing grammar productions.
    Syntax,
    /// Host-independent checks on the surviving tree.
    Semantic,
}

/// A parser diagnostic. Spans are half-open UTF-8 byte offsets, including
/// empty spans where an operand or delimiter should have appeared.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ParseError {
    pub phase: DiagnosticPhase,
    pub id: &'static str,
    pub span: Span,
    pub incomplete_input: bool,
    /// The reference parser locates this diagnostic one UTF-16 unit past EOF.
    /// The byte span stays at the end of the source for safe slicing.
    pub synthetic_eof: bool,
}

pub struct ParseResult {
    pub ast: Ast,
    pub errors: Vec<ParseError>,
}

impl ParseResult {
    /// Reject lexical, syntactic and semantic errors, including balanced
    /// but invalid input. Success does not resolve names, types or commands
    /// in a host, or guarantee that the program will run.
    ///
    /// ```
    /// assert!(!pwsh_ast::parse("1 = 2").is_valid());
    /// assert!(pwsh_ast::parse("$x = 2").is_valid());
    /// ```
    #[must_use]
    pub fn is_valid(&self) -> bool {
        self.errors.is_empty()
            && self
                .ast
                .find(self.ast.root(), crate::Nested::Enter, |node| {
                    matches!(
                        node,
                        Node::ErrorStatement { .. } | Node::ErrorExpression { .. }
                    )
                })
                .is_none()
    }
}

/// Parse statements and pipelines, retaining trivia and partial nodes on error.
/// Functions and anonymous script blocks share parameter and named block
/// grammar. Full semantic validation and diagnostic recovery remain incomplete.
///
/// ```
/// use pwsh_ast::{parse, Nested, Node, NodeKind};
/// let result = parse("$x = 2 + 3 * 4");
/// assert!(result.errors.is_empty());
/// let ast = &result.ast;
/// let sum = ast.find(ast.root(), Nested::Enter, |n| n.kind() == NodeKind::BinaryExpression).unwrap();
/// let Node::BinaryExpression { right, .. } = ast[sum] else { unreachable!() };
/// assert_eq!(ast.text(right), "3 * 4");
/// ```
#[must_use]
pub fn parse(source: &str) -> ParseResult {
    parse_with_context(source, ParseContext::default())
}

/// Optional grammar supplied by the caller, independent of any host runspace.
/// Names are matched case-insensitively at statement boundaries.
#[derive(Clone, Copy, Debug, Default)]
pub struct ParseContext<'a> {
    /// Enable configuration definitions of the selected kind.
    pub configuration: Option<crate::ConfigurationType>,
    /// Command-style dynamic keywords. No command lookup or schema loading occurs.
    pub dynamic_keywords: &'a [&'a str],
}

/// Parse with explicit keyword metadata. The tree owns its source and values.
#[must_use]
pub fn parse_with_context(source: &str, context: ParseContext<'_>) -> ParseResult {
    parse_with_casing(source, context, crate::ordinal::ordinal_uppercase)
}

/// Use the host's ordinal mapping for duplicate parameter, attribute and key
/// diagnostics. Standalone parsing uses the checked-in table.
#[must_use]
pub fn parse_with_casing(
    source: &str,
    context: ParseContext<'_>,
    uppercase: fn(char) -> char,
) -> ParseResult {
    let mut p = Parser::new(source);
    p.uppercase = uppercase;
    p.context = context;
    let root = p.script(None);
    let scan = p.input.finish();
    scan_errors(&mut p.errors, scan.diagnostics, source.len());
    // PowerShell reports syntax failures before validation of the resulting tree.
    p.errors.extend(p.semantic_errors);
    ParseResult {
        ast: p
            .tree
            .finish_with_tokens(root, scan.tokens)
            .expect("one connected script"),
        errors: p.errors,
    }
}

struct Parser<'a> {
    uppercase: fn(char) -> char,
    context: ParseContext<'a>,
    source: &'a str,
    input: Cursor<'a>,
    tree: Builder,
    errors: Vec<ParseError>,
    semantic_errors: Vec<ParseError>,
    depth: usize,
    in_workflow: bool,
}

impl<'a> Parser<'a> {
    fn new(source: &'a str) -> Self {
        Self {
            uppercase: crate::ordinal::ordinal_uppercase,
            context: ParseContext::default(),
            in_workflow: false,
            source,
            input: Cursor::new(source),
            tree: Builder::new(source),
            errors: Vec::new(),
            semantic_errors: Vec::new(),
            depth: 0,
        }
    }
}

impl Parser<'_> {
    fn ordinal_key(&self, text: &str) -> String {
        text.chars().map(self.uppercase).collect()
    }

    fn add(&mut self, span: Span, node: Node) -> NodeId {
        self.tree.add(span, node).expect("fresh syntax children")
    }

    fn checkpoint(&self) -> (usize, usize) {
        (self.tree.checkpoint(), self.semantic_errors.len())
    }

    // Keep syntax errors, but only validate nodes that survive recovery.
    fn rewind(&mut self, (nodes, errors): (usize, usize)) {
        self.tree.rewind(nodes);
        self.semantic_errors.truncate(errors);
    }

    fn span(&self, id: NodeId) -> Span {
        self.tree.span(id)
    }

    fn range(&self, nodes: &[NodeId]) -> Span {
        match (nodes.first(), nodes.last()) {
            (Some(&first), Some(&last)) => self.span(first).join(&self.span(last)),
            _ => Span::default(),
        }
    }

    fn kind(&mut self) -> Option<K> {
        self.input.peek().map(|t| t.kind)
    }

    fn take(&mut self, kind: K) -> Option<Token> {
        if self.kind() == Some(kind) {
            self.input.advance()
        } else {
            None
        }
    }

    fn operator(&mut self) -> Option<Op> {
        self.input.peek()?.operator(self.source)
    }

    fn syntax(&self, t: Token) -> SyntaxToken {
        SyntaxToken {
            kind: t.operator(self.source).expect("operator").name().into(),
            extent: t.span,
        }
    }

    fn newlines(&mut self) {
        while self.take(K::Newline).is_some() {}
    }

    fn error(&mut self, id: &'static str, span: Span) {
        self.errors.push(ParseError {
            phase: DiagnosticPhase::Syntax,
            id,
            span,
            synthetic_eof: false,
            incomplete_input: false,
        });
    }

    fn semantic_error(&mut self, id: &'static str, span: Span) {
        self.semantic_errors.push(ParseError {
            phase: DiagnosticPhase::Semantic,
            id,
            span,
            synthetic_eof: false,
            incomplete_input: false,
        });
    }

    fn missing(&mut self, id: &'static str, at: usize) -> Span {
        let span = Span::new(at, at);
        let incomplete_input = self.input.position() == at && self.input.peek().is_none();
        self.errors.push(ParseError {
            phase: DiagnosticPhase::Syntax,
            id,
            span,
            synthetic_eof: false,
            incomplete_input,
        });
        span
    }

    // Report the token blocking a closing delimiter without consuming it.
    // PowerShell represents its virtual end token one column beyond EOF.
    fn expected_token(&mut self, id: &'static str) {
        let next = self.input.peek();
        let end = self.input.end_offset();
        let span = next.map_or(Span::new(end, end), |t| t.span);
        self.errors.push(ParseError {
            phase: DiagnosticPhase::Syntax,
            id,
            span,
            synthetic_eof: next.is_none(),
            incomplete_input: span.end == end,
        });
    }

    // A missing block terminator points back to its opener. Exclude
    // trailing separators from the recovered block extent.
    fn block_end(&mut self, open: Span, content: Span) -> Span {
        if let Some(close) = self.take(K::RCurly) {
            return close.span;
        }
        self.errors.push(ParseError {
            phase: DiagnosticPhase::Syntax,
            id: "MissingEndCurlyBrace",
            span: open,
            incomplete_input: true,
            synthetic_eof: false,
        });
        Span::new(open.start, open.end.max(content.end))
    }

    fn close(&mut self, token: K, error: &'static str) -> Span {
        let end = self.input.position();
        self.take(token)
            .map_or_else(|| self.missing(error, end), |t| t.span)
    }

    fn hole(&mut self, id: &'static str, at: usize) -> NodeId {
        let span = self.missing(id, at);
        self.add(span, Node::ErrorExpression { nested_ast: None })
    }

    // Only recursive grammar transitions spend this budget. Flat operator
    // chains, lists, and postfix access are iterative. Stop on a statement
    // boundary so the next statement remains available to the caller.
    fn nested(&mut self, parse: impl FnOnce(&mut Self) -> NodeId) -> NodeId {
        if self.depth >= MAX_DEPTH {
            let start = self.input.position();
            while !matches!(self.kind(), None | Some(K::Semicolon | K::Newline)) {
                self.input.advance();
            }
            let span = Span::new(start, self.input.position());
            self.error("ScriptTooComplicated", span);
            return self.add(span, Node::ErrorExpression { nested_ast: None });
        }
        self.depth += 1;
        let id = parse(self);
        self.depth -= 1;
        id
    }
}

fn scan_errors(
    errors: &mut Vec<ParseError>,
    diagnostics: Vec<pwsh_parser::Diagnostic>,
    end: usize,
) {
    for d in diagnostics {
        let id = match d.code {
            DiagnosticCode::UnterminatedString => "TerminatorExpectedAtEndOfString",
            DiagnosticCode::UnterminatedVariable => "IncompleteDollarVariableReference",
            DiagnosticCode::UnterminatedComment => "MissingTerminatorMultiLineComment",
            // The grammar reports missing and unexpected delimiters at the
            // production which owns them, including insertions before EOF.
            DiagnosticCode::UnbalancedOpenDelimiter | DiagnosticCode::UnbalancedCloseDelimiter => {
                continue;
            }
            _ => d.code.as_str(),
        };
        let error = ParseError {
            phase: DiagnosticPhase::Lexical,
            id,
            // PowerShell starts the diagnostic at the opening brace.
            span: if d.code == DiagnosticCode::UnterminatedVariable {
                Span::new(d.span.start + 1, d.span.end)
            } else {
                d.span
            },
            synthetic_eof: false,
            incomplete_input: d.span.end == end,
        };
        // The outer string token is scanned before PowerShell starts its
        // nested parser. Keep the missing quote ahead of nested syntax errors.
        if d.code == DiagnosticCode::UnterminatedString
            && let Some(i) = errors.iter().position(|e| {
                e.id == "IncompleteDollarSubexpressionReference" && d.span.contains(e.span.start)
            })
        {
            errors.insert(i + 1, error);
        } else {
            // An unterminated token is scanned before its enclosing
            // productions unwind and diagnose missing delimiters.
            let index = errors
                .iter()
                .rposition(|e| !e.incomplete_input || e.phase == DiagnosticPhase::Lexical)
                .map_or(0, |i| i + 1);
            errors.insert(index, error);
        }
    }
}
