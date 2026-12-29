use pwsh_parser::OperatorKind;
use pwsh_parser::TokenKind;

/// Normalize a Rust-side token to the oracle categories, or None to skip.
pub fn normalize(kind: TokenKind) -> Option<&'static str> {
    Some(match kind {
        TokenKind::Whitespace | TokenKind::Newline => return None,
        TokenKind::LineComment | TokenKind::BlockComment => "comment",
        TokenKind::StringLiteral => "string1",
        TokenKind::StringExpandable => "string2",
        TokenKind::HereStringLiteral => "herestring1",
        TokenKind::HereStringExpandable => "herestring2",
        TokenKind::Variable => "variable",
        TokenKind::SplattedVariable => "splat",
        TokenKind::Number => "number",
        TokenKind::Parameter => "parameter",
        TokenKind::Identifier | TokenKind::Generic | TokenKind::RawArgument => "word",
        TokenKind::Keyword(_) => "keyword",
        TokenKind::Label => "label",
        // `--%` lexes as a Generic token in PowerShell.
        TokenKind::Operator(OperatorKind::StopParsing) => "word",
        TokenKind::Operator(_) => "op",
        TokenKind::LCurly => "lcurly",
        TokenKind::RCurly => "rcurly",
        TokenKind::AtCurly => "atcurly",
        TokenKind::LParen => "lparen",
        TokenKind::RParen => "rparen",
        TokenKind::AtParen => "atparen",
        TokenKind::DollarParen => "dollarparen",
        TokenKind::LBracket => "lbracket",
        TokenKind::RBracket => "rbracket",
        TokenKind::Comma => "comma",
        TokenKind::Semicolon => "semi",
        TokenKind::Pipe => "pipe",
        TokenKind::AndAnd => "andand",
        TokenKind::OrOr => "oror",
        TokenKind::Unknown => "unknown",
        _ => "op",
    })
}
