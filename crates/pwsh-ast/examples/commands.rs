//! Run with `cargo run --offline -p pwsh-ast --example commands`.
//! Inspect a partial script without executing any of its commands.
use pwsh_ast::Nested;
use pwsh_ast::Node;
use pwsh_ast::Visit;
use pwsh_ast::parse;

fn main() {
    let source = r#"function Show {
    Get-Item src
    "🌍 $(Get-Date -Format o)"
}
"🌍"; $x = 1 +"#;
    let result = parse(source);
    let tree = &result.ast;
    let mut commands = vec![];
    let traversal = tree.visit(tree.root(), Nested::Enter, |id, node| {
        if let Node::Command { .. } = node {
            let function = tree.ancestors(id).find_map(|parent| match &tree[parent] {
                Node::FunctionDefinition { name, .. } => Some(name.as_str()),
                _ => None,
            });
            commands.push((function, tree.text(id)));
            println!("{} → {}", function.unwrap_or("<script>"), tree.text(id));
        }
        Visit::Continue
    });
    assert!(traversal.is_continue());
    assert_eq!(
        commands,
        [
            (Some("Show"), "Get-Item src"),
            (Some("Show"), "Get-Date -Format o")
        ]
    );

    let [error] = result.errors.as_slice() else {
        panic!("expected one diagnostic")
    };
    assert_eq!(error.id, "ExpectedValueExpression");
    assert!(error.incomplete_input && error.span.is_empty());
    assert_eq!(error.span.start, source.len());
    let at = tree.line_index().position(source, error.span.start);
    assert_eq!((at.line, at.column), (5, 15));
    println!("{} at {}:{}", error.id, at.line, at.column);
}
