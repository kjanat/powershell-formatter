//! PowerShell lexical scanning and shallow structural syntax.
//!
//! This crate provides a **lossless, formatter-oriented** view of PowerShell
//! source: every input byte belongs to exactly one token, strings and
//! comments are opaque protected spans, and a shallow structural pass groups
//! tokens into the nests and statements a formatter needs. It deliberately
//! does not build an execution-capable AST and never depends on a PowerShell
//! runtime.

mod diag;
mod lexer;
mod operator;
#[cfg(kani)]
mod proofs;
mod span;
mod structure;
mod token;

pub use diag::Diagnostic;
pub use diag::DiagnosticCode;
pub use diag::Severity;
pub use lexer::Cursor;
pub use lexer::LexOutput;
pub use lexer::Mode as ScanMode;
pub use lexer::Subexpression;
pub use lexer::quote_deletions;
pub use lexer::tokenize;
pub use lexer::tokenize_with_limits;
pub use operator::Operator;
pub use span::LineIndex;
pub use span::Position;
pub use span::Span;
pub use structure::BlockKind;
pub use structure::Node;
pub use structure::NodeKind;
pub use structure::ParseResult;
pub use structure::Statement;
pub use structure::StatementKind;
pub use structure::parse;
pub use structure::parse_with_limits;
pub use token::Keyword;
pub use token::OperatorKind;
pub use token::Token;
pub use token::TokenFlags;
pub use token::TokenKind;

/// Optional host budgets for the lossless scanner and structural parser.
/// All limits default to unlimited. A limit of zero is meaningful.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct ParseLimits {
    /// Maximum number of UTF-8 source bytes. Larger inputs are returned
    /// as one opaque token without scanning the source.
    pub input_bytes: Option<usize>,
    /// Number of simultaneously open delimiters, excluding the file root.
    /// On overflow the offending opener and remaining input form one opaque
    /// token. No matches are invented across the unscanned tail.
    pub nesting_depth: Option<usize>,
    /// Maximum number of diagnostics retained across all phases. Errors
    /// still make the result incomplete even if suppressed.
    pub diagnostics: Option<usize>,
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Concatenating all token texts must reproduce the source exactly.
    fn assert_lossless(source: &str) {
        let out = tokenize(source);
        let mut rebuilt = String::new();
        let mut prev_end = 0;
        for t in &out.tokens {
            assert_eq!(t.span.start, prev_end, "gap before {t:?} in {source:?}");
            rebuilt.push_str(t.text(source));
            prev_end = t.span.end;
        }
        assert_eq!(prev_end, source.len(), "missing tail in {source:?}");
        assert_eq!(rebuilt, source);
    }

    #[test]
    fn lossless_on_assorted_sources() {
        for src in [
            "",
            "$x = 1",
            "function foo {\n\"hello\"\n  }",
            "IF($x-EQ 1){'yes'}ELSE{'no'}",
            "$x = @{ one = 1; two = 2 }",
            "$x = @'\ncontent belongs exactly here\n'@",
            "Get-ChildItem -Path C:\\Windows | Where-Object { $_.Length -gt 1kb }",
            "\"interp $($x + 1) end\"",
            "ls | ? { $_ } | % Name",
            "1..5 | ForEach-Object { $_ * 2 }",
            "cmd --% raw & | stuff\nnext",
            "[int]$x = 5; $y = $x -as [string]",
            "écho hé\u{FEFF}",
            "$x = \"héllo 🎉\"",
        ] {
            assert_lossless(src);
        }
    }

    #[test]
    fn hashtable_vs_scriptblock_braces() {
        let out = tokenize("$x = @{ a = 1 }; & { 'b' }");
        let kinds: Vec<TokenKind> = out
            .tokens
            .iter()
            .filter(|t| !t.kind.is_trivia())
            .map(|t| t.kind)
            .collect();
        assert!(kinds.contains(&TokenKind::AtCurly));
        assert!(kinds.contains(&TokenKind::LCurly));
    }

    #[test]
    fn keywords_only_in_command_position() {
        let src = "if ($true) { }\nWrite-Output if";
        let out = tokenize(src);
        let toks: Vec<(TokenKind, &str)> = out
            .tokens
            .iter()
            .filter(|t| !t.kind.is_trivia())
            .map(|t| (t.kind, t.text(src)))
            .collect();
        assert_eq!(toks[0].0, TokenKind::Keyword(Keyword::If));
        // Final `if` is a command argument, not a keyword.
        assert_eq!(*toks.last().unwrap(), (TokenKind::Generic, "if"));
    }
}
