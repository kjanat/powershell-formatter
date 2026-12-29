use pwsh_ast::Node;
use pwsh_ast::UsingKind;
use pwsh_ast::parse;

#[test]
fn unresolved_imports_are_syntax_not_host_requests() {
    let text = "using assembly './absent.dll'\nusing module ./absent.psm1\nusing module @{ ModuleName = 'Absent'; ModuleVersion = '7.0' }\nGet-Example";
    let result = parse(text);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let tree = result.ast;
    let Node::ScriptBlock {
        using_statements,
        end_block: Some(end),
        ..
    } = &tree[tree.root()]
    else {
        panic!()
    };
    assert_eq!(using_statements.len(), 3);
    for (id, kind, expected) in [
        (using_statements[0], UsingKind::Assembly, "./absent.dll"),
        (using_statements[1], UsingKind::Module, "./absent.psm1"),
    ] {
        let Node::UsingStatement {
            using_kind,
            name: Some(name),
            module_specification: None,
            alias: None,
        } = tree[id]
        else {
            panic!()
        };
        assert_eq!(using_kind, kind);
        assert!(
            matches!(&tree[name], Node::StringConstantExpression { value, .. } if value == expected)
        );
    }
    let Node::UsingStatement {
        using_kind: UsingKind::Module,
        name: None,
        module_specification: Some(spec),
        alias: None,
    } = tree[using_statements[2]]
    else {
        panic!()
    };
    assert!(
        matches!(&tree[spec], Node::Hashtable { key_value_pairs } if key_value_pairs.len() == 2)
    );
    assert_eq!(tree.text(*end), "Get-Example");
}

#[test]
fn trailing_comma_rejects_the_import_and_keeps_the_next_statement() {
    let result = parse("using namespace System,; Get-Next");
    assert_eq!(
        result.errors.iter().map(|e| e.id).collect::<Vec<_>>(),
        ["MissingExpression", "InvalidValueForUsingItemName"]
    );
    assert!(!result.errors[0].incomplete_input);
    let tree = result.ast;
    let Node::ScriptBlock {
        using_statements,
        end_block: Some(end),
        ..
    } = &tree[tree.root()]
    else {
        panic!()
    };
    assert!(using_statements.is_empty());
    assert_eq!(tree.text(*end), "Get-Next");
}
