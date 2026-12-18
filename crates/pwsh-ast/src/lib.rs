//! Source-backed PowerShell syntax trees, independent of execution.
//!
//! Build a tree bottom-up using [Builder], then inspect typed [Node]s by
//! [NodeId]. IDs are local to one tree. This crate provides the representation
//! and traversal API while grammar productions are developed separately.

#[cfg(test)]
mod audit;
mod model;
mod tree;

pub use model::*;
pub use pwsh_parser::{
    Keyword, LineIndex, OperatorKind, Position, Span, Token, TokenFlags, TokenKind,
};
pub use tree::*;
