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
                assert!(result.is_valid(), "{:?}", result.errors);
                let limits = pwsh_ast::ParseLimits {
                    grammar_depth: Some(64),
                    ..Default::default()
                };
                match pwsh_ast::parse_with_limits(&source, limits) {
                    Ok(parsed) => assert!(depth == 64 && parsed.is_valid()),
                    Err(error) => {
                        assert!(depth > 64);
                        assert_eq!(error.resource, pwsh_ast::ParseResource::GrammarDepth);
                    }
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

#[test]
fn nested_substitutions_borrow_one_source_instead_of_copying_every_suffix() {
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(|| {
            let depth = 16_384;
            let source = "\"$(".repeat(depth) + "1" + &")\"".repeat(depth);
            let parsed = parse(&source);
            assert!(parsed.is_valid(), "{:?}", parsed.errors.first());
            let tree = parsed.ast;
            let mut count = 0;
            for (id, node) in tree.nodes() {
                if let Node::ExpandableStringExpression { value, .. } = node {
                    assert_eq!(value.as_ptr(), tree.text(id)[1..].as_ptr());
                    assert_eq!(value.len(), tree.text(id).len() - 2);
                    count += 1;
                }
            }
            assert_eq!(count, depth);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn decoded_literals_keep_original_substitutions_after_tree_drop() {
    let source = r#""é`n$x ""hi"" $(1 + 2)`t$z!""#;
    let result = parse(source);
    assert!(result.is_valid(), "{:?}", result.errors);
    let value = result
        .ast
        .nodes()
        .find_map(|(_, node)| match node {
            Node::ExpandableStringExpression { value, .. } => Some(value.clone()),
            _ => None,
        })
        .unwrap();
    drop(result);
    assert_eq!(value, "é\n$x \"hi\" $(1 + 2)\t$z!");
}

#[test]
fn malformed_nested_strings_keep_lexical_and_syntax_errors_in_order() {
    let n = 8192;
    let input = "\"$(".repeat(n) + "1";
    let parsed = parse(&input);
    assert_eq!(parsed.errors.len(), 3 * n);
    assert_eq!(
        parsed.errors[0].id,
        "IncompleteDollarSubexpressionReference"
    );
    assert_eq!(parsed.errors[1].id, "TerminatorExpectedAtEndOfString");
    for e in &parsed.errors[2 * n..] {
        assert_eq!(e.id, "MissingEndParenthesisInSubexpression");
        assert!(e.incomplete_input && e.synthetic_eof);
        assert_eq!(e.span.start, input.len());
    }
}

#[test]
fn deeply_escaped_quotes_keep_layer_specific_values_and_offsets() {
    fn source(n: usize) -> String {
        format!(
            "{}{}\"x{}\"{}",
            "\"$(".repeat(n),
            "`".repeat(n),
            "`".repeat(n),
            ")\"".repeat(n)
        )
    }
    let depth = 8192;
    let input = source(depth);
    let parsed = parse(&input);
    assert!(parsed.is_valid(), "{:?}", parsed.errors.first());
    let mut count = 0;
    for (id, node) in parsed.ast.nodes() {
        if let Node::ExpandableStringExpression {
            value,
            literal_segments,
            ..
        } = node
        {
            count += 1;
            let len = source(1).len() + 7 * (count - 1) - 2;
            assert_eq!(literal_segments[1], len..len);
            if [1, 2, depth / 2, depth].contains(&count) {
                let expected = source(count);
                assert_eq!(value.as_str(), &expected[1..expected.len() - 1]);
                assert_eq!(parsed.ast.text(id).len(), 5 * count + 2 * depth + 3);
            }
        }
    }
    assert_eq!(count, depth);
}

#[test]
fn automatic_variable_does_not_start_a_second_substitution() {
    let source = r#""$("$$(``"x``")")""#;
    let parsed = parse(source);
    assert!(parsed.is_valid(), "{:?}", parsed.errors);
    let mut strings = parsed.ast.nodes().filter_map(|(_, node)| match node {
        Node::ExpandableStringExpression { value, .. } => Some(value.as_str()),
        _ => None,
    });
    assert_eq!(strings.next(), Some(r#"$$("x")"#));
}

#[test]
fn quote_layers_cross_variable_and_command_segments_and_unclosed_children() {
    let n = 4096;
    let ticks = "`".repeat(n);
    for prefix in ["\"${x}$(", "\"$(echo foo", "\"$(1; "] {
        let source = format!("{}{ticks}\"x{ticks}\"{}", prefix.repeat(n), ")\"".repeat(n));
        let parsed = parse(&source);
        assert!(parsed.is_valid(), "{prefix} {:?}", parsed.errors.first());
        assert_eq!(
            parsed
                .ast
                .nodes()
                .filter(|(_, node)| matches!(node, Node::ExpandableStringExpression { .. }))
                .count(),
            n
        );
    }
    let input = format!("{}{ticks}\"x{ticks}\"", "\"$(".repeat(n));
    let parsed = parse(&input);
    assert_eq!(parsed.errors.len(), 3 * n);
    assert!(
        parsed.errors[2 * n..]
            .iter()
            .all(|e| e.synthetic_eof && e.span.start == input.len())
    );
}
