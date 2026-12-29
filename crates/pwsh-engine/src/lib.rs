//! Native execution of object assignments, dictionary access and positional
//! function calls. Commands resolve only to functions defined by the script.
use pwsh_ast::Ast;
use pwsh_ast::InvocationOperator;
use pwsh_ast::Node;
use pwsh_ast::NodeId;
use pwsh_ast::Span;
use pwsh_ast::parse;
use pwsh_runtime::Frame;
use pwsh_runtime::Object;
use pwsh_runtime::Order;
use pwsh_runtime::Retained;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::collections::HashMap;
use std::ops::ControlFlow;

#[derive(Debug)]
pub enum Error {
    Parse(Span),
    Unsupported(Span),
    ExpectedDictionary(Span),
    Throw { span: Span, value: Retained },
    CallDepth(Span),
}

struct Scope<'a> {
    remaining: &'a [NodeId],
    variables: HashMap<String, Value>,
    functions: HashMap<String, NodeId>,
}

fn block(ast: &Ast, id: NodeId) -> Result<Scope<'_>, Error> {
    let Node::ScriptBlock {
        using_statements,
        attributes,
        dynamic_param_block: None,
        begin_block: None,
        process_block: None,
        end_block,
        clean_block: None,
        requirements: None,
        ..
    } = &ast[id]
    else {
        return Err(Error::Unsupported(ast.span(id)));
    };
    if !using_statements.is_empty() || !attributes.is_empty() {
        return Err(Error::Unsupported(ast.span(id)));
    }
    let remaining = match end_block {
        None => &[][..],
        Some(end) => match &ast[*end] {
            Node::NamedBlock {
                statements,
                unnamed: true,
                traps: None,
                ..
            } => statements,
            _ => return Err(Error::Unsupported(ast.span(*end))),
        },
    };
    Ok(Scope {
        remaining,
        variables: HashMap::new(),
        functions: HashMap::new(),
    })
}

fn name(ast: &Ast, id: NodeId) -> Result<&str, Error> {
    match &ast[id] {
        Node::StringConstantExpression { value, .. } => Ok(value),
        _ => Err(Error::Unsupported(ast.span(id))),
    }
}

fn variable(ast: &Ast, id: NodeId) -> Result<String, Error> {
    match &ast[id] {
        Node::VariableExpression {
            variable_path,
            splatted: false,
        } if !variable_path.contains(':') => Ok(variable_path.to_ascii_lowercase()),
        _ => Err(Error::Unsupported(ast.span(id))),
    }
}

fn single(ast: &Ast, id: NodeId) -> Result<NodeId, Error> {
    match &ast[id] {
        Node::Pipeline {
            pipeline_elements,
            background: false,
        } if pipeline_elements.len() == 1 => Ok(pipeline_elements[0]),
        Node::Pipeline { .. } => Err(Error::Unsupported(ast.span(id))),
        _ => Ok(id),
    }
}

// Member chains use an explicit stack, independent of the host stack size.
fn read(
    ast: &Ast,
    scopes: &[Scope<'_>],
    frame: &mut Frame<'_>,
    mut id: NodeId,
) -> Result<Value, Error> {
    let mut keys = Vec::new();
    let mut value = loop {
        match &ast[id] {
            Node::CommandExpression {
                expression,
                redirections,
            } if redirections.is_empty() => id = *expression,
            Node::MemberExpression {
                expression,
                member,
                is_static: false,
                null_conditional: false,
            } => {
                keys.push((*member, name(ast, *member)?));
                id = *expression;
            }
            Node::VariableExpression { .. } => {
                let key = variable(ast, id)?;
                break match key.as_str() {
                    "null" => Value::Null,
                    "true" => Value::Boolean(true),
                    "false" => Value::Boolean(false),
                    _ => scopes
                        .iter()
                        .rev()
                        .find_map(|s| s.variables.get(&key))
                        .cloned()
                        .unwrap_or(Value::Null),
                };
            }
            Node::Hashtable { key_value_pairs } if key_value_pairs.is_empty() => {
                break Value::Object(frame.dictionary(Order::Unordered));
            }
            Node::ConstantExpression { value } if value.type_name == "System.Int32" => {
                break Value::Int32(
                    value
                        .value
                        .parse()
                        .map_err(|_| Error::Unsupported(ast.span(id)))?,
                );
            }
            Node::StringConstantExpression { value, .. } => {
                break Value::String(value.as_str().into());
            }
            _ => return Err(Error::Unsupported(ast.span(id))),
        }
    };
    for (member, key) in keys.into_iter().rev() {
        if value == Value::Null {
            return Ok(Value::Null);
        }
        let Value::Object(h) = value else {
            return Err(Error::ExpectedDictionary(ast.span(member)));
        };
        let Ok(Object::Dictionary(map)) = frame.inspect(h) else {
            return Err(Error::ExpectedDictionary(ast.span(member)));
        };
        value = map.get(key).cloned().unwrap_or(Value::Null);
    }
    Ok(value)
}

fn assign(
    ast: &Ast,
    scopes: &mut [Scope<'_>],
    frame: &mut Frame<'_>,
    mut id: NodeId,
) -> Result<(), Error> {
    let mut targets = Vec::new();
    while let Node::AssignmentStatement {
        left,
        right,
        operator,
        ..
    } = &ast[id]
    {
        if operator.kind != "Equals" {
            return Err(Error::Unsupported(operator.extent));
        }
        targets.push(*left);
        id = *right;
    }
    let value = read(ast, scopes, frame, id)?;
    for target in targets.into_iter().rev() {
        match &ast[target] {
            Node::MemberExpression {
                expression,
                member,
                is_static: false,
                null_conditional: false,
            } => {
                let Value::Object(h) = read(ast, scopes, frame, *expression)? else {
                    return Err(Error::ExpectedDictionary(ast.span(target)));
                };
                frame
                    .set(h, name(ast, *member)?, value.clone())
                    .map_err(|_| Error::ExpectedDictionary(ast.span(target)))?;
            }
            _ => {
                let key = variable(ast, target)?;
                match key.as_str() {
                    "null" => continue,
                    "true" | "false" => return Err(Error::Unsupported(ast.span(target))),
                    _ => {
                        scopes
                            .last_mut()
                            .unwrap()
                            .variables
                            .insert(key, value.clone());
                    }
                }
            }
        }
    }
    Ok(())
}

fn call<'a>(
    ast: &'a Ast,
    scopes: &[Scope<'a>],
    frame: &mut Frame<'_>,
    id: NodeId,
    elements: &[NodeId],
) -> Result<Scope<'a>, Error> {
    if scopes.len() >= 256 {
        return Err(Error::CallDepth(ast.span(id)));
    }
    let (command, args) = elements
        .split_first()
        .ok_or(Error::Unsupported(ast.span(id)))?;
    let key = name(ast, *command)?.to_ascii_lowercase();
    let def = scopes
        .iter()
        .rev()
        .find_map(|s| s.functions.get(&key))
        .ok_or(Error::Unsupported(ast.span(*command)))?;
    let Node::FunctionDefinition {
        parameters, body, ..
    } = &ast[*def]
    else {
        unreachable!()
    };
    let mut child = block(ast, *body)?;
    let params = match &ast[*body] {
        Node::ScriptBlock {
            param_block: Some(p),
            ..
        } if parameters.is_none() => match &ast[*p] {
            Node::ParamBlock {
                attributes,
                parameters,
            } if attributes.is_empty() => parameters.as_slice(),
            _ => return Err(Error::Unsupported(ast.span(*p))),
        },
        _ => parameters.as_deref().unwrap_or_default(),
    };
    if args.len() != params.len() {
        return Err(Error::Unsupported(ast.span(id)));
    }
    for (&param, &arg) in params.iter().zip(args) {
        let Node::Parameter {
            name,
            attributes,
            default_value: None,
        } = &ast[param]
        else {
            return Err(Error::Unsupported(ast.span(param)));
        };
        if !attributes.is_empty() {
            return Err(Error::Unsupported(ast.span(param)));
        }
        child
            .variables
            .insert(variable(ast, *name)?, read(ast, scopes, frame, arg)?);
    }
    Ok(child)
}

/// Parse before opening a frame. Each delivered object is rooted until the
/// consumer releases it. Breaking the sink cancels all outstanding calls.
pub fn run(
    session: &mut Session,
    source: &str,
    mut emit: impl FnMut(Retained) -> ControlFlow<()>,
) -> Result<ControlFlow<()>, Error> {
    let parsed = parse(source);
    if let Some(error) = parsed.errors.first() {
        return Err(Error::Parse(error.span));
    }
    let ast = &parsed.ast;
    if matches!(
        ast[ast.root()],
        Node::ScriptBlock {
            param_block: Some(_),
            ..
        }
    ) {
        return Err(Error::Unsupported(ast.span(ast.root())));
    }
    let mut scopes = vec![block(ast, ast.root())?];
    let mut frame = session.frame();
    let mut threshold = 64;
    let mut roots = Vec::new();
    while !scopes.is_empty() {
        // Only collect between statements. At this point all temporary
        // operands have been consumed and suspended callers still own locals.
        if frame.live_objects() >= threshold {
            roots.extend(
                scopes
                    .iter()
                    .flat_map(|s| s.variables.values())
                    .filter(|v| matches!(v, Value::Object(_)))
                    .cloned(),
            );
            frame
                .collect(&roots)
                .expect("all scopes belong to this frame");
            roots.clear();
            threshold = frame.live_objects().saturating_mul(2).max(64);
        }
        let scope = scopes.last_mut().unwrap();
        let Some((&statement, rest)) = scope.remaining.split_first() else {
            scopes.pop();
            continue;
        };
        scope.remaining = rest;
        let id = single(ast, statement)?;
        match &ast[id] {
            Node::FunctionDefinition {
                name,
                is_filter: false,
                is_workflow: false,
                ..
            } => {
                scope.functions.insert(name.to_ascii_lowercase(), id);
            }
            Node::AssignmentStatement { .. } => assign(ast, &mut scopes, &mut frame, id)?,
            Node::Command {
                command_elements,
                redirections,
                invocation_operator: InvocationOperator::Unknown,
                defining_keyword: None,
            } if redirections.is_empty() => {
                let child = call(ast, &scopes, &mut frame, id, command_elements)?;
                scopes.push(child);
            }
            Node::ThrowStatement {
                pipeline: Some(p), ..
            } => {
                let value = read(ast, &scopes, &mut frame, single(ast, *p)?)?;
                return Err(Error::Throw {
                    span: ast.span(id),
                    value: frame.retain(value).expect("values originate in this frame"),
                });
            }
            _ => {
                let expression = match &ast[id] {
                    Node::ReturnStatement { pipeline } => {
                        scope.remaining = &[];
                        let Some(p) = pipeline else { continue };
                        single(ast, *p)?
                    }
                    _ => id,
                };
                let value = read(ast, &scopes, &mut frame, expression)?;
                let record = frame.retain(value).expect("values originate in this frame");
                if emit(record).is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            }
        }
    }
    Ok(ControlFlow::Continue(()))
}
