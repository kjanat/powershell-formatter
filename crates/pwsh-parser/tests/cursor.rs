use pwsh_parser::Cursor;
use pwsh_parser::DiagnosticCode;
use pwsh_parser::Operator;
use pwsh_parser::ScanMode;
use pwsh_parser::Span;
use pwsh_parser::TokenFlags;
use pwsh_parser::TokenKind;
use pwsh_parser::tokenize;

#[test]
fn changing_context_rescans_the_same_bytes() {
    for (source, head) in [("2+2", "2"), ("1..5", "1"), ("[int]", "[")] {
        let mut scan = Cursor::new(source);
        assert_eq!(scan.peek().unwrap().text(source), head);
        scan.set_mode(ScanMode::CommandArgs);
        assert_eq!(scan.peek().unwrap().text(source), source);
        scan.set_mode(ScanMode::ExprOperand);
        assert_eq!(scan.advance().unwrap().text(source), head);
        assert_eq!(scan.finish().tokens, tokenize(source).tokens);
    }

    let source = "Write-Output 2+2 (2+2) 1..5";
    let mut scan = Cursor::new(source);
    let mut parts = Vec::new();
    while let Some(t) = scan.advance() {
        parts.push(t.text(source));
    }
    assert_eq!(
        parts,
        ["Write-Output", "2+2", "(", "2", "+", "2", ")", "1..5"]
    );
}

#[test]
fn parser_selects_names_keys_parameters_and_operators() {
    for (text, mode) in [
        ("if", ScanMode::HashKey),
        ("class", ScanMode::ArgMemberName),
    ] {
        let mut scan = Cursor::new(text);
        assert!(matches!(scan.peek().unwrap().kind, TokenKind::Keyword(_)));
        scan.set_mode(mode);
        assert_eq!(scan.advance().unwrap().kind, TokenKind::Identifier);
    }
    let source = "-cEq -5";
    let mut scan = Cursor::new(source);
    scan.set_mode(ScanMode::CommandArgs);
    assert_eq!(scan.peek().unwrap().kind, TokenKind::Parameter);
    scan.set_mode(ScanMode::ExprOperator);
    assert_eq!(
        scan.advance().unwrap().operator(source),
        Some(Operator::Ceq)
    );
    assert_eq!(scan.advance().unwrap().text(source), "-5");

    let source = "1?2:3";
    let mut scan = Cursor::new(source);
    assert_eq!(scan.peek().unwrap().text(source), source);
    scan.set_mode(ScanMode::ExprOperand);
    let ops: Vec<_> = scan
        .finish()
        .tokens
        .iter()
        .filter_map(|t| t.operator(source))
        .collect();
    assert_eq!(ops, [Operator::QuestionMark, Operator::Colon]);
}

#[test]
fn dash_boundaries_follow_the_chosen_mode() {
    for (source, head, op, tail) in [
        ("-eq2", "-eq", Operator::Ieq, "2"),
        ("--% raw", "--", Operator::MinusMinus, "%"),
    ] {
        let mut scan = Cursor::new(source);
        scan.set_mode(ScanMode::CommandArgs);
        assert_eq!(
            scan.peek().unwrap().text(source),
            source.split_whitespace().next().unwrap()
        );
        scan.set_mode(ScanMode::ExprOperator);
        let token = scan.advance().unwrap();
        assert_eq!(token.text(source), head);
        assert_eq!(token.operator(source), Some(op));
        assert_eq!(scan.advance().unwrap().text(source), tail);
    }
}

#[test]
fn nested_checkpoints_restore_popped_frames_and_pending_signature() {
    for source in [
        "[System.String]::Empty",
        "@{ if = ($env:Path) }",
        "class C { hidden [int] $x }",
    ] {
        let mut scan = Cursor::new(source);
        scan.advance();
        let offset = scan.position();
        let mode = scan.mode();
        scan.checkpoint();
        scan.advance();
        scan.checkpoint();
        while scan.advance().is_some() {}
        scan.commit();
        scan.rewind();
        assert_eq!((scan.position(), scan.mode()), (offset, mode));
        let actual = scan.finish();
        assert_eq!(actual.tokens, tokenize(source).tokens);
        assert!(actual.diagnostics.is_empty());
    }
}

#[test]
fn speculation_hides_and_restores_diagnostics_and_trivia_even_at_eof() {
    let source = " `\r\n  # note\r\n  ) <# unfinished";
    let mut scan = Cursor::new(source);
    assert_eq!(scan.peek().unwrap().kind, TokenKind::Newline);
    let trivia = scan.leading_trivia();
    assert!(trivia[0].flags.contains(TokenFlags::LINE_CONTINUATION));
    assert_eq!(trivia[1].kind, TokenKind::LineComment);
    assert_eq!(scan.position(), 0);
    assert!(scan.tokens().is_empty());
    scan.advance();
    scan.checkpoint();
    assert_eq!(scan.peek().unwrap().kind, TokenKind::RParen);
    scan.set_mode(ScanMode::CommandArgs);
    assert!(scan.diagnostics().is_empty());
    scan.advance();
    assert_eq!(scan.diagnostics().len(), 1);
    assert_eq!(scan.peek(), None);
    assert_eq!(
        scan.leading_trivia().last().unwrap().kind,
        TokenKind::BlockComment
    );
    assert_eq!(scan.diagnostics().len(), 1);
    scan.rewind();
    assert!(scan.diagnostics().is_empty());
    let actual = scan.finish();
    assert_eq!(actual.tokens, tokenize(source).tokens);
    assert_eq!(actual.diagnostics, tokenize(source).diagnostics);
    assert_eq!(actual.diagnostics.len(), 2);
}

#[test]
fn verbatim_tail_survives_peek_and_rollback() {
    let source = "tool --%  $a + \"a|b\" | next";
    let mut scan = Cursor::new(source);
    scan.advance();
    assert_eq!(scan.advance().unwrap().text(source), "--%");
    assert_eq!(scan.position(), 8);
    scan.checkpoint();
    assert_eq!(scan.peek().unwrap().kind, TokenKind::RawArgument);
    scan.advance();
    scan.rewind();
    assert_eq!(scan.advance().unwrap().text(source), "$a + \"a|b\" ");
    assert_eq!(scan.advance().unwrap().kind, TokenKind::Pipe);
    assert_eq!(scan.finish().tokens, tokenize(source).tokens);
}

#[test]
fn nested_scans_are_bounded_and_use_absolute_coordinates() {
    let source = "echo\n🎉 \"$(1 + 'oops)\"";
    let mut outer = Cursor::new(source);
    let first = outer.peek();
    let start = source.find("1 +").unwrap();
    let end = source.find(')').unwrap();
    let mut child = outer.nested(Span::new(start, end)).unwrap();
    assert!(child.nested(Span::new(0, start)).is_none());
    assert!(child.nested(Span::new(start, end + 1)).is_none());
    assert!(outer.nested(Span::new(6, end)).is_none());
    assert_eq!(child.advance().unwrap().span.start, start);
    let out = child.finish();
    assert_eq!(out.tokens.last().unwrap().span.end, end);
    let err = &out.diagnostics[0];
    assert_eq!(err.code, DiagnosticCode::UnterminatedString);
    assert_eq!((err.position.line, err.position.column), (2, 11));
    assert_eq!(outer.peek(), first);
    assert!(outer.diagnostics().is_empty());
    assert_eq!(outer.finish().tokens, tokenize(source).tokens);
}

#[test]
fn repeated_lookahead_is_lossless_at_depth() {
    let source = format!("{}$script:x{}", "(".repeat(32768), ")".repeat(32768));
    let mut scan = Cursor::new(&source);
    scan.checkpoint();
    while let Some(token) = scan.peek() {
        assert_eq!(scan.peek(), Some(token));
        assert_eq!(scan.advance(), Some(token));
    }
    assert!(
        scan.tokens()
            .iter()
            .any(|t| t.kind == TokenKind::Variable && t.text(&source) == "$script:x")
    );
    scan.rewind();
    assert_eq!(scan.position(), 0);
    assert_eq!(scan.finish().tokens, tokenize(&source).tokens);
}

#[test]
fn only_ascii_dashes_stop_argument_parsing() {
    for marker in ["––%", "-—%", "―-%"] {
        let source = format!("tool {marker} $x; $a=1");
        let mut scan = Cursor::new(&source);
        scan.advance();
        let word = scan.advance().unwrap();
        assert_eq!(word.text(&source), marker);
        assert_eq!(word.kind, TokenKind::Generic);
        assert_eq!(scan.advance().unwrap().kind, TokenKind::Variable);
        assert_eq!(scan.advance().unwrap().kind, TokenKind::Semicolon);
        assert_eq!(scan.finish().tokens, tokenize(&source).tokens);
    }
}

#[test]
fn command_fractions_respect_word_and_member_boundaries() {
    for source in [
        "Write-Output .5",
        "cmd -N:.5",
        "cmd 1,.5",
        "cmd .5kb",
        "cmd .5e2",
    ] {
        let tokens = tokenize(source).tokens;
        assert_eq!(tokens.last().unwrap().kind, TokenKind::Number, "{source}");
    }
    for source in ["cmd .5hello", "cmd .5+2", "cmd -.5"] {
        assert_eq!(
            tokenize(source).tokens.last().unwrap().kind,
            TokenKind::Generic,
            "{source}"
        );
    }
    let source = "cmd $x.5";
    assert_eq!(tokenize(source).tokens.last().unwrap().text(source), "5");
}

#[test]
fn interpolation_lookup_respects_bounds_and_reports_absolute_quote_escapes() {
    let source = "before ) é $(`“ 🎉 $(x(2)) \"\"\"\" ”“ ) $(tail";
    let cursor = Cursor::new(source);
    let at = source.find("$(").unwrap();
    let end = source.find(") $(tail").unwrap() + 1;
    let outer = cursor.subexpression(Span::new(at, source.len())).unwrap();
    assert!(outer.complete);
    assert_eq!(outer.span, Span::new(at, end));
    let quotes: Vec<_> = outer.quote_escapes.iter().map(|s| s.text(source)).collect();
    assert_eq!(quotes, ["`", "\"", "\"", "”"]);
    let inner = source.find("$(x").unwrap();
    let nested = cursor.nested(Span::new(inner, end)).unwrap();
    let found = nested.subexpression(Span::new(inner, end)).unwrap();
    assert!(found.complete && found.quote_escapes.is_empty());
    assert_eq!(found.span.text(source), "$(x(2))");
    assert!(nested.subexpression(outer.span).is_none());
    assert!(
        nested
            .subexpression(Span::new(inner, source.len()))
            .is_none()
    );
    assert!(nested.subexpression(Span::new(inner, inner + 1)).is_none());
    let partial = cursor
        .subexpression(Span::new(at, source.find('“').unwrap()))
        .unwrap();
    assert!(!partial.complete && partial.quote_escapes.is_empty());
    let tail = cursor
        .subexpression(Span::new(end + 1, source.len()))
        .unwrap();
    assert!(!tail.complete);
    assert_eq!(tail.span.text(source), "$(tail");
}

#[test]
fn deeply_nested_interpolation_reuses_the_match_index_across_cursors() {
    let depth = 32_768;
    let source = "\"$(".repeat(depth) + "1" + &")\"".repeat(depth);
    let cursor = Cursor::new(&source);
    for level in 0..depth {
        let start = 3 * level;
        let end = source.len() - 2 * level;
        let mut nested = cursor.nested(Span::new(start, end)).unwrap();
        let token = nested.advance().unwrap();
        assert_eq!(token.span, Span::new(start, end));
        let found = nested.subexpression(Span::new(start + 1, end - 1)).unwrap();
        assert!(found.complete && found.quote_escapes.is_empty());
        assert_eq!(found.span, Span::new(start + 1, end - 1));
    }
}
