//! Stress the actual public operations. A prefix rescan per diagnostic
//! would process billions of code units on these single-line inputs.
use pwsh_parser::Cursor;
use pwsh_parser::DiagnosticCode;
use pwsh_parser::LineIndex;
use pwsh_parser::ParseLimits;
use pwsh_parser::Position;
use pwsh_parser::Span;
use pwsh_parser::Token;
use pwsh_parser::TokenKind;
use pwsh_parser::parse;
use pwsh_parser::parse_with_limits;
use pwsh_parser::tokenize;
use pwsh_parser::tokenize_with_limits;
use std::io::Write;

fn small_stack(test: impl FnOnce() + Send + 'static) {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(test)
        .unwrap()
        .join()
        .unwrap();
}

fn assert_lossless(source: &str, tokens: &[Token]) {
    let mut end = 0;
    for token in tokens {
        assert_eq!(token.span.start, end);
        assert!(!token.text(source).is_empty());
        end = token.span.end;
    }
    assert_eq!(end, source.len());
}

#[test]
fn deep_balanced_parse_and_tree_operations_use_bounded_stack() {
    small_stack(|| {
        let depth = 150_000;
        let src = format!("{}1{}", "@(".repeat(depth), ")".repeat(depth));
        let parsed = parse(&src);
        assert!(!parsed.is_incomplete);
        assert!(parsed.diagnostics.is_empty());
        assert_lossless(&src, &parsed.tokens);
        for i in 0..depth {
            let close = 2 * depth - i;
            assert_eq!(parsed.matches[i], Some(close as u32));
            assert_eq!(parsed.matches[close], Some(i as u32));
        }
        let mut copy = parsed.root.clone();
        assert_eq!(copy, parsed.root);
        let mut child = &mut copy;
        for _ in 0..depth {
            child = &mut child.children[0];
        }
        child.close = None;
        assert_ne!(copy, parsed.root);
        write!(std::io::sink(), "{copy:#?}").unwrap();
    });
}

#[test]
fn every_opener_and_unmatched_close_gets_a_utf16_position_on_a_long_line() {
    small_stack(|| {
        let depth = 100_000;
        let prefix = format!("before\r\n'{}' ", "é🎉".repeat(12_000));
        let column = 36_004;
        let src = format!("{prefix}{}{}", ")".repeat(depth), "(".repeat(depth));
        let parsed = parse(&src);
        assert!(parsed.is_incomplete);
        assert_lossless(&src, &parsed.tokens);
        assert_eq!(parsed.diagnostics.len(), depth * 2);
        assert!(!parsed.diagnostics_truncated);
        for (i, d) in parsed.diagnostics.iter().enumerate() {
            let index = if i < depth {
                assert_eq!(d.code, DiagnosticCode::UnbalancedCloseDelimiter);
                i
            } else {
                assert_eq!(d.code, DiagnosticCode::UnbalancedOpenDelimiter);
                depth * 3 - 1 - i
            };
            assert_eq!(d.span.start, prefix.len() + index);
            assert_eq!(
                d.position,
                Position {
                    line: 2,
                    column: column + index as u32
                }
            );
        }
    });
}

#[test]
fn nested_scans_and_rollback_keep_absolute_positions_without_prefix_rescans() {
    let prefix = "🎉".repeat(50_000);
    let src = format!("{prefix}{}", ")".repeat(10_000));
    let cursor = Cursor::new(&src);
    for start in prefix.len()..src.len() {
        let mut child = cursor.nested(Span::new(start, start + 1)).unwrap();
        child.checkpoint();
        assert!(child.peek().is_some());
        assert!(child.diagnostics().is_empty());
        child.advance();
        assert_eq!(
            child.diagnostics()[0].position.column as usize,
            100_001 + start - prefix.len()
        );
        child.rewind();
        assert!(child.diagnostics().is_empty());
        let scan = child.finish();
        assert!(scan.is_incomplete);
        assert_eq!(scan.diagnostics.len(), 1);
        assert_eq!(scan.diagnostics[0].span.start, start);
    }
    assert!(cursor.diagnostics().is_empty());
}

#[test]
fn sparse_positions_cover_utf8_crlf_and_surrogate_boundaries() {
    let src = format!(
        "{}{}{}",
        "é🎉x".repeat(300),
        "\r\na\rb\n🎉".repeat(300),
        "😺".repeat(128)
    );
    let idx = LineIndex::new(&src);
    let mut line = 1;
    let mut column = 1;
    for (i, c) in src.char_indices().chain([(src.len(), '\0')]) {
        let pos = Position { line, column };
        assert_eq!(idx.position(&src, i), pos);
        let crlf = c == '\n' && src[..i].ends_with('\r');
        assert_eq!(idx.offset(&src, pos), i - usize::from(crlf));
        if c.len_utf16() == 2 {
            assert_eq!(
                idx.offset(
                    &src,
                    Position {
                        line,
                        column: column + 1
                    }
                ),
                i
            );
        }
        if c == '\n' || c == '\r' && !src[i..].starts_with("\r\n") {
            line += 1;
            column = 1;
        } else {
            column += c.len_utf16() as u32;
        }
    }
}

#[test]
fn explicit_depth_and_byte_limits_stop_at_an_opaque_lossless_tail() {
    let src = "(@(1))";
    let at = ParseLimits {
        nesting_depth: Some(2),
        input_bytes: Some(src.len()),
        diagnostics: Some(1),
    };
    let parsed = parse_with_limits(src, at);
    assert!(!parsed.is_incomplete);
    assert_eq!(parsed.tokens, tokenize(src).tokens);
    assert_eq!(parsed.root, parse(src).root);
    for (limits, code, start) in [
        (
            ParseLimits {
                nesting_depth: Some(1),
                ..at
            },
            DiagnosticCode::NestingTooDeep,
            1,
        ),
        (
            ParseLimits {
                nesting_depth: Some(0),
                ..at
            },
            DiagnosticCode::NestingTooDeep,
            0,
        ),
        (
            ParseLimits {
                input_bytes: Some(src.len() - 1),
                ..at
            },
            DiagnosticCode::InputTooLarge,
            0,
        ),
    ] {
        let parsed = parse_with_limits(src, limits);
        let scan = tokenize_with_limits(src, limits);
        assert_lossless(src, &parsed.tokens);
        assert!(parsed.is_incomplete && scan.is_incomplete);
        assert_eq!(parsed.tokens, scan.tokens);
        assert_eq!(parsed.diagnostics, scan.diagnostics);
        assert!(!parsed.diagnostics_truncated);
        assert_eq!(parsed.diagnostics.len(), 1);
        assert_eq!(parsed.diagnostics[0].code, code);
        assert_eq!(parsed.diagnostics[0].span.start, start);
        assert_eq!(parsed.tokens.last().unwrap().kind, TokenKind::Unknown);
        assert_eq!(parsed.tokens.last().unwrap().text(src), &src[start..]);
        assert!(parsed.matches.iter().all(Option::is_none));
    }
    let long = format!("(){}", "(".repeat(500_000));
    let partial = parse_with_limits(
        &long,
        ParseLimits {
            input_bytes: None,
            ..at
        },
    );
    assert_eq!(partial.matches[..2], [Some(1), Some(0)]);
    assert_eq!(partial.tokens.len(), 5);
    assert_lossless(&long, &partial.tokens);
    let bytes = ParseLimits {
        input_bytes: Some(3),
        ..Default::default()
    };
    assert!(parse_with_limits("🎉", bytes).is_incomplete);
    assert!(!parse_with_limits("é", bytes).is_incomplete);
}

#[test]
fn one_diagnostic_budget_covers_scanning_structure_and_suppressed_errors() {
    let src = ")(((";
    let all = parse(src);
    assert_eq!(all.diagnostics.len(), 4);
    for max in 0..=5 {
        let limits = ParseLimits {
            diagnostics: Some(max),
            ..Default::default()
        };
        let parsed = parse_with_limits(src, limits);
        assert!(parsed.is_incomplete);
        assert_eq!(parsed.diagnostics, all.diagnostics[..max.min(4)]);
        assert_eq!(parsed.diagnostics_truncated, max < 4);
        assert_eq!(parsed.root, all.root);
        let scan = tokenize_with_limits(src, limits);
        assert!(scan.is_incomplete);
        assert_eq!(scan.diagnostics_truncated, max == 0);
    }
    let none = ParseLimits {
        diagnostics: Some(0),
        ..Default::default()
    };
    assert!(parse_with_limits("'unfinished", none).is_incomplete);
    assert!(!parse_with_limits("@", none).is_incomplete);
    assert!(parse_with_limits("@", none).diagnostics_truncated);
    assert!(
        parse_with_limits(
            "@ 'unfinished",
            ParseLimits {
                diagnostics: Some(1),
                ..none
            }
        )
        .is_incomplete
    );
}

#[test]
fn scanner_and_structure_count_all_opener_kinds_identically() {
    for src in ["${x}?[1]", "$x[1]", "{1}", "@{x=1}", "$(1)", "@(1)", "(1)"] {
        let parsed = parse(src);
        assert!(!parsed.is_incomplete, "{src}");
        let open = parsed.root.children[0].open.unwrap() as usize;
        assert_eq!(parsed.matches[open], Some((parsed.tokens.len() - 1) as u32));
        let limited = parse_with_limits(
            src,
            ParseLimits {
                nesting_depth: Some(0),
                ..Default::default()
            },
        );
        assert!(limited.is_incomplete);
        assert_eq!(limited.diagnostics.len(), 1);
        assert_eq!(limited.diagnostics[0].span, parsed.tokens[open].span);
        assert_eq!(limited.diagnostics[0].code, DiagnosticCode::NestingTooDeep);
        assert_lossless(src, &limited.tokens);
    }
    let protected = "'{{{' # )))";
    assert!(
        !parse_with_limits(
            protected,
            ParseLimits {
                nesting_depth: Some(0),
                ..Default::default()
            }
        )
        .is_incomplete
    );
}
