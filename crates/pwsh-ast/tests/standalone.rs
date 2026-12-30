use pwsh_ast::Nested;
use pwsh_ast::Visit;
use pwsh_ast::parse;
use std::fs;
use std::path::Path;

fn inspect(source: &str) {
    let result = parse(source);
    let tree = &result.ast;
    let lines = tree.line_index();
    let check = |span: pwsh_ast::Span| {
        let _ = span.text(source);
        for offset in [span.start, span.end] {
            let position = lines.position(source, offset);
            assert_eq!(lines.offset(source, position), offset);
        }
    };
    for error in &result.errors {
        check(error.span);
    }
    let _ = tree.visit(tree.root(), Nested::Enter, |id, _| {
        check(tree.span(id));
        Visit::Continue
    });
    assert!(
        tree.tokens()
            .iter()
            .flat_map(|t| t.text(source).bytes())
            .eq(source.bytes())
    );
}

#[test]
fn repository_corpus() {
    let dir = Path::new(env!("CARGO_MANIFEST_DIR")).join("../../tests/corpus/files");
    let mut count = 0;
    for entry in fs::read_dir(dir).unwrap() {
        let path = entry.unwrap().path();
        let source = fs::read_to_string(path).unwrap();
        inspect(source.trim_start_matches('\u{feff}'));
        count += 1;
    }
    assert!(count > 0);
}

#[test]
fn bounded_stack() {
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(|| {
            let source = "(".repeat(32_768) + "1" + &")".repeat(32_768);
            let result = parse(&source);
            assert!(result.is_valid(), "{:?}", result.errors.first());
            let tree = result.ast;
            let _ = tree.visit(tree.root(), Nested::Enter, |id, _| {
                let _ = tree.text(id);
                Visit::Continue
            });
            let chain = "1+".repeat(32_768) + "1";
            assert!(parse(&chain).is_valid());
        })
        .unwrap()
        .join()
        .unwrap();
}

fn deep_node() -> pwsh_ast::Node {
    use pwsh_ast::Node;
    use pwsh_ast::Span;
    use pwsh_ast::TypeComponents;
    use pwsh_ast::TypeName;

    fn leaf() -> TypeName {
        TypeName {
            extent: Span::default(),
            name: "T".into(),
            full_name: "T".into(),
            assembly_name: None,
            is_generic: false,
            array_rank: None,
            components: None,
        }
    }

    let mut ty = TypeName {
        extent: Span::new(1, 2),
        name: "Deepest".into(),
        full_name: "Deepest,Asm".into(),
        assembly_name: Some("Asm".into()),
        ..leaf()
    };
    for i in 0..32_768 {
        let (base, arguments) = if i % 2 == 0 {
            (ty, vec![])
        } else {
            (leaf(), vec![leaf(), ty])
        };
        ty = TypeName {
            components: Some(Box::new(TypeComponents { base, arguments })),
            is_generic: i % 2 != 0,
            array_rank: (i % 2 == 0).then_some(1),
            ..leaf()
        };
    }
    Node::TypeExpression { type_name: ty }
}

#[test]
fn manual_type_metadata_clones_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let original = deep_node();
            let copy = original.clone();
            drop(original);
            let pwsh_ast::Node::TypeExpression { type_name } = &copy else {
                panic!()
            };
            let mut current = type_name;
            for i in (0..32_768).rev() {
                let parts = current.components.as_ref().unwrap();
                assert_eq!(current.is_generic, i % 2 != 0);
                if i % 2 == 0 {
                    assert_eq!(current.array_rank, Some(1));
                    assert!(parts.arguments.is_empty());
                    current = &parts.base;
                } else {
                    assert_eq!(parts.base.name, "T");
                    assert_eq!(parts.arguments.len(), 2);
                    assert_eq!(parts.arguments[0].name, "T");
                    current = &parts.arguments[1];
                }
            }
            assert!(current.components.is_none());
            assert_eq!(current.name, "Deepest");
            assert_eq!(current.extent, pwsh_ast::Span::new(1, 2));
            assert_eq!(current.full_name, "Deepest,Asm");
            assert_eq!(current.assembly_name.as_deref(), Some("Asm"));
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn manual_type_metadata_formats_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let node = deep_node();
            for pretty in [false, true] {
                let text = if pretty {
                    format!("{node:#?}")
                } else {
                    format!("{node:?}")
                };
                assert_eq!(text.matches("TypeComponents {").count(), 32_768);
                assert_eq!(text.matches("TypeName {").count(), 65_537);
                assert_eq!(text.matches("Deepest,Asm").count(), 1);
                assert!(text.contains("arguments: []"));
                assert!(text.contains("assembly_name: Some(\"Asm\")"));
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn manual_type_metadata_drops_on_a_small_stack() {
    use pwsh_ast::Builder;
    use pwsh_ast::Span;
    std::thread::Builder::new()
        .stack_size(128 * 1024)
        .spawn(|| {
            let mut builder = Builder::new("");
            assert!(builder.add(Span::new(0, 1), deep_node()).is_err());
            let root = builder.add(Span::default(), deep_node()).unwrap();
            let tree = builder.finish(root).unwrap();
            assert!(
                tree.visit(root, Nested::Enter, |_, _| Visit::Continue)
                    .is_continue()
            );
            drop(tree);
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn type_depth_counts_suffixes_above_generic_arguments() {
    // Leaf, 30 inner arrays, two generics, then 31 outer arrays.
    let ty = format!(
        "Outer[string,Inner[int{}]]{}",
        "[]".repeat(30),
        "[]".repeat(31)
    );
    let at_limit = parse(&format!("[{ty}]"));
    assert!(at_limit.is_valid(), "{:?}", at_limit.errors);
    let above = format!("[{ty}[]]");
    assert!(parse(&above).is_valid());
    let limits = pwsh_ast::ParseLimits {
        type_depth: Some(64),
        ..Default::default()
    };
    assert!(
        pwsh_ast::parse_with_limits(&format!("[{ty}]"), limits)
            .unwrap()
            .is_valid()
    );
    let Err(error) = pwsh_ast::parse_with_limits(&above, limits) else {
        panic!("expected a host limit")
    };
    assert_eq!(error.resource, pwsh_ast::ParseResource::TypeDepth);
    assert_eq!(error.limit, 64);
    assert_eq!(error.span.text(&above), "[");
    assert!(parse("[System.Collections.Generic.List[int[]]]$items").is_valid());
}

#[test]
fn suffixes_cannot_compound_the_depth_budget() {
    // Each generic used to get a fresh suffix allowance on unwind.
    // Taken together these layers would yield 1 + 1 + 2 + ... + 63 names.
    let mut name = "int".to_owned();
    for suffixes in 0..63 {
        name = format!("G[{name}]{}", "[]".repeat(suffixes));
    }
    let source = format!("[{name}]; Get-Item");
    let result = parse(&source);
    assert!(result.is_valid(), "{:?}", result.errors);
    let limits = pwsh_ast::ParseLimits {
        type_depth: Some(64),
        ..Default::default()
    };
    assert!(
        matches!(pwsh_ast::parse_with_limits(&source,limits), Err(e) if e.resource==pwsh_ast::ParseResource::TypeDepth)
    );
    let tree = result.ast;
    let cmd = tree
        .find(tree.root(), Nested::Enter, |node| {
            matches!(node, pwsh_ast::Node::Command { .. })
        })
        .unwrap();
    assert_eq!(tree.text(cmd), "Get-Item");
}

#[test]
fn repeated_type_arguments_recover_the_preceding_type() {
    for (name, extra) in [
        ("A[B,C]", "D"),
        ("A[]", "D"),
        ("A[B][]", "D"),
        ("A[B]", "D[E]"),
        ("A[B]", "D[]"),
        ("A[B]", "D[E,F[]]"),
    ] {
        let source = format!("[{name}[{extra}]]; Get-Item");
        let result = parse(&source);
        assert_eq!(result.errors.len(), 1);
        assert_eq!(result.errors[0].id, "UnexpectedToken");
        assert_eq!(result.errors[0].span.text(&source), "D");
        let tree = result.ast;
        let id = tree
            .find(tree.root(), Nested::Enter, |node| {
                matches!(node, pwsh_ast::Node::TypeExpression { .. })
            })
            .unwrap();
        let pwsh_ast::Node::TypeExpression { type_name } = &tree[id] else {
            unreachable!()
        };
        assert_eq!(type_name.name, name);
        assert_eq!(type_name.extent.text(&source), name);
        assert_eq!(tree.text(id), format!("[{name}[{extra}]]"));
        let cmd = tree
            .find(tree.root(), Nested::Enter, |node| {
                matches!(node, pwsh_ast::Node::Command { .. })
            })
            .unwrap();
        assert_eq!(tree.text(cmd), "Get-Item");
    }
}
