use pwsh_ast::Ast;
use pwsh_ast::Nested;
use pwsh_ast::Node;
use pwsh_ast::NodeKind;
use pwsh_ast::Span;
use pwsh_ast::parse;

fn valid(source: &str) -> Ast {
    let result = parse(source);
    assert!(result.errors.is_empty(), "{source}: {:?}", result.errors);
    result.ast
}

fn find(ast: &Ast, kind: NodeKind) -> Option<&Node> {
    ast.find(ast.root(), Nested::Enter, |node| node.kind() == kind)
        .map(|id| &ast[id])
}

#[test]
fn type_names_distinguish_generic_arguments_from_array_suffixes() {
    for (source, name, generic, rank) in [
        (
            "[System.Collections.Generic.Dictionary[string, int[,]]]",
            "System.Collections.Generic.Dictionary[string,int[,]]",
            true,
            None,
        ),
        (
            "[System.Collections.Generic.List[string][,,]]",
            "System.Collections.Generic.List[string][,,]",
            false,
            Some(3),
        ),
    ] {
        let ast = valid(source);
        let Some(Node::TypeExpression { type_name }) = find(&ast, NodeKind::TypeExpression) else {
            panic!("missing type in {source}")
        };
        assert_eq!(type_name.extent, Span::new(1, source.len() - 1));
        assert_eq!(type_name.name, name);
        assert_eq!(type_name.full_name, name);
        assert_eq!(type_name.is_generic, generic);
        assert_eq!(type_name.array_rank, rank);
    }
}

#[test]
fn assignment_checks_the_target_inside_casts_and_parentheses() {
    for source in ["[int]($x) = 1", "($a,$b) = 1,2", "$obj.M() = 1"] {
        assert!(
            find(&valid(source), NodeKind::AssignmentStatement).is_some(),
            "{source}"
        );
    }
    for (source, target) in [
        ("($a,$b) += 1,2", "$a,$b"),
        ("($x+1) = 1", "$x+1"),
        ("${x}?[0] = 1", "${x}?[0]"),
    ] {
        let errors = parse(source).errors;
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        assert_eq!(errors[0].id, "InvalidLeftHandSide");
        assert_eq!(errors[0].span.text(source), target);
    }
}

#[test]
fn whitespace_around_member_access_and_method_calls() {
    let call = NodeKind::InvokeMemberExpression;
    for source in ["$a. Foo(1)", "$a.\nFoo()"] {
        assert!(find(&valid(source), call).is_some(), "{source}");
    }
    for source in ["$a .Foo", "$a.Foo (1)", "$a.Foo[int] ()"] {
        let result = parse(source);
        assert!(!result.errors.is_empty(), "{source}");
        assert!(find(&result.ast, call).is_none(), "{source}");
    }
}

#[test]
fn binary_operator_keeps_source_spelling_and_byte_offsets() {
    let ast = valid("'😀' -cEq 'x'");
    let Some(Node::BinaryExpression {
        operator,
        error_position,
        ..
    }) = find(&ast, NodeKind::BinaryExpression)
    else {
        panic!("missing binary expression")
    };
    assert_eq!(operator.kind, "Ceq");
    assert_eq!(operator.extent.text(ast.source()), "-cEq");
    assert_eq!(operator.extent, Span::new(7, 11));
    assert_eq!(*error_position, operator.extent);
}

#[test]
fn missing_operand_in_parentheses_preserves_the_next_statement() {
    let result = parse("($x + )\n$y = 3");
    assert_eq!(result.errors.len(), 1);
    assert_eq!(result.errors[0].id, "ExpectedValueExpression");
    assert_eq!(result.errors[0].span, Span::new(5, 5));
    let ast = result.ast;
    let Some(Node::NamedBlock { statements, .. }) = find(&ast, NodeKind::NamedBlock) else {
        panic!("missing end block")
    };
    assert_eq!(statements.len(), 2);
    assert_eq!(ast.text(statements[1]), "$y = 3");
    assert_eq!(ast[statements[1]].kind(), NodeKind::AssignmentStatement);
}

#[test]
fn only_an_unqualified_ordered_cast_requires_a_hashtable() {
    for source in [
        "[ordered,Example]1",
        "[ordered[]]1",
        "[ordered[T]]1",
        "[Ordered]@{}",
    ] {
        valid(source);
    }
    let source = "[ordered]1";
    let errors = parse(source).errors;
    assert_eq!(errors.len(), 1);
    assert_eq!(errors[0].id, "OrderedAttributeOnlyOnHashLiteralNode");
    assert_eq!(errors[0].span.text(source), source);
}
