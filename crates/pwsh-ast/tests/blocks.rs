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
fn deep_blocks_stop_at_the_grammar_limit() {
    for prefix in [
        "function f {",
        "while ($true) {",
        "try {",
        "switch ($x) { default {",
    ] {
        let source = prefix.repeat(1000) + &"}".repeat(2000);
        let result = parse(&source);
        assert!(result.errors.iter().any(|e| e.id == "ScriptTooComplicated"));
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
