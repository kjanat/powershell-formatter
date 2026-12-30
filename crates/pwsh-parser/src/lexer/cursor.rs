//! The grammar and the lossless formatter drive the same lexer.

use super::Diagnostic;
use super::Frame;
use super::LexOutput;
use super::Lexer;
use super::Mode;
use super::ScanContext;
use super::Span;
use super::Token;
use super::TokenKind;
use super::context::DiagnosticState;

/// Reversible delimiter-stack edits. Copying every enclosing frame on each
/// peek would make scanning deeply nested expressions quadratic.
pub(super) enum Undo {
    Push,
    Pop(Frame),
    Mode(Mode),
}

#[derive(Clone, Copy)]
struct Mark {
    pos: usize,
    mode: Mode,
    tokens: usize,
    diagnostics: usize,
    diagnostic_state: DiagnosticState,
    undo: usize,
    signature: bool,
    verbatim: bool,
}

/// A parser-controlled scanner. Newlines are significant. Other trivia is
/// retained in [Self::tokens], including backtick continuations.
///
/// ```
/// use pwsh_parser::{Cursor, ScanMode, TokenKind};
///
/// let mut input = Cursor::new("2+2");
/// assert_eq!(input.peek().unwrap().kind, TokenKind::Number);
/// input.set_mode(ScanMode::CommandArgs);
/// assert_eq!(input.advance().unwrap().kind, TokenKind::Generic);
/// assert_eq!(input.position(), 3);
/// ```
pub struct Cursor<'src> {
    lexer: Lexer<'src, true>,
    start: usize,
    checkpoints: Vec<Mark>,
    lookahead: Option<(Mark, Option<Token>)>,
}

impl<'src> Cursor<'src> {
    #[must_use]
    pub fn new(source: &'src str) -> Self {
        Self::at(source, 0, ScanContext::new(source, None))
    }

    fn at(source: &'src str, start: usize, context: ScanContext<'src>) -> Self {
        Self {
            lexer: Lexer::new(source, start, context, None),
            start,
            checkpoints: Vec::new(),
            lookahead: None,
        }
    }

    /// A separate scanner over a subexpression with absolute source spans
    /// and UTF-16 positions. Reject reversed, out-of-bounds and non-UTF-8
    /// boundaries. A child cannot read beyond its parent's input.
    #[must_use]
    pub fn nested(&self, span: Span) -> Option<Self> {
        if span.start < self.start {
            return None;
        }
        self.lexer.src.get(span.start..span.end)?;
        Some(Self::at(
            &self.lexer.src[..span.end],
            span.start,
            self.lexer.context.nested(),
        ))
    }

    /// Locate an interpolated `$(...)` at the start of a range within this
    /// cursor. Nested cursors share the delimiter and quote index. Building
    /// the index takes one linear pass, then each lookup is logarithmic.
    #[must_use]
    pub fn subexpression(&self, remaining: Span) -> Option<crate::Subexpression<'_>> {
        if remaining.start < self.start
            || !self
                .lexer
                .src
                .get(remaining.start..remaining.end)?
                .starts_with("$(")
        {
            return None;
        }
        self.lexer.context.subexpression(remaining)
    }

    /// Exclusive byte limit of this scanner, including for nested input.
    #[must_use]
    pub fn end_offset(&self) -> usize {
        self.lexer.src.len()
    }

    /// Byte offset before any pending lookahead or its leading trivia.
    #[must_use]
    pub fn position(&self) -> usize {
        self.lookahead.map_or(self.lexer.pos, |(mark, _)| mark.pos)
    }

    /// All consumed tokens, including comments, spaces and line continuations.
    #[must_use]
    pub fn tokens(&self) -> &[Token] {
        let end = self
            .lookahead
            .map_or(self.lexer.tokens.len(), |(mark, _)| mark.tokens);
        &self.lexer.tokens[..end]
    }

    /// Diagnostics from consumed input only.
    #[must_use]
    pub fn diagnostics(&self) -> &[Diagnostic] {
        let end = self
            .lookahead
            .map_or(self.lexer.context.diagnostics.len(), |(mark, _)| {
                mark.diagnostics
            });
        &self.lexer.context.diagnostics[..end]
    }

    #[must_use]
    pub fn mode(&self) -> Mode {
        self.lookahead
            .map_or_else(|| self.lexer.mode(), |(mark, _)| mark.mode)
    }

    /// Override the next lexical decision. A different mode invalidates
    /// lookahead, including any trivia and diagnostics produced by that scan.
    pub fn set_mode(&mut self, mode: Mode) {
        if mode != self.mode() {
            self.discard_lookahead();
            self.lexer.set_mode(mode);
        }
    }

    /// A `--%` consumed as a filename or parameter value is an ordinary
    /// word. Cancel the pending verbatim tail before reading the next word.
    pub fn cancel_verbatim(&mut self) {
        self.discard_lookahead();
        self.lexer.verbatim = false;
    }

    fn scan(&mut self) -> Option<Token> {
        while self.lexer.pos < self.lexer.src.len() {
            self.lexer.step();
            let token = *self.lexer.tokens.last().expect("scan advances one token");
            if token.kind == TokenKind::Newline || !token.kind.is_trivia() {
                return Some(token);
            }
        }
        None
    }

    /// Inspect the next grammar token without committing even at EOF.
    pub fn peek(&mut self) -> Option<Token> {
        if let Some((_, token)) = self.lookahead {
            return token;
        }
        let mark = self.mark();
        let token = self.scan();
        self.lookahead = Some((mark, token));
        token
    }

    /// Trivia preceding the next token, or trailing trivia at EOF.
    pub fn leading_trivia(&mut self) -> &[Token] {
        let present = self.peek().is_some();
        let end = self.lexer.tokens.len() - usize::from(present);
        &self.lexer.tokens[self.tokens().len()..end]
    }

    /// Consume one grammar token and its leading trivia. At EOF, consume
    /// any trailing trivia and return `None`.
    pub fn advance(&mut self) -> Option<Token> {
        if let Some((_, token)) = self.lookahead.take() {
            self.release();
            token
        } else {
            self.scan()
        }
    }

    /// Save a speculative parse point. Checkpoints nest in LIFO order.
    pub fn checkpoint(&mut self) {
        self.discard_lookahead();
        let mark = self.mark();
        self.checkpoints.push(mark);
    }

    /// Keep input consumed since the innermost checkpoint.
    ///
    /// # Panics
    /// Panics if there is no active checkpoint.
    pub fn commit(&mut self) {
        self.checkpoints.pop().expect("commit without checkpoint");
        self.release();
    }

    /// Undo all scanning and mode changes since the innermost checkpoint.
    ///
    /// # Panics
    /// Panics if there is no active checkpoint.
    pub fn rewind(&mut self) {
        let mark = self.checkpoints.pop().expect("rewind without checkpoint");
        self.lookahead = None;
        self.restore(mark);
    }

    /// Complete the lossless scan from the current position, accepting pending
    /// lookahead. Without mode overrides this is equivalent to [crate::tokenize].
    #[must_use]
    pub fn finish(mut self) -> LexOutput {
        self.lexer.tracking = false;
        let (tokens, context) = self.lexer.run();
        LexOutput::new(tokens, context)
    }

    fn mark(&mut self) -> Mark {
        let lex = &mut self.lexer;
        lex.tracking = true;
        Mark {
            pos: lex.pos,
            mode: lex.mode(),
            tokens: lex.tokens.len(),
            diagnostics: lex.context.diagnostics.len(),
            diagnostic_state: lex.context.state,
            undo: lex.undo.len(),
            signature: lex.pending_signature_body,
            verbatim: lex.verbatim,
        }
    }

    fn discard_lookahead(&mut self) {
        if let Some((mark, _)) = self.lookahead.take() {
            self.restore(mark);
        }
    }

    fn restore(&mut self, mark: Mark) {
        let lex = &mut self.lexer;
        for edit in lex.undo.drain(mark.undo..).rev() {
            match edit {
                Undo::Push => {
                    lex.frames.pop();
                }
                Undo::Pop(frame) => lex.frames.push(frame),
                Undo::Mode(mode) => lex.frames.last_mut().expect("root frame").mode = mode,
            }
        }
        lex.pos = mark.pos;
        lex.tokens.truncate(mark.tokens);
        lex.context.diagnostics.truncate(mark.diagnostics);
        lex.context.state = mark.diagnostic_state;
        lex.pending_signature_body = mark.signature;
        lex.verbatim = mark.verbatim;
        self.release();
    }

    fn release(&mut self) {
        if self.checkpoints.is_empty() && self.lookahead.is_none() {
            self.lexer.tracking = false;
            self.lexer.undo.clear();
        }
    }
}
