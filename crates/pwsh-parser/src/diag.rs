//! Diagnostics shared by the scanner, structural parser, and formatter.

use crate::span::Position;
use crate::span::Span;

/// Machine-readable diagnostic codes. Codes are stable public API.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
#[non_exhaustive]
pub enum DiagnosticCode {
    /// A string or here-string ran to end of input without its terminator.
    UnterminatedString,
    /// A `<# ... #>` comment ran to end of input.
    UnterminatedComment,
    /// A `${...}` variable ran to end of input.
    UnterminatedVariable,
    /// A closing delimiter had no matching opener.
    UnbalancedCloseDelimiter,
    /// An opening delimiter was never closed.
    UnbalancedOpenDelimiter,
    /// The input exceeds the host byte budget or the token index range.
    InputTooLarge,
    /// Delimiters nested deeper than the host's configured depth budget.
    NestingTooDeep,
    /// A byte sequence could not be classified.
    UnrecognizedToken,
    /// Formatting was skipped because the input could not be analyzed safely.
    FormattingSkipped,
    /// The post-format verification found that protected content (strings,
    /// comments) would have changed; the input was preserved instead.
    PreservationCheckFailed,
    /// An invalid formatting range was requested.
    InvalidRange,
}

impl DiagnosticCode {
    /// Short stable string form, e.g. for CLI/JSON output.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            DiagnosticCode::UnterminatedString => "unterminated-string",
            DiagnosticCode::UnterminatedComment => "unterminated-comment",
            DiagnosticCode::UnterminatedVariable => "unterminated-variable",
            DiagnosticCode::UnbalancedCloseDelimiter => "unbalanced-close-delimiter",
            DiagnosticCode::UnbalancedOpenDelimiter => "unbalanced-open-delimiter",
            DiagnosticCode::InputTooLarge => "input-too-large",
            DiagnosticCode::NestingTooDeep => "nesting-too-deep",
            DiagnosticCode::UnrecognizedToken => "unrecognized-token",
            DiagnosticCode::FormattingSkipped => "formatting-skipped",
            DiagnosticCode::PreservationCheckFailed => "preservation-check-failed",
            DiagnosticCode::InvalidRange => "invalid-range",
        }
    }
}

/// How serious a diagnostic is. The derived `Ord` is meaningful and relied
/// upon by callers filtering diagnostics: `Info < Warning < Error` — do not
/// reorder the variants.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord)]
#[non_exhaustive]
pub enum Severity {
    /// Formatting proceeded; the note is informational.
    Info,
    /// Formatting proceeded but the input looks suspicious.
    Warning,
    /// Formatting (or part of it) was not performed.
    Error,
}

impl Severity {
    /// Short stable string form, e.g. for CLI/JSON output. Unlike the
    /// `Debug` derive, this is a public contract.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Severity::Info => "info",
            Severity::Warning => "warning",
            Severity::Error => "error",
        }
    }
}

/// A diagnostic with both byte-span and line/column locations.
#[derive(Debug, Clone, PartialEq, Eq)]
#[non_exhaustive]
pub struct Diagnostic {
    pub code: DiagnosticCode,
    pub severity: Severity,
    pub message: String,
    /// Byte span in the original source.
    pub span: Span,
    /// 1-based line/UTF-16-column of `span.start`.
    pub position: Position,
}

impl Diagnostic {
    #[must_use]
    pub fn new(
        code: DiagnosticCode,
        severity: Severity,
        message: impl Into<String>,
        span: Span,
        position: Position,
    ) -> Self {
        Self {
            code,
            severity,
            message: message.into(),
            span,
            position,
        }
    }
}
