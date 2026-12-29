use pwsh_ast::Nested;
use pwsh_ast::Node;
use pwsh_ast::NodeKind;
use pwsh_ast::TokenKind;
use pwsh_ast::parse;

#[test]
fn literal_segments_separate_decoded_text_from_identical_variable_spellings() {
    let source = r#""`$x $x$y`n$(Get-Item ""a $z"")!""#;
    let result = parse(source);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let tree = result.ast;
    let string = tree
        .find(tree.root(), Nested::Enter, |node| {
            node.kind() == NodeKind::ExpandableStringExpression
        })
        .unwrap();
    let Node::ExpandableStringExpression {
        nested_expressions,
        value,
        literal_segments,
        ..
    } = &tree[string]
    else {
        unreachable!()
    };
    let literals = literal_segments
        .iter()
        .map(|r| &value[r.clone()])
        .collect::<Vec<_>>();
    assert_eq!(literals, ["$x ", "", "\n", "!"]);
    assert_eq!(
        nested_expressions
            .iter()
            .map(|id| tree.text(*id))
            .collect::<Vec<_>>(),
        ["$x", "$y", r#"$(Get-Item ""a $z"")"#]
    );
    let command = tree
        .find(string, Nested::Enter, |node| {
            node.kind() == NodeKind::Command
        })
        .unwrap();
    assert_eq!(tree.text(command), r#"Get-Item ""a $z"""#);
    let variable = tree
        .find(command, Nested::Enter, |node| {
            node.kind() == NodeKind::VariableExpression
        })
        .unwrap();
    assert_eq!(tree.text(variable), "$z");
    assert_eq!(tree.tokens().len(), 1);
    assert_eq!(tree.tokens()[0].kind, TokenKind::StringExpandable);
    assert_eq!(tree.text(string), source);
}

#[test]
fn incomplete_prefixes_stay_lossless_and_sliceable() {
    for source in [
        include_str!("../../../tests/powershell-oracle/ast/inputs/interpolation-strings.ps1"),
        include_str!("../../../tests/powershell-oracle/ast/inputs/interpolation-arguments.ps1"),
        include_str!("../../../tests/powershell-oracle/ast/inputs/interpolation-here.ps1"),
    ] {
        for (end, _) in source.char_indices() {
            let text = &source[..end];
            let result = parse(text);
            let tree = result.ast;
            assert_eq!(
                tree.tokens()
                    .iter()
                    .map(|t| t.text(text))
                    .collect::<String>(),
                text
            );
            for e in result.errors {
                assert!(text.get(e.span.start..e.span.end).is_some(), "{e:?}");
            }
            let mut stack = vec![tree.root()];
            while let Some(id) = stack.pop() {
                let _ = tree.text(id);
                stack.extend(tree.children(id));
            }
        }
    }
}

#[test]
fn nested_strings_share_the_grammar_depth_limit() {
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(|| {
            // The type depth limit is independent of expression nesting.
            let ty = "[A".repeat(63) + "[int]" + &"]".repeat(63);
            let mixed = "\"$(1 + 2 * ".repeat(64) + &ty + &")\"".repeat(64);
            assert!(parse(&mixed).is_valid());

            for depth in [64, 65, 120] {
                let source = "\"$(".repeat(depth) + "1" + &")\"".repeat(depth);
                let result = parse(&source);
                if depth == 64 {
                    assert!(result.is_valid(), "{:?}", result.errors);
                } else {
                    assert!(result.errors.iter().any(|e| e.id == "ScriptTooComplicated"));
                }
                assert_eq!(result.ast.tokens()[0].text(&source), source);
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn a_leading_braced_variable_can_be_part_of_a_generic_argument() {
    let source = "Write-Output ${name}/file";
    let result = parse(source);
    assert!(result.errors.is_empty());
    let tree = result.ast;
    let word = tree
        .find(tree.root(), Nested::Enter, |node| {
            node.kind() == NodeKind::ExpandableStringExpression
        })
        .unwrap();
    assert_eq!(tree.text(word), "${name}/file");
    assert_eq!(tree.text(tree.children(word)[0]), "${name}");
}

#[test]
fn only_a_missing_operand_at_substitution_eof_is_incomplete() {
    for (source, offsets) in [
        (r#""$("$($x + )"; 2 + ; 123456789)""#, &[10, 18][..]),
        (r#""$(""$(1 + ; 2)""; 123456789)""#, &[10]),
        (r#""$(1 + )"; "longer prefix $(1 + )""#, &[6, 31]),
    ] {
        let errors = parse(source).errors;
        assert_eq!(
            errors.iter().map(|e| e.span.start).collect::<Vec<_>>(),
            offsets,
            "{source}"
        );
        assert!(
            errors
                .iter()
                .all(|e| e.id == "ExpectedValueExpression" && !e.incomplete_input),
            "{source}: {errors:?}"
        );
    }
    let errors = parse(r#""hello $(1 +"#).errors;
    assert!(
        errors
            .iter()
            .any(|e| e.id == "ExpectedValueExpression" && e.incomplete_input),
        "{errors:?}"
    );
}

#[test]
fn flat_substitution_errors_keep_byte_offsets_even_after_a_non_bmp_prefix() {
    let count = 4096;
    let statements = "1 + ; ".repeat(count);
    let source = format!(r#""🎉$({statements})""#);
    let errors = parse(&source).errors;
    assert_eq!(errors.len(), count);
    for (i, error) in errors.iter().enumerate() {
        assert_eq!(error.id, "ExpectedValueExpression");
        assert_eq!(error.span.end, 10 + 6 * i);
        assert!(!error.incomplete_input);
    }
}
