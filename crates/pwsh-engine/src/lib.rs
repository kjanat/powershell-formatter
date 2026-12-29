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
use pwsh_runtime::ordinal_uppercase;
use std::collections::HashMap;
use std::ops::ControlFlow;

#[derive(Debug)]
pub enum Error {
    Parse(Span),
    VariableNotWritable(BindingError),
    Unsupported(Span),
    ExpectedDictionary(Span),
    PropertyNotFound(BindingError),
    PropertyAssignmentException(BindingError),
    ReadOnlyProperty(BindingError),
    Throw { span: Span, value: Retained },
    CallDepth(Span),
}

#[derive(Debug)]
pub struct BindingError {
    pub span: Span,
    pub name: String,
}

impl Error {
    /// PowerShell error ID and English message for a nonterminating record.
    pub fn stream_record(&self) -> Option<(&'static str, String)> {
        let (id, binding) = match self {
            Self::VariableNotWritable(binding) => {
                return Some((
                    "VariableNotWritable",
                    format!(
                        "Cannot overwrite variable {} because it is read-only or constant.",
                        binding.name
                    ),
                ));
            }
            Self::ReadOnlyProperty(binding) => {
                return Some((
                    "PropertyAssignmentException",
                    format!("'{}' is a ReadOnly property.", binding.name),
                ));
            }
            Self::PropertyNotFound(binding) => ("PropertyNotFound", binding),
            Self::PropertyAssignmentException(binding) => ("PropertyAssignmentException", binding),
            _ => return None,
        };
        Some((
            id,
            format!(
                "The property '{}' cannot be found on this object. Verify that the property exists and can be set.",
                binding.name
            ),
        ))
    }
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

fn identifier(text: &str) -> String {
    text.chars().map(ordinal_uppercase).collect()
}

fn writable(ast: &Ast, id: NodeId, parameter: bool) -> Result<String, Error> {
    let path = variable(ast, id)?;
    let key = identifier(path);
    if matches!(key.as_str(), "TRUE" | "FALSE") || (parameter && key == "NULL") {
        return Err(Error::VariableNotWritable(BindingError {
            span: ast.span(id),
            // Binding reports the declared name, assignment the constant's name.
            name: if parameter {
                path.to_owned()
            } else {
                path.to_ascii_lowercase()
            },
        }));
    }
    Ok(key)
}

fn variable(ast: &Ast, id: NodeId) -> Result<&str, Error> {
    match &ast[id] {
        Node::VariableExpression {
            variable_path,
            splatted: false,
        } if !variable_path.contains(':') => Ok(variable_path),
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

// PowerShell 7.7.1 exposes these method groups on the scalar types
// produced by read(). Querying a method differs from invoking it.
fn scalar_method(value: &Value, name: &str) -> bool {
    if !matches!(
        value,
        Value::Boolean(_) | Value::Int32(_) | Value::String(_)
    ) {
        return false;
    }
    match name {
        "COMPARETO" | "EQUALS" | "GETHASHCODE" | "TOSTRING" | "GETTYPECODE" | "GETTYPE"
        | "TOBOOLEAN" | "TOCHAR" | "TOSBYTE" | "TOBYTE" | "TOINT16" | "TOUINT16" | "TOINT32"
        | "TOUINT32" | "TOINT64" | "TOUINT64" | "TOSINGLE" | "TODOUBLE" | "TODECIMAL"
        | "TODATETIME" | "TOTYPE" => true,
        "TRYFORMAT" => !matches!(value, Value::String(_)),
        "GETBYTECOUNT"
        | "GETSHORTESTBITLENGTH"
        | "TRYWRITEBIGENDIAN"
        | "TRYWRITELITTLEENDIAN"
        | "WRITEBIGENDIAN"
        | "WRITELITTLEENDIAN" => matches!(value, Value::Int32(_)),
        "ENDSWITH"
        | "STARTSWITH"
        | "CLONE"
        | "COPYTO"
        | "TRYCOPYTO"
        | "TOCHARARRAY"
        | "GETPINNABLEREFERENCE"
        | "GETENUMERATOR"
        | "ENUMERATERUNES"
        | "ISNORMALIZED"
        | "NORMALIZE"
        | "GET_CHARS"
        | "GET_LENGTH"
        | "INSERT"
        | "PADLEFT"
        | "PADRIGHT"
        | "REMOVE"
        | "REPLACE"
        | "REPLACELINEENDINGS"
        | "SPLIT"
        | "SUBSTRING"
        | "TOLOWER"
        | "TOLOWERINVARIANT"
        | "TOUPPER"
        | "TOUPPERINVARIANT"
        | "TOUPPERORDINAL"
        | "TOLOWERORDINAL"
        | "TRIM"
        | "TRIMSTART"
        | "TRIMEND"
        | "CONTAINS"
        | "INDEXOF"
        | "INDEXOFANY"
        | "LASTINDEXOF"
        | "LASTINDEXOFANY" => matches!(value, Value::String(_)),
        _ => false,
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
                let key = identifier(variable(ast, id)?);
                break match key.as_str() {
                    "NULL" => Value::Null,
                    "TRUE" => Value::Boolean(true),
                    "FALSE" => Value::Boolean(false),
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
    while let Some((member, key)) = keys.pop() {
        let property = identifier(key);
        let unsupported = || Error::Unsupported(ast.span(member));
        let size = |n| {
            i32::try_from(n)
                .map(Value::Int32)
                .map_err(|_| unsupported())
        };
        // Bound methods and collection views can answer scalar queries
        // without materializing a CLR wrapper or losing the receiver.
        let mut member_size = |count: usize| {
            let (_, next) = keys.pop().ok_or_else(unsupported)?;
            match identifier(next).as_str() {
                "COUNT" => size(count),
                "LENGTH" => Ok(Value::Int32(1)),
                _ => Err(unsupported()),
            }
        };
        if matches!(
            property.as_str(),
            "PSOBJECT" | "PSBASE" | "PSADAPTED" | "PSEXTENDED" | "PSTYPENAMES"
        ) {
            return Err(unsupported());
        }
        value = match (&value, property.as_str()) {
            (Value::Object(h), property) => {
                let Ok(Object::Dictionary(map)) = frame.inspect(*h) else {
                    return Err(Error::ExpectedDictionary(ast.span(member)));
                };
                // A stored key shadows ordinary properties even when null.
                if let Some(stored) = map.get(key) {
                    stored.clone()
                } else {
                    match property {
                        "COUNT" => size(map.entries().count())?,
                        "LENGTH" => Value::Int32(1),
                        "ISREADONLY" | "ISFIXEDSIZE" | "ISSYNCHRONIZED" => Value::Boolean(false),
                        "SYNCROOT" => Value::Object(*h),
                        // These return collections or bound members. A missing
                        // key would silently turn them into a null record.
                        "KEYS" | "VALUES" => member_size(map.entries().count())?,
                        "ITEM" | "ADD" | "CLEAR" | "CLONE" | "CONTAINS" | "CONTAINSKEY"
                        | "CONTAINSVALUE" | "COPYTO" | "GET_ITEM" | "SET_ITEM"
                        | "GETENUMERATOR" | "GET_ISREADONLY" | "GET_ISFIXEDSIZE"
                        | "GET_ISSYNCHRONIZED" | "GET_KEYS" | "GET_VALUES" | "REMOVE"
                        | "GET_SYNCROOT" | "GET_COUNT" | "GETOBJECTDATA" | "ONDESERIALIZATION"
                        | "GETTYPE" | "TOSTRING" | "EQUALS" | "GETHASHCODE" => member_size(1)?,
                        _ => Value::Null,
                    }
                }
            }
            (Value::Null, "COUNT" | "LENGTH") => Value::Int32(0),
            (Value::String(_), "CHARS") => member_size(1)?,
            (Value::String(text), "LENGTH") => size(text.encode_utf16().count())?,
            (scalar, method) if scalar_method(scalar, method) => member_size(1)?,
            (_, "COUNT" | "LENGTH") => Value::Int32(1),
            _ => Value::Null,
        };
    }
    Ok(value)
}

fn assign(
    ast: &Ast,
    scopes: &mut [Scope<'_>],
    frame: &mut Frame<'_>,
    mut id: NodeId,
) -> Result<(), Error> {
    enum Target<'a> {
        Member(Value, &'a str, Span),
        Variable(NodeId),
    }
    // Evaluate receivers before the RHS can rebind their variables. Delay
    // writes and assignment errors until each target's turn, right to left.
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
        targets.push(match &ast[*left] {
            Node::MemberExpression {
                expression,
                member,
                is_static: false,
                null_conditional: false,
            } => Target::Member(
                read(ast, scopes, frame, *expression)?,
                name(ast, *member)?,
                ast.span(id),
            ),
            _ => Target::Variable(*left),
        });
        id = *right;
    }
    let value = read(ast, scopes, frame, id)?;
    for target in targets.into_iter().rev() {
        match target {
            Target::Member(Value::Object(h), key, span) => frame
                .set(h, key, value.clone())
                .map_err(|_| Error::ExpectedDictionary(span))?,
            Target::Member(receiver, key, span) => {
                let binding = BindingError {
                    span,
                    name: key.to_owned(),
                };
                return Err(match receiver {
                    Value::Null => Error::PropertyNotFound(binding),
                    Value::String(_) if key.eq_ignore_ascii_case("Length") => {
                        Error::ReadOnlyProperty(binding)
                    }
                    Value::String(_) if key.eq_ignore_ascii_case("Chars") => {
                        Error::Unsupported(span)
                    }
                    _ => Error::PropertyAssignmentException(binding),
                });
            }
            Target::Variable(target) => {
                let key = writable(ast, target, false)?;
                if key != "NULL" {
                    scopes
                        .last_mut()
                        .unwrap()
                        .variables
                        .insert(key, value.clone());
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
    let key = identifier(name(ast, *command)?);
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
            .insert(writable(ast, *name, true)?, read(ast, scopes, frame, arg)?);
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
    let mut failure = None;
    let flow = run_with_streams(session, source, |event| match event {
        Ok(value) => emit(value),
        Err(error) => {
            failure = Some(error);
            ControlFlow::Break(())
        }
    })?;
    failure.map_or(Ok(flow), Err)
}

/// Like `run`, with nonterminating errors delivered in stream order.
/// Continuing after a binding error skips that call and resumes the caller.
pub fn run_with_streams(
    session: &mut Session,
    source: &str,
    mut emit: impl FnMut(Result<Retained, Error>) -> ControlFlow<()>,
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
                scope.functions.insert(identifier(name), id);
            }
            Node::AssignmentStatement { .. } => match assign(ast, &mut scopes, &mut frame, id) {
                Ok(()) => {}
                Err(
                    error @ (Error::VariableNotWritable(_)
                    | Error::PropertyNotFound(_)
                    | Error::ReadOnlyProperty(_)
                    | Error::PropertyAssignmentException(_)),
                ) => {
                    if emit(Err(error)).is_break() {
                        return Ok(ControlFlow::Break(()));
                    }
                }
                Err(error) => return Err(error),
            },
            Node::Command {
                command_elements,
                redirections,
                invocation_operator: InvocationOperator::Unknown,
                defining_keyword: None,
            } if redirections.is_empty() => {
                match call(ast, &scopes, &mut frame, id, command_elements) {
                    Ok(child) => scopes.push(child),
                    Err(error @ Error::VariableNotWritable(_)) => {
                        if emit(Err(error)).is_break() {
                            return Ok(ControlFlow::Break(()));
                        }
                    }
                    Err(error) => return Err(error),
                }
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
                if emit(Ok(record)).is_break() {
                    return Ok(ControlFlow::Break(()));
                }
            }
        }
    }
    Ok(ControlFlow::Continue(()))
}
