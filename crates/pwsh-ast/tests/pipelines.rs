use pwsh_ast::Nested;
use pwsh_ast::Node;
use pwsh_ast::Span;
use pwsh_ast::Visit;
use pwsh_ast::parse;

#[test]
fn chain_operators_retain_their_own_spans() {
    let source = "a && b || c &";
    let result = parse(source);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let ast = result.ast;
    let outer = ast
        .find(ast.root(), Nested::Enter, |n| {
            matches!(n, Node::PipelineChain { .. })
        })
        .unwrap();
    let Node::PipelineChain {
        lhs_pipeline_chain,
        operator,
        background,
        ..
    } = &ast[outer]
    else {
        unreachable!()
    };
    assert!(*background);
    assert_eq!(operator.extent, Span::new(7, 9));
    assert_eq!(ast.text(outer), "a && b || c");
    let Node::PipelineChain {
        operator,
        background,
        ..
    } = &ast[*lhs_pipeline_chain]
    else {
        panic!("expected a left-associated chain")
    };
    assert!(!background);
    assert_eq!(operator.extent, Span::new(2, 4));
}

#[test]
fn missing_stage_at_end_of_input() {
    for (source, id, at, incomplete) in [
        ("foo |", "EmptyPipeElement", 5, true),
        ("foo | # comment", "EmptyPipeElement", 5, true),
        ("foo |\n", "EmptyPipeElement", 5, false),
        ("foo &&\n", "EmptyPipelineChainElement", 6, false),
        ("$x = 1 &&", "EmptyPipelineChainElement", 9, true),
    ] {
        let errors = parse(source).errors;
        assert_eq!(errors.len(), 1, "{source:?}: {errors:?}");
        assert_eq!(errors[0].id, id);
        assert_eq!(errors[0].span, Span::new(at, at));
        assert_eq!(errors[0].incomplete_input, incomplete, "{source:?}");
    }
}

#[test]
fn statement_rhs_can_be_followed_by_an_invocation() {
    let result = parse("$a = $b = if ($c) { 1 } else { 2 } & cmd");
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let ast = result.ast;
    let block = ast
        .find(ast.root(), Nested::Enter, |n| {
            matches!(n, Node::NamedBlock { .. })
        })
        .unwrap();
    let Node::NamedBlock { statements, .. } = &ast[block] else {
        unreachable!()
    };
    assert_eq!(statements.len(), 2);
    assert_eq!(ast.text(statements[1]), "& cmd");
}

#[test]
fn flat_pipelines_and_chains_do_not_exhaust_the_nesting_budget() {
    for separator in [" | ", " && "] {
        let source = vec!["cmd"; 10_000].join(separator);
        let result = parse(&source);
        assert!(result.errors.is_empty(), "{:?}", result.errors.first());
        let mut commands = 0;
        let _ = result
            .ast
            .visit(result.ast.root(), Nested::Enter, |_, node| {
                if matches!(node, Node::Command { .. }) {
                    commands += 1;
                }
                Visit::Continue
            });
        assert_eq!(commands, 10_000);
    }
}
