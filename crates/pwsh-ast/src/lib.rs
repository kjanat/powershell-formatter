//! Source-backed PowerShell syntax trees, independent of execution.
//!
//! [parse] builds a tree for expression statements. [Builder] also supports
//! constructing trees directly. Inspect typed [Node]s by [NodeId]. IDs
//! are local to one tree.

#[cfg(test)]
mod audit;
mod model;
mod parse;
mod tree;

pub use model::*;
pub use parse::{ParseError, ParseResult, parse};
pub use pwsh_parser::{
    Keyword, LineIndex, OperatorKind, Position, Span, Token, TokenFlags, TokenKind,
};
pub use tree::*;
