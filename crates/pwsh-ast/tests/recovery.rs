use pwsh_ast::DiagnosticPhase::*;
use pwsh_ast::Nested;
use pwsh_ast::Node;
use pwsh_ast::Span;
use pwsh_ast::parse;
use std::fs;
use std::path::Path;

#[test]
fn structural_completeness_does_not_imply_validity() {
    for (source, id, phase) in [
        ("$x = 1 +", "ExpectedValueExpression", Syntax),
        ("1 = 2", "InvalidLeftHandSide", Semantic),
        ("Get-X | 2", "ExpressionsMustBeFirstInPipeline", Syntax),
        ("param($x, ${X})", "DuplicateFormalParameter", Semantic),
    ] {
        assert!(!pwsh_parser::parse(source).is_incomplete, "{source}");
        let result = parse(source);
        assert!(!result.is_valid());
        assert_eq!(result.errors.len(), 1);
        let error = &result.errors[0];
        assert_eq!((error.id, error.phase), (id, phase));
    }
    assert!(parse("function f($x) { [Foo()]$x = 1 }; function g($x) {}").is_valid());
}

#[test]
fn unterminated_tokens_precede_unwinding_and_validation() {
    let source = "param($a,$A) if ($a) { @(1; \"🌍";
    let result = parse(source);
    assert_eq!(
        result
            .errors
            .iter()
            .map(|e| (e.phase, e.id))
            .collect::<Vec<_>>(),
        [
            (Lexical, "TerminatorExpectedAtEndOfString"),
            (Syntax, "MissingEndParenthesisInSubexpression"),
            (Syntax, "MissingEndCurlyBrace"),
            (Semantic, "DuplicateFormalParameter"),
        ]
    );
    let missing = &result.errors[1];
    assert_eq!(missing.span, Span::new(source.len(), source.len()));
    assert!(missing.synthetic_eof && missing.incomplete_input);
    assert_eq!(result.errors[2].span.text(source), "{");
}

fn check_spans(source: &str) {
    let result = parse(source);
    for error in &result.errors {
        let s = error.span;
        assert!(source.get(s.start..s.end).is_some(), "{source:?} {error:?}");
    }
    let tree = result.ast;
    assert_eq!(
        tree.tokens()
            .iter()
            .map(|t| t.text(source))
            .collect::<String>(),
        source
    );
    let _ = tree.visit(tree.root(), Nested::Enter, |id, _| {
        let _ = tree.text(id);
        pwsh_ast::Visit::Continue
    });
}

#[test]
fn all_fixture_prefixes_are_inspectable() {
    let dir =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/powershell-oracle/ast/inputs");
    for file in fs::read_dir(dir).unwrap() {
        let source = fs::read_to_string(file.unwrap().path()).unwrap();
        for end in source.char_indices().map(|(i, _)| i).chain([source.len()]) {
            check_spans(&source[..end]);
        }
    }
}

#[test]
fn recovery_preserves_the_next_statement() {
    for prefix in [
        "if ($é)",
        "[Foo('🌍')]",
        "if ($x) { $(1 }",
        "$名 = '🎉' +",
        "$x = 1 | | echo",
        &"(".repeat(32768),
    ] {
        let source = format!("{prefix}; $ok = 42");
        check_spans(&source);
        let result = parse(&source);
        assert!(!result.is_valid(), "{source}");
        let tree = result.ast;
        let id = tree
            .find(
                tree.root(),
                Nested::Enter,
                |n| matches!(n,Node::AssignmentStatement {left,..} if tree.text(*left) == "$ok"),
            )
            .unwrap();
        assert_eq!(tree.text(id), "$ok = 42");
    }
}

#[test]
fn switch_reports_unclosed_blocks_independently_of_duplicate_defaults() {
    let source = "switch (1) { default {} default {}";
    let errors = parse(source).errors;
    assert_eq!(
        errors
            .iter()
            .map(|e| (e.id, e.span, e.incomplete_input))
            .collect::<Vec<_>>(),
        [
            ("MultipleSwitchDefaultClauses", Span::new(24, 31), false),
            ("MissingEndCurlyBrace", Span::new(11, 12), true),
        ]
    );

    for (source, ids) in [
        (
            "switch (1) { default {} default {",
            &[
                "MissingEndCurlyBrace",
                "MultipleSwitchDefaultClauses",
                "MissingEndCurlyBrace",
            ][..],
        ),
        (
            "switch () { default {}",
            &["PipelineValueRequired", "MissingEndCurlyBrace"],
        ),
        (
            "switch (1) { default {} default",
            &["MissingSwitchStatementClause"],
        ),
        ("switch (1) {", &["MissingSwitchConditionExpression"]),
    ] {
        let errors = parse(source).errors;
        assert_eq!(
            errors.iter().map(|e| e.id).collect::<Vec<_>>(),
            ids,
            "{source}"
        );
        assert!(errors.last().unwrap().incomplete_input);
    }
}
