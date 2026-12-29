//! The registered forms correspond to the public-API constructions in
//! tests/powershell-oracle/audit-traversal.ps1, independent of a DSC host.
use pwsh_ast::ConfigurationType;
use pwsh_ast::Nested;
use pwsh_ast::Node;
use pwsh_ast::ParseContext;
use pwsh_ast::parse;
use pwsh_ast::parse_with_context;

#[test]
fn keyword_metadata_is_local_to_one_parse() {
    let source = "configuration Example { Node localhost { Sample -Name 'value' } }";
    for kind in [ConfigurationType::Resource, ConfigurationType::Meta] {
        let result = parse_with_context(
            source,
            ParseContext {
                configuration: Some(kind),
                dynamic_keywords: &["node", "Sample"],
            },
        );
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        let tree = result.ast;
        let config = tree
            .find(tree.root(), Nested::Enter, |n| {
                matches!(n, Node::ConfigurationDefinition { .. })
            })
            .unwrap();
        let Node::ConfigurationDefinition {
            configuration_type,
            instance_name,
            body,
        } = tree[config]
        else {
            panic!()
        };
        assert_eq!(configuration_type, kind);
        assert_eq!(tree.text(instance_name), "Example");
        assert_eq!(tree.text(config), source);
        assert!(matches!(tree[body], Node::ScriptBlockExpression { .. }));
        let outer = tree
            .find(body, Nested::Enter, |n| {
                matches!(n, Node::DynamicKeywordStatement { .. })
            })
            .unwrap();
        let Node::DynamicKeywordStatement { command_elements } = &tree[outer] else {
            panic!()
        };
        assert_eq!(tree.text(command_elements[0]), "Node");
        assert_eq!(tree.text(command_elements[1]), "localhost");
        let inner = tree
            .find(command_elements[2], Nested::Enter, |n| {
                matches!(n, Node::DynamicKeywordStatement { .. })
            })
            .unwrap();
        assert_eq!(tree.text(inner), "Sample -Name 'value'");
        assert_eq!(tree.children(inner).len(), 3);
        assert!(matches!(
            tree[tree.children(inner)[1]],
            Node::CommandParameter { .. }
        ));
    }
    let plain = parse("Node localhost {}").ast;
    assert!(
        plain
            .find(plain.root(), Nested::Enter, |n| matches!(
                n,
                Node::Command { .. }
            ))
            .is_some()
    );
    assert_eq!(parse(source).errors[0].id, "ParserError");
}

#[test]
fn malformed_contextual_declarations_keep_all_source_bytes() {
    for source in [
        include_str!("../../../tests/powershell-oracle/ast/inputs/decl-workflow.ps1"),
        include_str!("../../../tests/powershell-oracle/ast/linux/decl-configuration.ps1"),
        include_str!("../../../tests/powershell-oracle/ast/inputs/decl-class.ps1"),
        include_str!("../../../tests/powershell-oracle/ast/inputs/decl-using-errors.ps1"),
        include_str!("../../../tests/powershell-oracle/ast/inputs/decl-data.ps1"),
    ] {
        for (end, _) in source.char_indices() {
            let source = &source[..end];
            for context in [
                ParseContext::default(),
                ParseContext {
                    configuration: Some(ConfigurationType::Resource),
                    dynamic_keywords: &["Node"],
                },
            ] {
                let ast = parse_with_context(source, context).ast;
                assert_eq!(
                    ast.tokens()
                        .iter()
                        .map(|t| t.text(source))
                        .collect::<String>(),
                    source
                );
            }
        }
    }
}

#[test]
fn decoded_interpolation_inherits_context() {
    let result = parse_with_context(
        r#""$(Sample ""quoted"")""#,
        ParseContext {
            configuration: None,
            dynamic_keywords: &["Sample"],
        },
    );
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let tree = result.ast;
    let keyword = tree
        .find(tree.root(), Nested::Enter, |n| {
            matches!(n, Node::DynamicKeywordStatement { .. })
        })
        .unwrap();
    assert_eq!(tree.text(keyword), r#"Sample ""quoted"""#);
}

#[test]
fn decoded_interpolation_preserves_workflow_scope() {
    let result = parse(r#"workflow Build { "$(parallel { Write-Output ""quoted"" })" }"#);
    assert_eq!(
        result.errors.iter().map(|e| e.id).collect::<Vec<_>>(),
        ["WorkflowNotSupportedInPowerShellCore"]
    );
    let tree = result.ast;
    let block = tree
        .find(tree.root(), Nested::Enter, |node| {
            matches!(node, Node::BlockStatement { .. })
        })
        .unwrap();
    assert_eq!(tree.text(block), r#"parallel { Write-Output ""quoted"" }"#);
}
