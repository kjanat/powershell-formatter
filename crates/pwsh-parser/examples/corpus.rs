//! Offline backend for tests/corpus/check.mjs. Read verified sources as data.
//! Normalize the same categories as the parser oracle, retaining UTF-16 spans.
#[path = "../../../tests/powershell-oracle/token_categories.rs"]
mod token_categories;

use pwsh_parser::Severity;
use pwsh_parser::parse;
use serde::Serialize;
use std::collections::BTreeMap;
use std::io;

#[derive(Serialize)]
struct Projection {
    tokens: Vec<(&'static str, usize, usize)>,
    errors: Vec<&'static str>,
}

fn project(source: &str) -> Projection {
    let parsed = parse(source);
    let mut bytes = 0;
    let mut offset = 0;
    let mut tokens = Vec::new();
    for token in parsed.tokens {
        assert_eq!(bytes, token.span.start, "gap in token stream");
        let start = offset;
        offset += token.text(source).encode_utf16().count();
        bytes = token.span.end;
        if let Some(kind) = token_categories::normalize(token.kind) {
            tokens.push((kind, start, offset));
        }
    }
    assert_eq!(bytes, source.len(), "missing tail");
    let errors = parsed
        .diagnostics
        .iter()
        .filter(|d| d.severity == Severity::Error)
        .map(|d| d.code.as_str())
        .collect();
    Projection { tokens, errors }
}

fn main() -> serde_json::Result<()> {
    let sources: BTreeMap<String, String> = serde_json::from_reader(io::stdin().lock())?;
    let output: BTreeMap<_, _> = sources
        .iter()
        .map(|(name, text)| (name, project(text)))
        .collect();
    serde_json::to_writer(io::stdout().lock(), &output)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn offsets_include_trivia_and_count_utf16_units() {
        let result = project("'😀'\r\n  1");
        assert_eq!(result.tokens, [("string1", 0, 4), ("number", 8, 9)]);
        assert!(result.errors.is_empty());
    }
}
