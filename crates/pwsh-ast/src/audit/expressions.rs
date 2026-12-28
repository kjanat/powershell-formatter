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
        && !name.starts_with("pipeline-")
        && !matches!(
            name,
            "arithmetic" | "precision" | "argument" | "leading-pipe" | "recovery"
        )
    {
        return None;
    }
    let file = Path::new(ROOT).join(format!("{name}.json"));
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
            json!({
                "id":e.id, "extent":extent(tree,e.span), "incompleteInput":e.incomplete_input
            })
        })
        .collect();
    let actual = json!({"ast":node(tree,tree.root()),"errors":errors});
    let expected = json!({"ast":fixture["ast"].take(),"errors":fixture["errors"].take()});
    Some((expected, actual))
}

fn extent(tree: &Ast, s: Span) -> Value {
    let position = |at| tree.line_index().position(tree.source(), at);
    let offset = |at| tree.source()[..at].encode_utf16().count();
    let (a, b) = (position(s.start), position(s.end));
    json!({"start":offset(s.start),"end":offset(s.end),
        "startLine":a.line, "startColumn":a.column, "endLine":b.line, "endColumn":b.column})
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
            assert!(requirements.is_none());
            json!({"UsingStatements":list(using_statements),"Attributes":list(attributes),"ParamBlock":param_block.as_ref().map(child),
                "DynamicParamBlock":dynamic_param_block.as_ref().map(child),"BeginBlock":begin_block.as_ref().map(child),
                "ProcessBlock":process_block.as_ref().map(child),"EndBlock":end_block.as_ref().map(child),
                "CleanBlock":clean_block.as_ref().map(child),"ScriptRequirements":null})
        }
        NamedBlock {
            traps,
            statements,
            block_kind,
            unnamed,
        } => {
            json!({"Traps":traps.as_ref().map(list),"Statements":list(statements),"BlockKind":format!("{block_kind:?}"),"Unnamed":unnamed})
        }
        StatementBlock { traps, statements } => {
            json!({"Traps":traps.as_ref().map(list),"Statements":list(statements)})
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
        ConvertExpression {
            child: id,
            type_constraint,
        } => json!({"Child":child(id),"Type":child(type_constraint)}),
        VariableExpression {
            variable_path,
            splatted,
        } => json!({"VariablePath":variable_path,"Splatted":splatted}),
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
        InvokeMemberExpression {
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
    json!({"kind":tree[id].kind().name(),"extent":extent(tree,tree.span(id)),"fields":fields})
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
