use pwsh_ast::Nested;
use pwsh_ast::Node;
use pwsh_ast::Span;
use pwsh_ast::Visit;
use pwsh_ast::parse;

const CLASS: &str = include_str!("../../../tests/powershell-oracle/ast/inputs/decl-class.ps1");
const ENUM: &str = include_str!("../../../tests/powershell-oracle/ast/inputs/decl-enum.ps1");

#[test]
fn methods_own_their_signature_and_body_through_a_definition() {
    let result = parse(CLASS);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let tree = result.ast;
    let method = tree
        .find(
            tree.root(),
            Nested::Enter,
            |n| matches!(n, Node::FunctionMember { name, .. } if name == "Scale"),
        )
        .unwrap();
    let Node::FunctionMember { definition, .. } = tree[method] else {
        unreachable!()
    };
    let Node::FunctionDefinition {
        parameters: Some(parameters),
        body,
        ..
    } = &tree[definition]
    else {
        panic!("expected one method parameter")
    };
    assert_eq!(tree.parent(definition), Some(method));
    assert_eq!(tree.parent(parameters[0]), Some(definition));
    assert_eq!(tree.parent(*body), Some(definition));
    assert_eq!(tree.text(definition), "Scale([int]$n) { return $n * 2 }");
    assert!(
        tree.text(method)
            .starts_with("[Obsolete()] hidden static [int]")
    );
}

#[test]
fn only_instance_constructors_receive_base_invocations() {
    let tree = parse(CLASS).ast;
    let mut calls = vec![];
    let _ = tree.visit(tree.root(), Nested::Enter, |id, node| {
        if let Node::BaseCtorInvokeMemberExpression { .. } = node {
            calls.push(id);
        }
        Visit::Continue
    });
    assert_eq!(calls.len(), 2);
    assert_eq!(tree.text(calls[0]), "base($message)");
    assert_eq!(tree.span(calls[1]), Span::default());
    for call in calls {
        let command = tree.parent(call).unwrap();
        let block = tree.parent(command).unwrap();
        let Node::NamedBlock { statements, .. } = &tree[block] else {
            panic!("constructor invocation must be in the implicit block")
        };
        assert_eq!(statements[0], command);
        assert!(!tree.text(block).contains("base("));
    }
}

#[test]
fn incomplete_declarations_preserve_every_consumed_token() {
    for source in [CLASS, ENUM] {
        for (end, _) in source.char_indices() {
            let prefix = &source[..end];
            let tree = parse(prefix).ast;
            let tokens = tree
                .tokens()
                .iter()
                .map(|t| t.text(prefix))
                .collect::<String>();
            assert_eq!(tokens, prefix);
        }
    }
}
