use pwsh_ast::{Nested, Visit, parse};
use std::{fs, path::Path};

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
            assert!(result.errors.iter().any(|e| e.id == "ScriptTooComplicated"));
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

#[test]
fn manual_type_metadata_drops_on_a_small_stack() {
    use pwsh_ast::{Builder, Node, Span, TypeComponents, TypeName};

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

    fn deep_node() -> Node {
        let mut ty = leaf();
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
    assert!(!parse(&format!("[{ty}[]]")).is_valid());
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
    assert!(!result.is_valid());
    let tree = result.ast;
    let cmd = tree
        .find(tree.root(), Nested::Enter, |node| {
            matches!(node, pwsh_ast::Node::Command { .. })
        })
        .unwrap();
    assert_eq!(tree.text(cmd), "Get-Item");
}
