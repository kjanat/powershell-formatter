//! Source-backed PowerShell syntax trees, independent of execution.
//!
//! [parse] parses scripts, functions, control flow and pipelines. Use
//! [Builder] to construct trees directly. Inspect typed [Node]s by [NodeId].
//! IDs are local to one tree.

#[cfg(test)]
mod audit;
mod model;
mod ordinal;
mod parse;
mod tree;

pub use model::*;
pub use parse::DiagnosticPhase;
pub use parse::ParseContext;
pub use parse::ParseError;
pub use parse::ParseLimitError;
pub use parse::ParseLimits;
pub use parse::ParseResource;
pub use parse::ParseResult;
pub use parse::parse;
pub use parse::parse_decimal;
pub use parse::parse_numeric_literal;
pub use parse::parse_with_casing;
pub use parse::parse_with_context;
pub use parse::parse_with_limits;
pub use parse::parse_with_options;
pub use pwsh_parser::Keyword;
pub use pwsh_parser::LineIndex;
pub use pwsh_parser::OperatorKind;
pub use pwsh_parser::Position;
pub use pwsh_parser::Span;
pub use pwsh_parser::Token;
pub use pwsh_parser::TokenFlags;
pub use pwsh_parser::TokenKind;
pub use tree::*;
