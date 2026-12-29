use pwsh_ast::BuildError;
use pwsh_ast::Builder;
use pwsh_ast::Nested;
use pwsh_ast::Node;
use pwsh_ast::NodeKind;
use pwsh_ast::Position;
use pwsh_ast::Span;
use pwsh_ast::Visit;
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
    let expression = builder
        .add(
            Span::new(16, 18),
            Node::ScriptBlockExpression {
                script_block: block,
            },
        )
        .unwrap();
    let root = builder
        .add(
            Span::new(0, source.len()),
            Node::ErrorStatement {
                nested_ast: Some(vec![expression, y]),
                flags: None,
                conditions: None,
                bodies: None,
                kind: None,
            },
        )
        .unwrap();
    let tree = builder.finish(root).unwrap();
    assert_eq!(tree.children(root), &[expression, y]);
    assert_eq!(
        tree.ancestors(x).collect::<Vec<_>>(),
        [block, expression, root]
    );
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
    assert_eq!(
        tree.find(expression, Nested::Skip, |_| true),
        Some(expression)
    );
    assert_eq!(
        tree.find(expression, Nested::Skip, |n| n.kind()
            == NodeKind::ScriptBlock),
        None
    );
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
    assert_eq!(visited, [root, expression, block, y]);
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
    assert_eq!(visited, [root, expression, block, x]);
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
    use pwsh_ast::Keyword;
    use pwsh_ast::MemberAttributes;
    use pwsh_ast::TokenKind;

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
    assert_eq!(
        tree.find(member, Nested::Skip, |n| n.kind() == NodeKind::Parameter),
        None
    );
    assert_eq!(
        tree.find(definition, Nested::Enter, |n| n.kind()
            == NodeKind::Parameter),
        Some(parameter)
    );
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
        assert_eq!(tree.find(root, Nested::Enter, |_| true), Some(root));
        assert_eq!(
            tree.find(root, Nested::Skip, |n| n.kind() == NodeKind::TrapStatement),
            Some(trap)
        );
        assert_eq!(
            tree.find(trap, Nested::Skip, |n| n.kind() == NodeKind::StatementBlock),
            None
        );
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

// Give each role a distinct leaf so ordering checks are independent of grammar.
fn check_roles<const N: usize>(
    build: impl FnOnce([pwsh_ast::NodeId; N]) -> Node,
    expected: &[usize],
) {
    let mut builder = Builder::new("x".repeat(N));
    let roles = std::array::from_fn(|i| builder.add(Span::new(i, i + 1), variable("x")).unwrap());
    let root = builder.add(Span::new(0, N), build(roles)).unwrap();
    let tree = builder.finish(root).unwrap();
    assert_eq!(tree.children(root).len(), N);
    for role in roles {
        assert_eq!(tree.parent(role), Some(root));
        assert!(tree.children(root).contains(&role));
    }
    let mut order = vec![];
    let result = tree.visit(root, Nested::Enter, |id, _| {
        order.push(id);
        Visit::Continue
    });
    assert!(result.is_continue());
    let expected_ids = std::iter::once(root)
        .chain(expected.iter().map(|&i| roles[i]))
        .collect::<Vec<_>>();
    assert_eq!(order, expected_ids);
    assert_eq!(
        tree.find(root, Nested::Enter, |node| node.kind()
            == NodeKind::VariableExpression),
        Some(roles[expected[0]])
    );
}

#[test]
fn do_loops_visit_condition_before_body() {
    check_roles(
        |[body, condition]| Node::DoWhileStatement {
            body,
            condition,
            label: None,
        },
        &[1, 0],
    );
    check_roles(
        |[body, condition]| Node::DoUntilStatement {
            body,
            condition,
            label: None,
        },
        &[1, 0],
    );
}

#[test]
fn property_type_precedes_attributes_and_initializer() {
    check_roles(
        |[attr, ty, value]| Node::PropertyMember {
            attributes: vec![attr],
            property_type: Some(ty),
            initial_value: Some(value),
            name: "x".into(),
            property_attributes: pwsh_ast::MemberAttributes::PUBLIC,
        },
        &[1, 0, 2],
    );
}

#[test]
fn clause_and_hashtable_pairs_keep_their_order() {
    use pwsh_ast::Clause;
    use pwsh_ast::KeyValue;

    check_roles(
        |[condition, body, otherwise]| Node::IfStatement {
            clauses: vec![Clause { condition, body }],
            else_clause: Some(otherwise),
        },
        &[0, 1, 2],
    );
    check_roles(
        |[k1, v1, k2, v2]| Node::Hashtable {
            key_value_pairs: vec![
                KeyValue { key: k1, value: v1 },
                KeyValue { key: k2, value: v2 },
            ],
        },
        &[0, 1, 2, 3],
    );
}

#[test]
fn error_flag_arguments_precede_conditions_and_bodies() {
    use pwsh_ast::ErrorFlag;
    use pwsh_ast::SyntaxToken;

    check_roles(
        |[argument, condition, body]| Node::ErrorStatement {
            nested_ast: None,
            flags: Some(vec![ErrorFlag {
                name: "File".into(),
                token: SyntaxToken {
                    kind: "Parameter".into(),
                    extent: Span::default(),
                },
                argument: Some(argument),
            }]),
            conditions: Some(vec![condition]),
            bodies: Some(vec![body]),
            kind: None,
        },
        &[0, 1, 2],
    );
}

#[test]
fn data_and_foreach_retain_unvisited_children() {
    check_roles(
        |[a, b, body]| Node::DataStatement {
            commands_allowed: vec![a, b],
            body,
            variable: None,
        },
        &[2],
    );
    check_roles(
        |[limit, variable, condition, body]| Node::ForEachStatement {
            throttle_limit: Some(limit),
            variable,
            condition,
            body,
            label: None,
            parallel: true,
        },
        &[1, 2, 3],
    );
    check_roles(
        |[variable, condition, body]| Node::ForEachStatement {
            throttle_limit: None,
            variable,
            condition,
            body,
            label: None,
            parallel: false,
        },
        &[0, 1, 2],
    );
}

#[test]
fn base_constructor_is_visited_but_search_starts_with_receiver() {
    let mut builder = Builder::new("");
    let span = Span::new(0, 0);
    let expression = builder.add(span, variable("this")).unwrap();
    let member = builder
        .add(
            span,
            Node::StringConstantExpression {
                value: ".ctor".into(),
                string_constant_type: pwsh_ast::StringConstantType::BareWord,
            },
        )
        .unwrap();
    let call = builder
        .add(
            span,
            Node::BaseCtorInvokeMemberExpression {
                expression,
                member,
                arguments: None,
                generic_type_arguments: None,
                is_static: false,
                null_conditional: false,
            },
        )
        .unwrap();
    let tree = builder.finish(call).unwrap();
    assert_eq!(
        tree.visit(call, Nested::Enter, |_, _| Visit::Stop),
        ControlFlow::Break(call)
    );
    assert_eq!(tree.find(call, Nested::Enter, |_| true), Some(expression));
}
