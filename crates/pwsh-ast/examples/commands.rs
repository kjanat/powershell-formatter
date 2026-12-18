//! Run with `cargo run -p pwsh-ast --example commands`.
//! Construct a function by hand, then query it without executing any text.
use pwsh_ast::{
    Ast, BlockKind, BuildError, Builder, InvocationOperator, Nested, Node, Span,
    StringConstantType, Visit,
};

const SOURCE: &str = "function f { Get-Item src | Select-Object Name }";

fn extent(text: &str) -> Span {
    let start = SOURCE.find(text).unwrap();
    Span::new(start, start + text.len())
}

fn function() -> Result<Ast, BuildError> {
    let mut builder = Builder::new(SOURCE);
    let mut pipeline_elements = Vec::new();
    for command in ["Get-Item src", "Select-Object Name"] {
        let mut command_elements = Vec::new();
        for word in command.split_whitespace() {
            command_elements.push(builder.add(
                extent(word),
                Node::StringConstantExpression {
                    value: word.into(),
                    string_constant_type: StringConstantType::BareWord,
                },
            )?);
        }
        pipeline_elements.push(builder.add(
            extent(command),
            Node::Command {
                command_elements,
                redirections: vec![],
                invocation_operator: InvocationOperator::Unknown,
                defining_keyword: None,
            },
        )?);
    }
    let pipeline_span = extent("Get-Item src | Select-Object Name");
    let pipeline = builder.add(
        pipeline_span,
        Node::Pipeline {
            pipeline_elements,
            background: false,
        },
    )?;
    let end = builder.add(
        pipeline_span,
        Node::NamedBlock {
            block_kind: BlockKind::End,
            unnamed: true,
            statements: vec![pipeline],
            traps: None,
        },
    )?;
    let body = builder.add(
        extent("{ Get-Item src | Select-Object Name }"),
        Node::ScriptBlock {
            using_statements: vec![],
            attributes: vec![],
            param_block: None,
            dynamic_param_block: None,
            begin_block: None,
            process_block: None,
            end_block: Some(end),
            clean_block: None,
            requirements: None,
        },
    )?;
    let root = builder.add(
        extent(SOURCE),
        Node::FunctionDefinition {
            name: "f".into(),
            parameters: None,
            body,
            is_filter: false,
            is_workflow: false,
        },
    )?;
    builder.finish(root)
}

fn main() -> Result<(), BuildError> {
    let tree = function()?;
    let mut found = Vec::new();
    let result = tree.visit(tree.root(), Nested::Enter, |id, node| {
        if let Node::Command {
            command_elements, ..
        } = node
        {
            let function = tree
                .ancestors(id)
                .find_map(|ancestor| match &tree[ancestor] {
                    Node::FunctionDefinition { name, .. } => Some(name.as_str()),
                    _ => None,
                })
                .unwrap();
            let arguments = &command_elements[1..];
            for &argument in arguments {
                println!(
                    "{function} → {} → {} ({:?})",
                    tree.text(id),
                    tree.text(argument),
                    tree[argument].kind()
                );
                found.push((function, tree.text(id), tree.text(argument)));
            }
        }
        Visit::Continue
    });
    assert!(result.is_continue());
    assert_eq!(
        found,
        [
            ("f", "Get-Item src", "src"),
            ("f", "Select-Object Name", "Name")
        ]
    );
    Ok(())
}
