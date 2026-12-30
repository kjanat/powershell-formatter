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

#[test]
fn requirement_versions_are_normalized_and_module_order_is_preserved() {
    let source = "#requires -Version 07 -Version:7.0\n#requires -Modules A,@{ModuleName='B';ModuleVersion='1.0'},C";
    let result = parse(source);
    assert!(result.errors.is_empty(), "{:?}", result.errors);
    let Node::ScriptBlock {
        requirements: Some(req),
        ..
    } = &result.ast[result.ast.root()]
    else {
        panic!()
    };
    assert_eq!(req.ps_version.as_deref(), Some("7.0"));
    assert_eq!(
        req.modules
            .iter()
            .map(|m| m.name.as_str())
            .collect::<Vec<_>>(),
        ["A", "B", "C"]
    );
}

#[test]
fn elevation_switch_leaves_parameters_and_terminators_for_the_binder() {
    for (separator, version) in [("; ", None), (" ", Some("7.0"))] {
        let source = format!("#requires -RunAsAdministrator{separator}-Version 7");
        let result = parse(&source);
        assert!(result.errors.is_empty(), "{:?}", result.errors);
        let Node::ScriptBlock {
            requirements: Some(req),
            ..
        } = &result.ast[result.ast.root()]
        else {
            panic!()
        };
        assert!(req.elevation_required);
        assert_eq!(req.ps_version.as_deref(), version);
    }
}

#[test]
fn invalid_requirements_report_source_byte_spans() {
    for version in ["abc", "-1", "7.", "7.0.0.0.1", "2147483648", "1,2"] {
        let source = format!("# 🌎\n#requires -Version {version}\n1");
        let result = parse(&source);
        assert!(!result.is_valid(), "{source}");
        let [error] = result.errors.as_slice() else {
            panic!("{:?}", result.errors)
        };
        assert_eq!(error.id, "RequiresVersionInvalid");
        assert_eq!(error.span.text(&source), version);
        assert!(!error.incomplete_input);
    }
}

#[test]
fn invalid_snapin_arguments_still_scope_the_version_to_the_snapin() {
    for (args, expected) in [
        ("-PSSnapin $x -Version 7", "RequiresArgumentMustBeConstant"),
        ("-Version 7 -PSSnapin $x", "RequiresArgumentMustBeConstant"),
        (
            "-PSSnapin $x -PSSnapin A -Version 7",
            "RequiresArgumentMustBeConstant",
        ),
        ("-Version 7 -PSSnapin", "ParameterRequiresArgument"),
        (
            "-PSSnapin 1 -PSSnapin A -Version 7",
            "RequiresInvalidStringArgument",
        ),
        (
            "-PSSnapin A -PSSnapin B -Version 7",
            "ParameterAlreadyBound",
        ),
    ] {
        let result = parse(&format!("#requires {args}"));
        assert_eq!(
            result.errors.iter().map(|e| e.id).collect::<Vec<_>>(),
            [expected],
            "{args}"
        );
        let Node::ScriptBlock {
            requirements: Some(req),
            ..
        } = &result.ast[result.ast.root()]
        else {
            panic!()
        };
        assert_eq!(req.ps_version, None, "{args}");
    }
}

fn module_requirement(fields: &str) -> Option<pwsh_ast::ModuleSpecification> {
    let source = format!("#requires -Modules @{{ModuleName='X';{fields}}}");
    let result = parse(&source);
    let Node::ScriptBlock {
        requirements: Some(req),
        ..
    } = &result.ast[result.ast.root()]
    else {
        panic!()
    };
    if result.errors.is_empty() {
        assert_eq!(req.modules.len(), 1, "{fields}");
        assert_eq!(req.modules[0].name, "X");
        Some(req.modules[0].clone())
    } else {
        assert_eq!(
            result.errors.iter().map(|e| e.id).collect::<Vec<_>>(),
            ["RequiresModuleInvalid"],
            "{fields}"
        );
        assert!(req.modules.is_empty());
        None
    }
}

#[test]
fn module_maximum_version_preserves_wildcard_spelling() {
    for value in ["*", "1.*", "1*", "1.2.3.*", "2.3"] {
        let module = module_requirement(&format!("MaximumVersion='{value}'")).unwrap();
        assert_eq!(module.maximum_version.as_deref(), Some(value));
    }
    for value in ["1", "1.*.2", "1.2.3.4.*", "1.**", "2.3*"] {
        assert!(
            module_requirement(&format!("MaximumVersion='{value}'")).is_none(),
            "{value}"
        );
    }
}

#[test]
fn module_guids_normalize_all_five_clr_formats() {
    let canonical = "00000000-0000-0000-0000-000000000001";
    let guid = |s: &str| {
        module_requirement(&format!("ModuleVersion='1.0';GUID='{s}'")).and_then(|m| m.guid)
    };
    for value in [
        canonical,
        "00000000000000000000000000000001",
        "{00000000-0000-0000-0000-000000000001}",
        "(00000000-0000-0000-0000-000000000001)",
        "{0x00000000,0x0000,0x0000,{0x00,0x00,0x00,0x00,0x00,0x00,0x00,0x01}}",
    ] {
        assert_eq!(guid(value).as_deref(), Some(canonical), "{value}");
    }
    assert_eq!(
        guid("{ 0x1234 ,0XabCD,0xF ,{0x1,0x2,0x3,0x4,0x5,0x6,0x7,0x8}}").as_deref(),
        Some("00001234-abcd-000f-0102-030405060708")
    );
    for value in [
        "{00000000000000000000000000000001}",
        "{0x1,0x2,0x3,{0x4}}",
        "{0x1,0x2,0x3,{0x100,0x2,0x3,0x4,0x5,0x6,0x7,0x8}}",
        "{0x1,0x2,0x3,{0x1,0x2,0x3,0x4,0x5,0x6,0x7,0x8,0x9}}",
    ] {
        assert_eq!(guid(value), None, "{value}");
    }
}

#[test]
fn numeric_module_names_use_the_original_constant_type() {
    // Parser.ParseInput in PowerShell 7.7.1, without loading modules.
    for (literal, name) in [
        ("9007199254740992", "9007199254740992"),
        ("9007199254740993", "9007199254740993"),
        ("-9007199254740993", "-9007199254740993"),
        ("0x20000000000001", "9007199254740993"),
        ("18446744073709551615UL", "18446744073709551615"),
        ("2kb", "2048"),
        ("123.400d", "123.400"),
        ("1.23456789012345679", "1.23456789012346"),
        ("1e15", "1E+15"),
        ("1e-5", "1E-05"),
        ("'0x20000000000001'", "0x20000000000001"),
    ] {
        for arg in [
            format!("@{{ModuleName={literal};ModuleVersion='1.0'}}"),
            literal.to_owned(),
        ] {
            let result = parse(&format!("#requires -Modules {arg}"));
            assert!(result.errors.is_empty(), "{arg} {:?}", result.errors);
            let Node::ScriptBlock {
                requirements: Some(req),
                ..
            } = &result.ast[result.ast.root()]
            else {
                panic!("{arg}")
            };
            assert_eq!(req.modules.len(), 1, "{arg}");
            assert_eq!(req.modules[0].name, name, "{arg}");
        }
    }
}

#[test]
fn big_integer_names_require_a_module_specification() {
    let literal = "123456789012345678901234567890n";
    let bare = parse(&format!("#requires -Modules {literal}"));
    assert_eq!(
        bare.errors.iter().map(|e| e.id).collect::<Vec<_>>(),
        ["RequiresModuleInvalid"]
    );
    let table = parse(&format!(
        "#requires -Modules @{{ModuleName={literal};ModuleVersion='1.0'}}"
    ));
    assert!(table.errors.is_empty(), "{:?}", table.errors);
    let Node::ScriptBlock {
        requirements: Some(req),
        ..
    } = &table.ast[table.ast.root()]
    else {
        panic!()
    };
    assert_eq!(req.modules[0].name, "123456789012345678901234567890");
}
