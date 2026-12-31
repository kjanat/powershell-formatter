//! Lexical and structural analysis share source indexes and one stream
//! of diagnostics. Nested grammar cursors share the immutable indexes
//! and keep their own independently rewindable diagnostic stream.
use super::Subexpression;
use super::Subexpressions;
use crate::Diagnostic;
use crate::DiagnosticCode;
use crate::LineIndex;
use crate::Position;
use crate::Severity;
use crate::Span;
use std::sync::Arc;
use std::sync::OnceLock;

/// Snapshot alongside speculative scanner marks, including suppressed errors.
#[derive(Clone, Copy, Default)]
pub(crate) struct DiagnosticState {
    pub incomplete: bool,
    pub truncated: bool,
    pub stopped: bool,
}

#[derive(Default)]
struct Indexes {
    lines: OnceLock<LineIndex>,
    substitutions: OnceLock<Subexpressions>,
}

/// A single diagnostic budget and source index across lexical and
/// structural analysis. Grammar subscans use the same absolute positions
/// even though they may see only a prefix of the file.
pub(crate) struct ScanContext<'src> {
    source: &'src str,
    index: Arc<Indexes>,
    limit: Option<usize>,
    pub diagnostics: Vec<Diagnostic>,
    pub state: DiagnosticState,
}

impl<'src> ScanContext<'src> {
    pub fn new(source: &'src str, limit: Option<usize>) -> Self {
        Self {
            source,
            index: Default::default(),
            limit,
            diagnostics: Vec::new(),
            state: DiagnosticState::default(),
        }
    }

    pub fn nested(&self) -> Self {
        Self {
            source: self.source,
            index: self.index.clone(),
            limit: self.limit,
            diagnostics: Vec::new(),
            state: DiagnosticState::default(),
        }
    }

    pub fn subexpression(&self, remaining: Span) -> Option<Subexpression<'_>> {
        self.index
            .substitutions
            .get_or_init(|| Subexpressions::new(self.source))
            .get(remaining)
    }

    pub fn report(&mut self, code: DiagnosticCode, severity: Severity, message: &str, span: Span) {
        self.state.incomplete |= severity == Severity::Error;
        if self.limit.is_some_and(|max| self.diagnostics.len() >= max) {
            self.state.truncated = true;
            return;
        }
        let position = if span.start == 0 {
            Position { line: 1, column: 1 }
        } else {
            // An early stop needs only the prefix up to the diagnostic.
            // Avoid indexing a potentially large unscanned tail.
            let source = if self.state.stopped {
                &self.source[..span.start]
            } else {
                self.source
            };
            self.index
                .lines
                .get_or_init(|| LineIndex::new(source))
                .position(source, span.start)
        };
        self.diagnostics
            .push(Diagnostic::new(code, severity, message, span, position));
    }
}
