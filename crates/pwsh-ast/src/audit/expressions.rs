//! Compare source-built trees with dump-ast.ps1. Never fill in missing
//! fields from a reference tree. This projection is test-only.
use crate::{Ast, Node, NodeId, Span, TypeName, parse};
use serde_json::{Value, json};
use std::{fs, path::Path};

const ROOT: &str = concat!(
    env!("CARGO_MANIFEST_DIR"),
    "/../../tests/powershell-oracle/ast/fixtures"
);

pub(super) fn pair(case: &str) -> Option<(Value, Value)> {
    let name = case.strip_prefix("fixture-")?;
    if !name.starts_with("expr-")
        && !name.starts_with("decl-")
        && !name.starts_with("recovery-")
        && !matches!(
            name,
            "incomplete" | "incomplete-array" | "incomplete-subexpression" | "unexpected-attribute"
        )
        && !matches!(name, "incomplete-module" | "incomplete-namespace")
        && !name.starts_with("pipeline-")
        && !name.starts_with("block-")
        && !name.starts_with("flow-")
        && !name.starts_with("interpolation")
        && name != "incomplete-interpolation"
        && !matches!(
            name,
            "comment-only" | "arithmetic" | "precision" | "argument" | "leading-pipe" | "recovery"
        )
    {
        return None;
    }
    let file = Path::new(ROOT).join(format!("{name}.json"));
    Some(compare_source(&file))
}

fn compare_source(file: &Path) -> (Value, Value) {
    let mut fixture: Value = serde_json::from_slice(&fs::read(file).unwrap()).unwrap();
    let source = fixture["source"].as_str().unwrap();
    let result = parse(source);
    let tree = &result.ast;
    assert_eq!(
        tree.tokens()
            .iter()
            .map(|t| t.text(source))
            .collect::<String>(),
        source
    );
    let errors: Vec<_> = result
        .errors
        .iter()
        .map(|e| {
            let mut location = extent(tree, e.span);
            if e.synthetic_eof {
                for key in ["start", "end", "startColumn", "endColumn"] {
                    location[key] = json!(location[key].as_u64().unwrap() + 1);
                }
            }
            json!({
                "id":e.id, "extent":location, "incompleteInput":e.incomplete_input
            })
        })
        .collect();
    let actual = json!({"ast":node(tree,tree.root()),"errors":errors});
    let expected = json!({"ast":fixture["ast"].take(),"errors":fixture["errors"].take()});
    (expected, actual)
}

#[test]
fn configuration_recovery_without_dsc() {
    let dir = Path::new(ROOT).parent().unwrap().join("linux");
    let file = dir.join("decl-configuration.json");
    let fixture: Value = serde_json::from_slice(&fs::read(&file).unwrap()).unwrap();
    assert_eq!(
        fixture["source"],
        fs::read_to_string(dir.join("decl-configuration.ps1")).unwrap()
    );
    let (expected, actual) = compare_source(&file);
    super::coverage::projection::compare("decl-configuration", &expected, &actual).unwrap();
}

fn extent(tree: &Ast, s: Span) -> Value {
    let position = |at| tree.line_index().position(tree.source(), at);
    let offset = |at| tree.source()[..at].encode_utf16().count();
    let (a, b) = (position(s.start), position(s.end));
    json!({"start":offset(s.start),"end":offset(s.end),
        "startLine":a.line, "startColumn":a.column, "endLine":b.line, "endColumn":b.column})
}

fn member_flags(fields: &mut Value, key: &str, flags: crate::MemberAttributes) {
    use crate::MemberAttributes as M;
    let mut names = vec![];
    for (flag, name) in [
        (M::PUBLIC, "Public"),
        (M::PRIVATE, "Private"),
        (M::STATIC, "Static"),
        (M::LITERAL, "Literal"),
        (M::HIDDEN, "Hidden"),
    ] {
        let present = flags.contains(flag);
        if flag != M::LITERAL {
            fields[format!("Is{name}")] = json!(present);
        }
        if present {
            names.push(name);
        }
    }
    fields[key] = json!(names.join(", "));
}

fn node(tree: &Ast, id: NodeId) -> Value {
    let child = |id: &NodeId| node(tree, *id);
    let list = |ids: &Vec<NodeId>| ids.iter().map(child).collect::<Vec<_>>();
    let ty = |t: &TypeName| {
        json!({"name":t.name,"fullName":t.full_name,
        "assemblyName":t.assembly_name,"extent":extent(tree,t.extent)})
    };
    use Node::*;
    let fields = match &tree[id] {
        ScriptBlock {
            using_statements,
            attributes,
            param_block,
            dynamic_param_block,
            begin_block,
            process_block,
            end_block,
            clean_block,
            requirements,
        } => {
            let requirements=requirements.as_ref().map(|r| {
                let modules=r.modules.iter().map(|m|json!({"Name":m.name,"Guid":m.guid,"Version":m.minimum_version,"MaximumVersion":m.maximum_version,"RequiredVersion":m.required_version})).collect::<Vec<_>>();
                json!({"RequiredApplicationId":r.application_id,"RequiredPSVersion":r.ps_version,"RequiredPSEditions":r.ps_editions,"RequiredModules":modules,"RequiredAssemblies":r.assemblies,"IsElevationRequired":r.elevation_required})
            });
            json!({"UsingStatements":list(using_statements),"Attributes":list(attributes),"ParamBlock":param_block.as_ref().map(child),
                "DynamicParamBlock":dynamic_param_block.as_ref().map(child),"BeginBlock":begin_block.as_ref().map(child),
                "ProcessBlock":process_block.as_ref().map(child),"EndBlock":end_block.as_ref().map(child),
                "CleanBlock":clean_block.as_ref().map(child),"ScriptRequirements":requirements})
        }
        NamedBlock {
            traps,
            statements,
            block_kind,
            unnamed,
        } => {
            json!({"Traps":traps.as_ref().map(list),"Statements":list(statements),"BlockKind":if *block_kind==crate::BlockKind::DynamicParam {"Dynamicparam".to_string()}else{format!("{block_kind:?}")},"Unnamed":unnamed})
        }
        StatementBlock { traps, statements } => {
            json!({"Traps":traps.as_ref().map(list),"Statements":list(statements)})
        }
        UsingStatement {
            name,
            module_specification,
            alias,
            using_kind,
        } => json!({
            "Name":name.as_ref().map(child),"ModuleSpecification":module_specification.as_ref().map(child),
            "Alias":alias.as_ref().map(child),"UsingStatementKind":format!("{using_kind:?}")
        }),
        DataStatement {
            variable,
            commands_allowed,
            body,
        } => json!({
            "Variable":variable,"CommandsAllowed":list(commands_allowed),"Body":child(body)
        }),
        BlockStatement { kind, body } => json!({
            "Kind":{"kind":kind.kind,"extent":extent(tree,kind.extent),"flags":"Keyword, StatementDoesntSupportAttributes","nested":null},
            "Body":child(body)
        }),
        TypeDefinition {
            attributes,
            base_types,
            members,
            name,
            type_attributes,
        } => {
            use crate::TypeAttributes as T;
            let kind = match *type_attributes {
                T::CLASS => "Class",
                T::ENUM => "Enum",
                T::INTERFACE => "Interface",
                other => panic!("unsupported type flags {other:?}"),
            };
            json!({"Attributes":list(attributes),"BaseTypes":list(base_types),"Members":list(members),"Name":name,
                "TypeAttributes":kind,"IsClass":type_attributes.contains(T::CLASS),
                "IsEnum":type_attributes.contains(T::ENUM),"IsInterface":type_attributes.contains(T::INTERFACE)})
        }
        PropertyMember {
            attributes,
            property_type,
            initial_value,
            name,
            property_attributes,
        } => {
            let mut fields = json!({"Name":name,"Attributes":list(attributes),
                "PropertyType":property_type.as_ref().map(child),"InitialValue":initial_value.as_ref().map(child)});
            member_flags(&mut fields, "PropertyAttributes", *property_attributes);
            fields
        }
        FunctionMember {
            attributes,
            return_type,
            definition,
            name,
            method_attributes,
            is_constructor,
        } => {
            // PowerShell exposes parameters and body directly as well as
            // visiting their owning FunctionDefinitionAst.
            let FunctionDefinition {
                parameters,
                body,
                name: inner,
                is_filter: false,
                is_workflow: false,
            } = &tree[*definition]
            else {
                panic!("expected method definition")
            };
            assert_eq!(name, inner);
            let mut fields = json!({"Name":name,"Attributes":list(attributes),"IsConstructor":is_constructor,
                "ReturnType":return_type.as_ref().map(child),"Body":child(body),"Parameters":parameters.as_ref().map(list).unwrap_or_default()});
            member_flags(&mut fields, "MethodAttributes", *method_attributes);
            fields
        }
        FunctionDefinition {
            name,
            parameters,
            body,
            is_filter,
            is_workflow,
        } => {
            json!({"Name":name,"Parameters":parameters.as_ref().map(list),"Body":child(body),"IsFilter":is_filter,"IsWorkflow":is_workflow})
        }
        ParamBlock {
            attributes,
            parameters,
        } => json!({"Attributes":list(attributes),"Parameters":list(parameters)}),
        Parameter {
            attributes,
            name,
            default_value,
        } => {
            json!({"Attributes":list(attributes),"Name":child(name),"DefaultValue":default_value.as_ref().map(child)})
        }
        Attribute {
            type_name,
            positional_arguments,
            named_arguments,
        } => {
            json!({"TypeName":ty(type_name),"PositionalArguments":list(positional_arguments),"NamedArguments":list(named_arguments)})
        }
        NamedAttributeArgument {
            argument_name,
            argument,
            expression_omitted,
        } => {
            json!({"ArgumentName":argument_name,"Argument":child(argument),"ExpressionOmitted":expression_omitted})
        }
        ConstantExpression { value } if value.type_name == "System.Boolean" => {
            json!({"Value":value.value=="True"})
        }
        BreakStatement { label } | ContinueStatement { label } => {
            json!({"Label":label.as_ref().map(child)})
        }
        ExitStatement { pipeline } | ReturnStatement { pipeline } => {
            json!({"Pipeline":pipeline.as_ref().map(child)})
        }
        ThrowStatement {
            pipeline,
            is_rethrow,
        } => json!({"Pipeline":pipeline.as_ref().map(child),"IsRethrow":is_rethrow}),
        TryStatement {
            body,
            catch_clauses,
            finally,
        } => {
            json!({"Body":child(body),"CatchClauses":list(catch_clauses),"Finally":finally.as_ref().map(child)})
        }
        TrapStatement { body, trap_type } => {
            json!({"Body":child(body),"TrapType":trap_type.as_ref().map(child)})
        }
        CatchClause {
            body,
            catch_types,
            is_catch_all,
        } => json!({"Body":child(body),"CatchTypes":list(catch_types),"IsCatchAll":is_catch_all}),
        WhileStatement {
            body,
            condition,
            label,
        }
        | DoWhileStatement {
            body,
            condition,
            label,
        }
        | DoUntilStatement {
            body,
            condition,
            label,
        } => json!({"Body":child(body),"Condition":child(condition),"Label":label}),
        ForStatement {
            body,
            initializer,
            condition,
            iterator,
            label,
        } => {
            json!({"Body":child(body),"Condition":condition.as_ref().map(child),"Label":label,"Initializer":initializer.as_ref().map(child),"Iterator":iterator.as_ref().map(child)})
        }
        ForEachStatement {
            body,
            variable,
            condition,
            throttle_limit,
            parallel,
            label,
        } => {
            json!({"Body":child(body),"Condition":child(condition),"Variable":child(variable),"Label":label,"ThrottleLimit":throttle_limit.as_ref().map(child),"Flags":if *parallel{"Parallel"}else{"None"}})
        }
        SwitchStatement {
            condition,
            clauses,
            default,
            label,
            flags,
        } => {
            use crate::SwitchFlags as F;
            let names = [
                (F::FILE, "File"),
                (F::REGEX, "Regex"),
                (F::WILDCARD, "Wildcard"),
                (F::EXACT, "Exact"),
                (F::CASE_SENSITIVE, "CaseSensitive"),
                (F::PARALLEL, "Parallel"),
            ];
            let flags = if flags.is_empty() {
                "None".into()
            } else {
                names
                    .into_iter()
                    .filter_map(|(f, name)| flags.contains(f).then_some(name))
                    .collect::<Vec<_>>()
                    .join(", ")
            };
            json!({"Condition":child(condition),"Clauses":clauses.iter().map(|p|json!({"Item1":child(&p.condition),"Item2":child(&p.body)})).collect::<Vec<_>>(),"Default":default.as_ref().map(child),"Label":label,"Flags":flags})
        }
        Pipeline {
            pipeline_elements,
            background,
        } => json!({"PipelineElements":list(pipeline_elements),"Background":background}),
        PipelineChain {
            lhs_pipeline_chain,
            rhs_pipeline,
            operator,
            background,
        } => json!({"LhsPipelineChain":child(lhs_pipeline_chain),"RhsPipeline":child(rhs_pipeline),
                "Operator":operator.kind,"Background":background}),
        CommandParameter {
            argument,
            parameter_name,
            error_position,
        } => json!({"ParameterName":parameter_name,"Argument":argument.as_ref().map(child),
                "ErrorPosition":extent(tree,*error_position)}),
        FileRedirection {
            location,
            from_stream,
            append,
        } => {
            json!({"FromStream":format!("{from_stream:?}"),"Location":child(location),"Append":append})
        }
        MergingRedirection {
            from_stream,
            to_stream,
        } => json!({"FromStream":format!("{from_stream:?}"),"ToStream":format!("{to_stream:?}")}),
        CommandExpression {
            expression,
            redirections,
        } => json!({"Expression":child(expression),"Redirections":list(redirections)}),
        Command {
            command_elements,
            redirections,
            invocation_operator,
            defining_keyword,
        } => {
            json!({"CommandElements":list(command_elements),"Redirections":list(redirections),"InvocationOperator":format!("{invocation_operator:?}"),"DefiningKeyword":defining_keyword})
        }
        BinaryExpression {
            left,
            right,
            operator,
            error_position,
        }
        | AssignmentStatement {
            left,
            right,
            operator,
            error_position,
        } => {
            assert_eq!(operator.extent, *error_position);
            json!({"Left":child(left),"Right":child(right),"Operator":operator.kind,"ErrorPosition":extent(tree,*error_position)})
        }
        UnaryExpression {
            child: id,
            operator,
        } => json!({"Child":child(id),"TokenKind":operator.kind}),
        TernaryExpression {
            condition,
            if_true,
            if_false,
        } => {
            json!({"Condition":child(condition),"IfTrue":child(if_true),"IfFalse":child(if_false)})
        }
        TypeExpression { type_name } | TypeConstraint { type_name } => {
            json!({"TypeName":ty(type_name)})
        }
        AttributedExpression { attribute, child } => {
            json!({"Attribute":node(tree,*attribute),"Child":node(tree,*child)})
        }
        ConvertExpression {
            child: id,
            type_constraint,
        } => json!({"Child":child(id),"Type":child(type_constraint)}),
        VariableExpression {
            variable_path,
            splatted,
        } => json!({"VariablePath":variable_path,"Splatted":splatted}),
        ExpandableStringExpression {
            value,
            string_constant_type,
            nested_expressions,
            ..
        } => {
            json!({"StringConstantType":format!("{string_constant_type:?}"),"Value":value,"NestedExpressions":list(nested_expressions)})
        }
        StringConstantExpression {
            value,
            string_constant_type,
        } => json!({"StringConstantType":format!("{string_constant_type:?}"),"Value":value}),
        ConstantExpression { value } => {
            json!({"Value":{"type":value.type_name.rsplit('.').next().unwrap(),"value":value.value}})
        }
        ArrayLiteral { elements } => json!({"Elements":list(elements)}),
        MemberExpression {
            expression,
            member,
            is_static,
            null_conditional,
        } => {
            json!({"Expression":child(expression),"Member":child(member),"Static":is_static,"NullConditional":null_conditional})
        }
        BaseCtorInvokeMemberExpression {
            expression,
            member,
            is_static,
            null_conditional,
            arguments,
            generic_type_arguments,
        }
        | InvokeMemberExpression {
            expression,
            member,
            is_static,
            null_conditional,
            arguments,
            generic_type_arguments,
        } => {
            json!({"Expression":child(expression),"Member":child(member),"Static":is_static,"NullConditional":null_conditional,
            "Arguments":arguments.as_ref().map(list),"GenericTypeArguments":generic_type_arguments.as_ref().map(|args|args.iter().map(ty).collect::<Vec<_>>())})
        }
        IndexExpression {
            target,
            index,
            null_conditional,
        } => {
            json!({"Target":child(target),"Index":child(index),"NullConditional":null_conditional})
        }
        ArrayExpression { sub_expression }
        | SubExpression { sub_expression }
        | UsingExpression { sub_expression } => json!({"SubExpression":child(sub_expression)}),
        ParenExpression { pipeline } => json!({"Pipeline":child(pipeline)}),
        ScriptBlockExpression { script_block } => json!({"ScriptBlock":child(script_block)}),
        Hashtable { key_value_pairs } => {
            json!({"KeyValuePairs":key_value_pairs.iter().map(|p|json!({"Item1":child(&p.key),"Item2":child(&p.value)})).collect::<Vec<_>>()})
        }
        IfStatement {
            clauses,
            else_clause,
        } => {
            json!({"Clauses":clauses.iter().map(|p|json!({"Item1":child(&p.condition),"Item2":child(&p.body)})).collect::<Vec<_>>(),"ElseClause":else_clause.as_ref().map(child)})
        }
        ErrorExpression { nested_ast } => json!({"NestedAst":nested_ast.as_ref().map(list)}),
        ErrorStatement {
            kind,
            flags: None,
            bodies,
            conditions,
            nested_ast,
        } => {
            let token = kind.as_ref().map(|t| {
                assert!(matches!(t.kind.as_str(), "AndAnd" | "OrOr"));
                json!({"kind":t.kind,"extent":extent(tree,t.extent),"flags":"ParseModeInvariant","nested":null})
            });
            json!({"Kind":token,"Flags":null,"Bodies":bodies.as_ref().map(list),
                "Conditions":conditions.as_ref().map(list),"NestedAst":nested_ast.as_ref().map(list)})
        }
        other => panic!("unmapped expression node: {other:?}"),
    };
    let span = tree.span(id);
    let location = if span == Span::default()
        && matches!(
            tree[id],
            Node::NamedBlock { unnamed: true, .. }
                | Node::StatementBlock { .. }
                | Node::BaseCtorInvokeMemberExpression { .. }
                | Node::CommandExpression { .. }
                | Node::VariableExpression { .. }
                | Node::StringConstantExpression { .. }
        ) {
        json!({"start":0,"end":0,"startLine":0,"startColumn":0,"endLine":0,"endColumn":0})
    } else {
        extent(tree, span)
    };
    json!({"kind":tree[id].kind().name(),"extent":location,"fields":fields})
}

#[test]
fn expression_fixtures_match_powershell() {
    let mut failures = vec![];
    for path in fs::read_dir(ROOT).unwrap() {
        let path = path.unwrap().path();
        let case = format!("fixture-{}", path.file_stem().unwrap().to_str().unwrap());
        if let Some((reference, actual)) = pair(&case)
            && let Err(message) = super::coverage::projection::compare(&case, &reference, &actual)
        {
            failures.push(message);
        }
    }
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}
