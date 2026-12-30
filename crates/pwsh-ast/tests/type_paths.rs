use pwsh_ast::Ast;
use pwsh_ast::DiagnosticPhase;
use pwsh_ast::Nested;
use pwsh_ast::Node;
use pwsh_ast::ParseLimits;
use pwsh_ast::ParseResource;
use pwsh_ast::Span;
use pwsh_ast::TypeName;
use pwsh_ast::parse;
use pwsh_ast::parse_with_limits;

fn expression(ast: &Ast) -> &TypeName {
    let id = ast
        .find(ast.root(), Nested::Enter, |n| {
            matches!(n, Node::TypeExpression { .. })
        })
        .unwrap();
    let Node::TypeExpression { type_name } = &ast[id] else {
        unreachable!()
    };
    type_name
}

#[test]
fn nested_qualifiers_apply_to_bases_but_arrays_use_the_unqualified_element() {
    let source = "[G[[A,ABC],[G[[B,XYZ]][,],DEF]],Root]";
    let parsed = parse(source);
    assert!(parsed.is_valid(), "{:?}", parsed.errors);
    let root = expression(&parsed.ast);
    assert_eq!(root.name, "G[A,G[B][,]]");
    assert_eq!(root.full_name, "G[A,ABC,G[B][,],DEF],Root");
    assert_eq!(root.assembly_name.as_deref(), Some("Root"));
    assert_eq!(root.extent.text(source), "G[[A,ABC],[G[[B,XYZ]][,],DEF]]");
    let parts = root.components.as_ref().unwrap();
    assert_eq!(parts.base.full_name, "G,Root");
    assert_eq!(parts.arguments[0].extent.text(source), "A,ABC");
    let array = &parts.arguments[1];
    assert_eq!(array.full_name, "G[B][,],DEF");
    assert_eq!(array.extent.text(source), "G[[B,XYZ]][,]");
    let generic = &array.components.as_ref().unwrap().base;
    assert_eq!(generic.full_name, "G[B,XYZ],DEF");
    assert_eq!(generic.extent.text(source), "G[[B,XYZ]]");
    assert_eq!(generic.components.as_ref().unwrap().base.full_name, "G,DEF");
}

#[test]
fn jagged_types_have_no_implicit_powershell_depth_limit() {
    for n in [199, 200, 201, 256] {
        let arrays = "[]".repeat(n);
        for source in [
            format!("[int{arrays}]"),
            format!("[G[int]{arrays}]$x"),
            format!("param([int{arrays}]$x)"),
            format!("try {{}} catch [int{arrays}] {{}}"),
            format!("[G[int{arrays}]]"),
            format!("$a.M[int{arrays}]()"),
            format!("[int{arrays}()]$a"),
        ] {
            let parsed = parse(&source);
            assert!(parsed.is_valid(), "{source}: {:?}", parsed.errors);
        }
    }
}

#[test]
fn deep_array_paths_retain_every_rank_and_respect_the_host_boundary() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let n = 32_768;
            let name = format!("int{}", "[][,]".repeat(n / 2));
            let source = format!("[{name}]");
            let bounded = |limit| {
                parse_with_limits(
                    &source,
                    ParseLimits {
                        type_depth: Some(limit),
                        ..Default::default()
                    },
                )
            };
            let parsed = bounded(n + 1).unwrap();
            assert!(parsed.is_valid(), "{:?}", parsed.errors);
            let mut ty = expression(&parsed.ast);
            assert_eq!(ty.name, name);
            for i in (0..n).rev() {
                assert_eq!(ty.array_rank, Some(i % 2 + 1));
                let parts = ty.components.as_ref().unwrap();
                assert!(parts.arguments.is_empty());
                ty = &parts.base;
            }
            assert_eq!(ty.name, "int");
            assert!(ty.components.is_none());
            let Err(limit) = bounded(n) else {
                panic!("host type depth must include the leaf")
            };
            assert_eq!(limit.resource, ParseResource::TypeDepth);
            assert_eq!(limit.limit, n);
            assert_eq!(limit.span, Span::new(source.len() - 4, source.len() - 3));
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn array_rank_checks_are_independent_of_jagged_depth() {
    let commas = ",".repeat(31);
    let valid = format!("[int[{commas}]{}]", "[]".repeat(201));
    assert!(parse(&valid).is_valid());
    let source = format!("[int[{commas},][]]");
    let parsed = parse(&source);
    assert_eq!(parsed.errors.len(), 1);
    let error = &parsed.errors[0];
    assert_eq!(error.id, "ArrayHasTooManyDimensions");
    assert_eq!(error.phase, DiagnosticPhase::Syntax);
    assert_eq!(error.span, Span::new(5, 37));
    assert!(!error.incomplete_input);
    assert_eq!(expression(&parsed.ast).name, "int[]");
}

#[test]
fn host_depth_counts_each_path_independently() {
    for (source, depth) in [
        ("[int]", 1),
        ("[G[A,B,C]]", 2),
        ("[G[A[],B,C[]][]]", 4),
        ("$x.M[A,B[,],G[C,D]]()", 2),
    ] {
        let bounded = |n| {
            parse_with_limits(
                source,
                ParseLimits {
                    type_depth: Some(n),
                    ..Default::default()
                },
            )
        };
        assert!(bounded(depth).unwrap().is_valid(), "{source}");
        let Err(limit) = bounded(depth - 1) else {
            panic!("expected a host limit for {source}")
        };
        assert_eq!(limit.resource, ParseResource::TypeDepth);
        assert_eq!(limit.limit, depth - 1);
        assert!(!limit.span.text(source).is_empty());
    }
}

#[test]
fn parsed_deep_generic_paths_share_text_clone_remap_and_drop_on_a_small_stack() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let n = 32_768;
            let name = format!("{}int{}", "G[".repeat(n), "]".repeat(n));
            // Expandable strings use a nested parser and remap every component.
            let source = format!(r#""before $(""text""; [{name}]) after""#);
            let parsed = parse(&source);
            assert!(parsed.is_valid(), "{:?}", parsed.errors);
            let root = expression(&parsed.ast).clone();
            drop(parsed);
            assert_eq!(root.name, name);
            assert_eq!(root.full_name, name);
            let mut current = &root;
            for i in 0..n {
                assert_eq!(
                    current.name.as_ptr(),
                    root.name.as_bytes()[2 * i..].as_ptr()
                );
                current = &current.components.as_ref().unwrap().arguments[0];
            }
            assert_eq!(current.name, "int");
            assert_eq!(current.extent.text(&source), "int");
            let malformed = format!("[{}int{}", "G[".repeat(n), "]".repeat(n - 1));
            assert!(!parse(&malformed).is_valid());
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn deeply_qualified_types_materialize_the_requested_spelling_without_recursive_calls() {
    std::thread::Builder::new()
        .stack_size(256 * 1024)
        .spawn(|| {
            let n = 8192;
            let source = format!("[{}int{}]", "G[[".repeat(n), ",Asm]]".repeat(n));
            let parsed = parse(&source);
            assert!(parsed.is_valid(), "{:?}", parsed.errors);
            let ty = expression(&parsed.ast);
            assert_eq!(ty.name, format!("{}int{}", "G[".repeat(n), "]".repeat(n)));
            assert_eq!(
                ty.full_name,
                format!("{}int{}", "G[".repeat(n), ",Asm]".repeat(n))
            );
            let debug = format!("{ty:?}");
            assert_eq!(debug.matches("TypeName {").count(), 2 * n + 1);
            let limit = ParseLimits {
                type_depth: Some(n),
                ..Default::default()
            };
            let Err(error) = parse_with_limits(&source, limit) else {
                panic!("expected a host limit")
            };
            assert_eq!(error.resource, ParseResource::TypeDepth);
            assert_eq!(error.span.text(&source), "int");
        })
        .unwrap()
        .join()
        .unwrap();
}
