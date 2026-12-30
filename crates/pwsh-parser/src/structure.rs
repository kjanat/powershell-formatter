//! Shallow structural analysis over the token stream.
//!
//! The formatter does not need an execution-grade AST; it needs to know how
//! delimiters nest, which braces are hashtables versus script blocks, and
//! where statements begin and end. This pass computes exactly that, in one
//! linear walk, without ever re-lexing.

use crate::ParseLimits;
use crate::diag::Diagnostic;
use crate::diag::DiagnosticCode;
use crate::diag::Severity;
use crate::lexer::ScanContext;
use crate::token::Keyword;
use crate::token::Token;
use crate::token::TokenKind;

/// What a delimiter pair encloses.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum BlockKind {
    /// `{ ... }` script block, named block, or class/enum body.
    ScriptBlock,
    /// `@{ ... }` hashtable literal.
    Hashtable,
    /// `( ... )` grouping, condition, or argument list.
    Paren,
    /// `$( ... )` subexpression.
    SubExpression,
    /// `@( ... )` array expression.
    ArrayExpression,
    /// `[ ... ]` type literal, attribute, or index.
    Bracket,
}

/// Statement classification at the granularity brace placement cares about.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum StatementKind {
    /// Starts with a branching/looping/defining keyword.
    KeywordConstruct(Keyword),
    /// `$x = ...` and compound assignments.
    Assignment,
    /// Anything else (commands, expressions, pipelines).
    Pipeline,
}

/// A statement: a contiguous run of significant tokens.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Statement {
    /// Index of the first significant token.
    pub first: u32,
    /// Index of the last significant token (inclusive).
    pub last: u32,
    pub kind: StatementKind,
}

/// A node in the shallow structure tree.
///
/// Parsing, cloning, comparison, debug formatting and destruction use
/// explicit worklists, so nesting does not grow the call stack.
#[non_exhaustive]
pub struct Node {
    pub kind: NodeKind,
    /// Token index of the opening delimiter (`None` for the root).
    pub open: Option<u32>,
    /// Token index of the closing delimiter (`None` for root or when
    /// unclosed at end of input).
    pub close: Option<u32>,
    pub children: Vec<Node>,
    /// Statements directly inside this node (not inside children).
    pub statements: Vec<Statement>,
}

impl PartialEq for Node {
    fn eq(&self, other: &Self) -> bool {
        let mut pending = vec![(self, other)];
        while let Some((a, b)) = pending.pop() {
            if a.kind != b.kind
                || a.open != b.open
                || a.close != b.close
                || a.statements != b.statements
                || a.children.len() != b.children.len()
            {
                return false;
            }
            pending.extend(a.children.iter().zip(&b.children));
        }
        true
    }
}
impl Eq for Node {}

impl core::fmt::Debug for Node {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        // Keep the compact nested representation even under {:#?}: adding
        // indentation per level would make a deep tree's output quadratic.
        let mut stack = vec![(self, 0)];
        while let Some((node, next)) = stack.last_mut() {
            if *next == 0 {
                write!(
                    f,
                    "Node {{ kind: {:?}, open: {:?}, close: {:?}, children: [",
                    node.kind, node.open, node.close
                )?;
            }
            if let Some(child) = node.children.get(*next) {
                if *next > 0 {
                    f.write_str(", ")?;
                }
                *next += 1;
                stack.push((child, 0));
            } else {
                write!(f, "], statements: {:?} }}", node.statements)?;
                stack.pop();
            }
        }
        Ok(())
    }
}

/// The derived drop glue frees `children` recursively — one call-stack
/// frame per nesting level, an abort at the depths this parser accepts.
/// Reparent descendants onto a heap worklist instead.
impl Drop for Node {
    fn drop(&mut self) {
        let mut stack = core::mem::take(&mut self.children);
        while let Some(mut node) = stack.pop() {
            stack.append(&mut node.children);
        }
    }
}

/// Derived clone glue recurses per nesting level exactly like derived
/// drop; clone through an explicit worklist instead.
impl Clone for Node {
    fn clone(&self) -> Self {
        fn shallow(n: &Node) -> Node {
            Node {
                kind: n.kind,
                open: n.open,
                close: n.close,
                children: Vec::with_capacity(n.children.len()),
                statements: n.statements.clone(),
            }
        }
        struct Work<'a> {
            src: &'a Node,
            dst: Node,
            next: usize,
        }
        let mut stack = vec![Work {
            src: self,
            dst: shallow(self),
            next: 0,
        }];
        loop {
            let top = stack.last_mut().expect("clone worklist is never empty");
            if let Some(child) = top.src.children.get(top.next) {
                top.next += 1;
                stack.push(Work {
                    src: child,
                    dst: shallow(child),
                    next: 0,
                });
            } else {
                let done = stack.pop().expect("clone worklist is never empty").dst;
                match stack.last_mut() {
                    Some(parent) => parent.dst.children.push(done),
                    None => return done,
                }
            }
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum NodeKind {
    Root,
    Delimited(BlockKind),
}

/// The complete structural analysis of a source text.
#[derive(Debug, Clone)]
pub struct ParseResult {
    pub tokens: Vec<Token>,
    pub diagnostics: Vec<Diagnostic>,
    /// The diagnostic budget suppressed at least one message.
    pub diagnostics_truncated: bool,
    /// For each token index: the index of its matching delimiter, if the
    /// token is a matched open/close delimiter.
    pub matches: Vec<Option<u32>>,
    pub root: Node,
    /// True on malformed input or if scanning stopped at a host limit.
    /// Always preserve incomplete input, even without visible diagnostics.
    pub is_incomplete: bool,
}

impl ParseResult {
    /// The [`BlockKind`] opened by the token at `idx`, if it is an opener.
    #[must_use]
    pub fn open_kind(&self, idx: usize) -> Option<BlockKind> {
        let kind = self.tokens.get(idx)?.kind;
        kind.is_open_delimiter().then(|| block_kind(kind))
    }
}

/// Run the scanner and structural analysis in one call.
#[must_use]
pub fn parse(source: &str) -> ParseResult {
    parse_with_limits(source, ParseLimits::default())
}

/// Analyze under optional host budgets. Scanning and structural analysis
/// share one diagnostic allowance. Lexical diagnostics come first, then
/// unclosed delimiters from innermost to outermost.
#[must_use]
pub fn parse_with_limits(source: &str, limits: ParseLimits) -> ParseResult {
    let (tokens, mut context) = crate::lexer::scan(source, limits);
    let mut builder = Builder {
        tokens: &tokens,
        context: &mut context,
        matches: vec![None; tokens.len()],
    };
    let root = builder.build_tree();
    ParseResult {
        matches: builder.matches,
        diagnostics: context.diagnostics,
        diagnostics_truncated: context.state.truncated,
        tokens,
        root,
        is_incomplete: context.state.incomplete,
    }
}

fn closes(open: TokenKind, close: TokenKind) -> bool {
    matches!(
        (open, close),
        (TokenKind::LCurly | TokenKind::AtCurly, TokenKind::RCurly)
            | (
                TokenKind::LParen | TokenKind::AtParen | TokenKind::DollarParen,
                TokenKind::RParen
            )
            | (
                TokenKind::LBracket
                    | TokenKind::Operator(crate::OperatorKind::NullConditionalIndex),
                TokenKind::RBracket
            )
    )
}

/// The single delimiter→[`BlockKind`] mapping. Callers guard with
/// [`TokenKind::is_open_delimiter`]; `LCurly` is the only opener left for
/// the catch-all.
fn block_kind(open: TokenKind) -> BlockKind {
    match open {
        TokenKind::AtCurly => BlockKind::Hashtable,
        TokenKind::LParen => BlockKind::Paren,
        TokenKind::AtParen => BlockKind::ArrayExpression,
        TokenKind::DollarParen => BlockKind::SubExpression,
        TokenKind::LBracket | TokenKind::Operator(crate::OperatorKind::NullConditionalIndex) => {
            BlockKind::Bracket
        }
        _ => BlockKind::ScriptBlock,
    }
}

/// One in-progress node plus the statement accumulator live inside it.
/// Nesting pushes a `Frame`; a matching close pops it — the parse itself
/// never recurses, so input depth costs heap, not call stack.
struct Frame {
    node: Node,
    stmt_first: Option<u32>,
    stmt_kind: StatementKind,
    stmt_last: u32,
    prev_significant: Option<TokenKind>,
}

impl Frame {
    fn new(node: Node) -> Self {
        Frame {
            node,
            stmt_first: None,
            stmt_kind: StatementKind::Pipeline,
            stmt_last: 0,
            prev_significant: None,
        }
    }

    // A deeply nested expression typically has a single child and
    // statement at each level. Avoid Vec's spare slots for those chains.
    fn attach(&mut self, node: Node) {
        if self.node.children.is_empty() {
            self.node.children.reserve_exact(1);
        }
        self.node.children.push(node);
    }

    fn flush_stmt(&mut self) {
        if let Some(first) = self.stmt_first.take() {
            if self.node.statements.is_empty() {
                self.node.statements.reserve_exact(1);
            }
            self.node.statements.push(Statement {
                first,
                last: self.stmt_last,
                kind: core::mem::replace(&mut self.stmt_kind, StatementKind::Pipeline),
            });
        }
    }
}

struct Builder<'a, 'src> {
    tokens: &'a [Token],
    context: &'a mut ScanContext<'src>,
    matches: Vec<Option<u32>>,
}

impl Builder<'_, '_> {
    /// Attach a finished child whose delimiter was matched: record the
    /// match pair and fold the child into the parent's statement
    /// accumulator as one significant unit ending at the close token.
    fn attach_closed(&mut self, parent: &mut Frame, done: Node, open_idx: u32, close_idx: u32) {
        self.matches[open_idx as usize] = Some(close_idx);
        self.matches[close_idx as usize] = Some(open_idx);
        parent.stmt_last = close_idx;
        if parent.stmt_first.is_none() {
            parent.stmt_first = Some(open_idx);
        }
        parent.prev_significant = Some(self.tokens[close_idx as usize].kind);
        parent.attach(done);
    }

    /// Attach a child that ran to end of input without its close.
    fn attach_unclosed(&mut self, parent: &mut Frame, done: Node, open_idx: u32) {
        // An opaque tail might contain a matching close. Report only
        // genuine unclosed delimiters when we reached the actual EOF.
        if !self.context.state.stopped {
            self.context.report(
                DiagnosticCode::UnbalancedOpenDelimiter,
                Severity::Error,
                "delimiter is never closed",
                self.tokens[open_idx as usize].span,
            );
        }
        let last = (self.tokens.len() - 1) as u32;
        parent.stmt_last = last;
        if parent.stmt_first.is_none() {
            parent.stmt_first = Some(open_idx);
        }
        parent.prev_significant = Some(self.tokens[last as usize].kind);
        parent.attach(done);
    }

    /// Build the structure tree in one linear pass over the tokens, with an
    /// explicit frame stack instead of recursion: an opening delimiter
    /// pushes a [`Frame`], a matching close pops one. Nesting depth costs
    /// heap only.
    fn build_tree(&mut self) -> Node {
        let mut stack = vec![Frame::new(Node {
            kind: NodeKind::Root,
            open: None,
            close: None,
            children: Vec::new(),
            statements: Vec::new(),
        })];
        let end = self.tokens.len();
        let mut pos = 0;

        while pos < end {
            let i = pos;
            let tok = self.tokens[i];
            let kind = tok.kind;
            let top = stack.last_mut().expect("the root frame is never popped");

            if kind.is_trivia() {
                if kind == TokenKind::Newline {
                    // A newline ends the statement unless the previous
                    // significant token keeps it open.
                    let continues = matches!(
                        top.prev_significant,
                        Some(
                            TokenKind::Pipe
                                | TokenKind::AndAnd
                                | TokenKind::OrOr
                                | TokenKind::Comma
                                | TokenKind::Operator(_)
                        )
                    ) || matches!(top.prev_significant, Some(k) if k.is_open_delimiter());
                    if !continues {
                        top.flush_stmt();
                    }
                }
                pos += 1;
                continue;
            }

            if kind == TokenKind::Semicolon {
                top.stmt_last = i as u32;
                top.flush_stmt();
                pos += 1;
                top.prev_significant = Some(kind);
                continue;
            }

            if kind.is_open_delimiter() {
                pos += 1;
                stack.push(Frame::new(Node {
                    kind: NodeKind::Delimited(block_kind(kind)),
                    open: Some(i as u32),
                    close: None,
                    children: Vec::new(),
                    statements: Vec::new(),
                }));
                continue;
            }

            if kind.is_close_delimiter() {
                let matched = match top.node.kind {
                    NodeKind::Delimited(_) => {
                        let open_kind = self.tokens[top.node.open.unwrap_or(0) as usize].kind;
                        closes(open_kind, kind)
                    }
                    _ => false,
                };
                if matched {
                    // `stmt_last` already indexes the last significant
                    // token; the token before the close may be trivia.
                    top.flush_stmt();
                    top.node.close = Some(i as u32);
                    pos += 1;
                    let done = stack.pop().expect("the root frame is never popped");
                    let parent = stack.last_mut().expect("a Delimited frame has a parent");
                    let open_idx = done.node.open.unwrap_or(0);
                    self.attach_closed(parent, done.node, open_idx, i as u32);
                    continue;
                }
                // Unbalanced close: recorded by the lexer already; treat it
                // as an ordinary token so downstream stays lossless.
                self.context.state.incomplete = true;
                if top.stmt_first.is_none() {
                    top.stmt_first = Some(i as u32);
                }
                top.stmt_last = i as u32;
                pos += 1;
                top.prev_significant = Some(kind);
                continue;
            }

            // Ordinary significant token.
            if top.stmt_first.is_none() {
                top.stmt_first = Some(i as u32);
                top.stmt_kind = match kind {
                    TokenKind::Keyword(kw) => StatementKind::KeywordConstruct(kw),
                    _ => StatementKind::Pipeline,
                };
            }
            // A statement is an Assignment when an `=`-family operator token
            // appears at its nesting level. The context sensitivity lives in
            // the lexer, mirroring pwsh's own tokenizer: `=` in
            // command-argument position scans as a Generic argument (so
            // `foo | bar = 1` stays a Pipeline), and Operator(Assignment)
            // only exists where pwsh reads an assignment operator.
            if kind == TokenKind::Operator(crate::token::OperatorKind::Assignment)
                && top.stmt_kind == StatementKind::Pipeline
            {
                top.stmt_kind = StatementKind::Assignment;
            }
            top.stmt_last = i as u32;
            top.prev_significant = Some(kind);
            pos += 1;
        }

        // End of input: every frame still open is an unclosed delimiter.
        // Unwind innermost-first so diagnostics come out in the same order
        // the recursive descent produced them.
        while stack.len() > 1 {
            let mut done = stack.pop().expect("the root frame is never popped");
            done.flush_stmt();
            let parent = stack.last_mut().expect("a Delimited frame has a parent");
            let open_idx = done.node.open.unwrap_or(0);
            self.attach_unclosed(parent, done.node, open_idx);
        }
        let mut root = stack.pop().expect("the root frame is never popped");
        root.flush_stmt();
        root.node
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn matches_are_symmetric() {
        let r = parse("if ($x) { @{ a = (1 + 2) } }");
        for (i, m) in r.matches.iter().enumerate() {
            if let Some(j) = m {
                assert_eq!(r.matches[*j as usize], Some(i as u32));
            }
        }
        assert!(!r.is_incomplete);
    }

    #[test]
    fn hashtable_node_kind() {
        let r = parse("$x = @{ a = 1 }");
        let child = &r.root.children[0];
        assert_eq!(child.kind, NodeKind::Delimited(BlockKind::Hashtable));
    }

    #[test]
    fn unclosed_brace_marks_incomplete() {
        let r = parse("function f {\n  'x'\n");
        assert!(r.is_incomplete);
        assert!(
            r.diagnostics
                .iter()
                .any(|d| d.code == DiagnosticCode::UnbalancedOpenDelimiter)
        );
    }

    #[test]
    fn statements_split_on_semicolon_and_newline() {
        let r = parse("$a = 1; $b = 2\n$c = 3");
        assert_eq!(r.root.statements.len(), 3);
        assert_eq!(r.root.statements[0].kind, StatementKind::Assignment);
    }

    /// `Statement.last` must index the last *significant* token even when
    /// trivia sits between it and the closing delimiter (`{ 1 }`: the
    /// statement ends at `1`, not at the space before `}`).
    #[test]
    fn statement_last_skips_trivia_before_close() {
        let r = parse("{ 1 }");
        let child = &r.root.children[0];
        assert_eq!(child.statements.len(), 1);
        let stmt = child.statements[0];
        assert!(!r.tokens[stmt.last as usize].kind.is_trivia());
        assert_eq!(stmt.last, stmt.first);
    }

    /// The assignment rule delegates context to the lexer: `=` in
    /// command-argument position is a Generic token (pinned differentially
    /// against pwsh by the oracle suite), so only a real assignment
    /// operator promotes a statement.
    #[test]
    fn assignment_classification_follows_the_lexer() {
        // Command-argument `=` is not an operator; the pipeline stays one.
        let r = parse("foo | bar = 1");
        assert_eq!(r.root.statements[0].kind, StatementKind::Pipeline);
        assert!(
            !r.tokens
                .iter()
                .any(|t| t.kind == TokenKind::Operator(crate::token::OperatorKind::Assignment)),
            "command-mode `=` must scan as an argument, not an operator"
        );

        // Real assignment operators promote, regardless of what follows.
        for src in ["$x = foo | bar", "@splat = 1"] {
            let r = parse(src);
            assert_eq!(
                r.root.statements[0].kind,
                StatementKind::Assignment,
                "{src}"
            );
        }

        // Statements split at `;` classify independently.
        let r = parse("foo; $y = 1");
        let kinds: Vec<StatementKind> = r.root.statements.iter().map(|s| s.kind).collect();
        assert_eq!(kinds, [StatementKind::Pipeline, StatementKind::Assignment]);

        // Hashtable entries are assignments of their own nesting level.
        let r = parse("@{ a = 1; b = 2 }");
        let entries = &r.root.children[0].statements;
        assert_eq!(entries.len(), 2);
        assert!(entries.iter().all(|s| s.kind == StatementKind::Assignment));

        // `foo | $x = 1` is a pwsh parse error (assignment cannot be a
        // pipeline element); with no valid reading to preserve, the token
        // is taken at face value and the statement classifies Assignment.
        let r = parse("foo | $x = 1");
        assert_eq!(r.root.statements[0].kind, StatementKind::Assignment);
    }

    #[test]
    fn keyword_statement_kind() {
        let r = parse("if ($x) { 1 } else { 2 }");
        assert!(matches!(
            r.root.statements[0].kind,
            StatementKind::KeywordConstruct(Keyword::If)
        ));
    }
}
