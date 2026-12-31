use pwsh_ast::Nested;
use pwsh_ast::Node;
use pwsh_ast::parse;

#[test]
fn empty_script_has_an_implicit_end_block() {
    let result = parse("");
    assert!(result.errors.is_empty());
    let tree = result.ast;
    let Node::ScriptBlock {
        end_block: Some(id),
        ..
    } = tree[tree.root()]
    else {
        panic!()
    };
    assert!(
        matches!(&tree[id],Node::NamedBlock{unnamed:true,statements,traps:None,..} if statements.is_empty())
    );
}

#[test]
fn type_names_keep_their_full_spelling() {
    let source = include_str!("../../../tests/powershell-oracle/ast/inputs/types.ps1");
    let result = parse(source);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let tree = result.ast;
    let id = tree
        .find(tree.root(), Nested::Enter, |n| {
            matches!(n, Node::Parameter { .. })
        })
        .unwrap();
    let Node::Parameter { attributes, .. } = &tree[id] else {
        panic!()
    };
    let Node::TypeConstraint { type_name } = &tree[attributes[0]] else {
        panic!()
    };
    assert_eq!(
        type_name.full_name,
        "System.Collections.Generic.List[int[]]"
    );
    assert_eq!(type_name.extent.text(source), type_name.full_name);
}

#[test]
fn statement_lists_separate_traps_from_output() {
    for source in [
        "$(trap { break }; return 1)",
        "@(trap { break }; return 1)",
        "if ($x) { trap { break }; return 1 }",
        "@{ key = $(trap { break }; return 1) }",
    ] {
        let result = parse(source);
        assert!(result.errors.is_empty(), "{source}: {:?}", result.errors);
        let tree = result.ast;
        let id = tree
            .find(tree.root(), Nested::Enter, |n| {
                matches!(n, Node::StatementBlock { traps: Some(_), .. })
            })
            .unwrap();
        let Node::StatementBlock {
            traps: Some(traps),
            statements,
        } = &tree[id]
        else {
            panic!()
        };
        assert_eq!(traps.len(), 1);
        assert_eq!(statements.len(), 1);
        assert_eq!(tree.text(traps[0]), "trap { break }");
        assert_eq!(tree.text(statements[0]), "return 1");
    }
}

#[test]
fn deep_blocks_use_the_host_grammar_budget() {
    for (prefix, suffix) in [
        ("function f {", "}"),
        ("while ($true) {", "}"),
        ("try {", "} finally {}"),
        ("switch ($x) { default {", "}}"),
    ] {
        let source = prefix.repeat(1000) + &suffix.repeat(1000);
        let result = parse(&source);
        assert!(result.is_valid(), "{prefix} {:?}", result.errors.first());
        let limits = pwsh_ast::ParseLimits {
            grammar_depth: Some(128),
            ..Default::default()
        };
        assert!(
            matches!(pwsh_ast::parse_with_limits(&source, limits), Err(e) if e.resource==pwsh_ast::ParseResource::GrammarDepth && e.limit==128)
        );
    }
}

#[test]
fn incomplete_blocks_keep_the_token_stream() {
    for source in [
        include_str!("../../../tests/powershell-oracle/ast/inputs/block-functions.ps1"),
        include_str!("../../../tests/powershell-oracle/ast/inputs/flow-loops.ps1"),
        include_str!("../../../tests/powershell-oracle/ast/inputs/flow-clauses.ps1"),
    ] {
        for (end, _) in source.char_indices() {
            let input = &source[..end];
            let tree = parse(input).ast;
            assert_eq!(
                tree.tokens()
                    .iter()
                    .map(|t| t.text(input))
                    .collect::<String>(),
                input
            );
        }
    }
}

#[test]
fn requirements_only_come_from_comments_including_at_eof() {
    let source = "'#requires -Modules Fake'\n#requires -Modules Real";
    let result = parse(source);
    assert!(result.errors.is_empty());
    let tree = result.ast;
    let Node::ScriptBlock {
        requirements: Some(req),
        ..
    } = &tree[tree.root()]
    else {
        panic!()
    };
    assert_eq!(req.modules.len(), 1);
    assert_eq!(req.modules[0].name, "Real");
}

#[test]
fn duplicate_names_use_ordinal_case_without_expansion() {
    for source in [
        "[A(ß=1,ss=2)]param()",
        "[A(ı=1,I=2,ſ=3,S=4)]param()",
        "param($ß,$ẞ)",
        "@{'ß'=1;'ẞ'=2}",
    ] {
        let errors = parse(source).errors;
        assert!(errors.is_empty(), "{source}: {errors:?}");
    }
    for (source, id, duplicate) in [
        ("[A(é=1,É=2)]param()", "DuplicateNamedArgument", "É=2"),
        ("[A(ᾀ=1,ᾈ=2)]param()", "DuplicateNamedArgument", "ᾈ=2"),
        ("param($σ,$ς)", "DuplicateFormalParameter", "$ς"),
        ("@{'σ'=1;'ς'=2}", "DuplicateKeyInHashLiteral", "'ς'"),
    ] {
        let errors = parse(source).errors;
        assert_eq!(errors.len(), 1, "{source}: {errors:?}");
        assert_eq!((errors[0].id, errors[0].span.text(source)), (id, duplicate));
    }
}

#[test]
fn nested_attribute_arguments_share_declaration_lookahead() {
    std::thread::Builder::new()
        .stack_size(1 << 20)
        .spawn(|| {
            let n = 8192;
            for body in ["1", "[CmdletBinding()]param() 1", "[Flags()]enum E { X }"] {
                let source = "[A({".repeat(n) + body + &"})]$x".repeat(n);
                let result = parse(&source);
                assert!(result.is_valid(), "{body} {:?}", result.errors.first());
            }
        })
        .unwrap()
        .join()
        .unwrap();
}

#[test]
fn conditional_index_does_not_close_a_declaration_attribute() {
    for source in ["[A({${x}?[0]})]param()", "[A({${x}?[0]})]class C {}"] {
        let result = parse(source);
        assert!(result.is_valid(), "{source} {:?}", result.errors);
    }
}
