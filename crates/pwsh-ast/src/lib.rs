//! Source-backed PowerShell syntax trees, independent of execution.
//!
//! [parse] parses scripts, functions, control flow and pipelines. Use
//! [Builder] to construct trees directly. Inspect typed [Node]s by [NodeId].
//! IDs are local to one tree.

#[cfg(test)]
mod audit;
mod model;
mod parse;
mod tree;

pub use model::*;
pub use parse::{
    DiagnosticPhase, ParseContext, ParseError, ParseResult, parse, parse_with_context,
};
pub use pwsh_parser::{
    Keyword, LineIndex, OperatorKind, Position, Span, Token, TokenFlags, TokenKind,
};
pub use tree::*;
