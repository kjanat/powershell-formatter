use pwsh_ast::{BuildError, Builder, Nested, Node, NodeKind, Position, Span, Visit};
use std::ops::ControlFlow;

fn variable(name: &str) -> Node {
    Node::VariableExpression {
        variable_path: name.to_owned(),
        splatted: false,
    }
}

#[test]
fn traversal_controls_parentage_and_lossless_positions() {
    let source = "# test\r\n'🎉'; $x; $y";
    let mut builder = Builder::new(source);
    let x = builder.add(Span::new(16, 18), variable("x")).unwrap();
    let y = builder.add(Span::new(20, 22), variable("y")).unwrap();
    let block = builder
        .add(
            Span::new(16, 18),
            Node::ScriptBlock {
                using_statements: vec![],
                attributes: vec![],
                param_block: None,
                dynamic_param_block: None,
                begin_block: None,
                process_block: None,
                end_block: Some(x),
                clean_block: None,
                requirements: None,
            },
        )
        .unwrap();
    let root = builder
        .add(
            Span::new(0, source.len()),
            Node::ErrorStatement {
                nested_ast: Some(vec![block, y]),
                flags: None,
                conditions: None,
                bodies: None,
                kind: None,
            },
        )
        .unwrap();
    let tree = builder.finish(root).unwrap();
    assert_eq!(tree.children(root), &[block, y]);
    assert_eq!(tree.ancestors(x).collect::<Vec<_>>(), [block, root]);
    assert_eq!(tree.text(x), "$x");
    assert_eq!(
        tree.positions(x),
        (
            Position { line: 2, column: 7 },
            Position { line: 2, column: 9 }
        )
    );
    let rebuilt: String = tree
        .tokens()
        .iter()
        .map(|t| t.text(tree.source()))
        .collect();
    assert_eq!(rebuilt, source);
    let is_variable = |node: &Node| node.kind() == NodeKind::VariableExpression;
    assert_eq!(tree.find(root, Nested::Enter, is_variable), Some(x));
    assert_eq!(tree.find(root, Nested::Skip, is_variable), Some(y));
    assert_eq!(tree.find(block, Nested::Skip, is_variable), Some(x));
    let mut visited = vec![];
    let result = tree.visit(root, Nested::Enter, |id, _| {
        visited.push(id);
        if id == block {
            Visit::Skip
        } else {
            Visit::Continue
        }
    });
    assert!(result.is_continue());
    assert_eq!(visited, [root, block, y]);
    visited.clear();
    let result = tree.visit(root, Nested::Enter, |id, _| {
        visited.push(id);
        if id == x {
            Visit::Stop
        } else {
            Visit::Continue
        }
    });
    assert_eq!(result, ControlFlow::Break(x));
    assert_eq!(visited, [root, block, x]);
}

#[test]
fn invalid_topology_and_utf8_boundaries() {
    let mut builder = Builder::new("🎉");
    let bad = Span::new(1, 2);
    assert_eq!(
        builder.add(bad, variable("bad")),
        Err(BuildError::InvalidSpan(bad))
    );
    let full = Span::new(0, 4);
    let leaf = builder.add(full, variable("x")).unwrap();
    assert_eq!(
        builder.add(
            full,
            Node::ArrayLiteral {
                elements: vec![leaf, leaf]
            }
        ),
        Err(BuildError::AlreadyParented(leaf))
    );
    let root = builder
        .add(
            full,
            Node::ArrayLiteral {
                elements: vec![leaf],
            },
        )
        .unwrap();
    let orphan = builder.add(full, variable("orphan")).unwrap();
    assert!(matches!(builder.finish(root), Err(BuildError::Disconnected(id)) if id == orphan));
}

#[test]
fn deep_build_walk_and_drop_on_small_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut builder = Builder::new("$x");
            let span = Span::new(0, 2);
            let mut root = builder.add(span, variable("x")).unwrap();
            for _ in 0..32_768 {
                root = builder
                    .add(span, Node::ParenExpression { pipeline: root })
                    .unwrap();
            }
            let tree = builder.finish(root).unwrap();
            let mut count = 0;
            assert!(
                tree.visit(root, Nested::Enter, |_, _| {
                    count += 1;
                    Visit::Continue
                })
                .is_continue()
            );
            assert_eq!(count, 32_769);
            drop(tree);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn class_method_parameters_and_body_share_a_function_definition() -> Result<(), BuildError> {
    use pwsh_ast::{Keyword, MemberAttributes, TokenKind};

    // PowerShell 7.7.1 reports the same extent for the member and definition.
    let mut builder = Builder::new("class C { M($p) {} }");
    let parameter_span = Span::new(12, 14);
    let name = builder.add(parameter_span, variable("p"))?;
    let parameter = builder.add(
        parameter_span,
        Node::Parameter {
            attributes: vec![],
            name,
            default_value: None,
        },
    )?;
    let body = builder.add(
        Span::new(16, 18),
        Node::ScriptBlock {
            using_statements: vec![],
            attributes: vec![],
            param_block: None,
            dynamic_param_block: None,
            begin_block: None,
            process_block: None,
            end_block: None,
            clean_block: None,
            requirements: None,
        },
    )?;
    let method = Span::new(10, 18);
    let definition = builder.add(
        method,
        Node::FunctionDefinition {
            name: "M".into(),
            parameters: Some(vec![parameter]),
            body,
            is_filter: false,
            is_workflow: false,
        },
    )?;
    let member = builder.add(
        method,
        Node::FunctionMember {
            attributes: vec![],
            return_type: None,
            definition,
            name: "M".into(),
            method_attributes: MemberAttributes::PUBLIC,
            is_constructor: false,
        },
    )?;
    let tree = builder.finish(member)?;
    assert_eq!(tree.tokens()[0].kind, TokenKind::Keyword(Keyword::Class));
    assert_eq!(tree.children(member), &[definition]);
    assert_eq!(tree.children(definition), &[parameter, body]);
    for child in [parameter, body] {
        assert_eq!(
            tree.ancestors(child).collect::<Vec<_>>(),
            [definition, member]
        );
    }
    Ok(())
}

#[test]
fn blocks_visit_traps_before_statements_even_when_written_last() -> Result<(), BuildError> {
    let source = "break; trap {}";
    for kind in [NodeKind::NamedBlock, NodeKind::StatementBlock] {
        let mut builder = Builder::new(source);
        let statement = builder.add(Span::new(0, 5), Node::BreakStatement { label: None })?;
        let body = builder.add(
            Span::new(12, 14),
            Node::StatementBlock {
                traps: None,
                statements: vec![],
            },
        )?;
        let trap = builder.add(
            Span::new(7, 14),
            Node::TrapStatement {
                trap_type: None,
                body,
            },
        )?;
        let traps = Some(vec![trap]);
        let statements = vec![statement];
        let block = match kind {
            NodeKind::NamedBlock => Node::NamedBlock {
                block_kind: pwsh_ast::BlockKind::End,
                unnamed: true,
                traps,
                statements,
            },
            NodeKind::StatementBlock => Node::StatementBlock { traps, statements },
            _ => unreachable!(),
        };
        let root = builder.add(Span::new(0, source.len()), block)?;
        let tree = builder.finish(root)?;
        assert_eq!(tree.children(root), &[trap, statement]);
        assert_eq!(tree.find(root, Nested::Enter, |_| true), Some(trap));
        let mut order = vec![];
        let result = tree.visit(root, Nested::Enter, |id, _| {
            order.push(id);
            Visit::Continue
        });
        assert!(result.is_continue());
        assert_eq!(order, [root, trap, body, statement]);
    }
    Ok(())
}
