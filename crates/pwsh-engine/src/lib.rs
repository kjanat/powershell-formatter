//! Native PowerShell execution with streaming output and session-owned values.
//!
//! Pass a parsed tree to [compile] once and reuse the program across sessions.
//! Each run gets new locals. A host can keep a returned object by holding its
//! [Retained] record. [CompiledScript::execute_until] also supports cancellation
//! during silent work.
//!
//! [Session::set_parse_limits] applies [ParseLimits] to each new source string.
//! For separate compilation use [CompiledScript::parse_with_limits]. Configure
//! managed name resolution with [Session::set_managed_binding_limits].
//!
//! [ExecutionLimits] are optional per-session host policy. The default has
//! no native budget. A breach aborts execution with [Error::ResourceLimit].
//! Set [ExecutionLimits::heap_bytes] to charge live storage across the session,
//! including values retained from earlier runs. Inspect [Session::heap_bytes]
//! between calls and [Frame::heap_bytes] inside a sink.
//! Streaming a range does not materialize it. Use a step budget or cancellation
//! to stop long pipelines. See the [runtime documentation](pwsh_runtime) for
//! managed execution and the lifetime of retained objects.
//!
//! ```
//! use pwsh_engine::{compile, Event};
//! use pwsh_runtime::{Session, Value};
//! use std::ops::ControlFlow;
//!
//! let tree = pwsh_ast::parse("$x = 2 + 3 * 4; if ($x -eq 14) { $x }");
//! let program = compile(tree).unwrap();
//! let mut session = Session::default();
//! for _ in 0..2 {
//!     let mut output = Vec::new();
//!     let flow = program.execute(&mut session, &[], |_, event| {
//!         let Event::Success(record) = event else { panic!() };
//!         output.push(record.value().clone());
//!         ControlFlow::Continue(())
//!     }).unwrap();
//!     assert!(flow.is_continue());
//!     assert_eq!(output, [Value::Int32(14)]);
//! }
//! ```
mod commands;
mod compile;
mod data;
mod expressions;
mod limits;
pub use limits::Resource;
pub use pwsh_ast::ParseLimits;
pub use pwsh_ast::ParseResource;
pub use pwsh_runtime::ExecutionLimits;
mod members;
mod operators;
mod range;
mod utf16;
pub use commands::Event;
pub use commands::Progress;
use compile::Binary;
pub use compile::CompiledScript;
use compile::Op;
use compile::Program;
pub use compile::compile;
use data::Argument;
use expressions::eval;
use expressions::read;
use pwsh_ast::InvocationOperator;
use pwsh_ast::Node;
use pwsh_ast::NodeId;
use pwsh_ast::Span;

use pwsh_runtime::ClrString;
use pwsh_runtime::Frame;
use pwsh_runtime::Object;
use pwsh_runtime::Order;
use pwsh_runtime::Retained;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use pwsh_runtime::ordinal_uppercase;
use std::collections::HashMap;
use std::ops::ControlFlow;
use std::rc::Rc;

#[derive(Debug)]
pub enum Error {
    ExpectedMember,
    InvalidArgumentHandle,
    Parse(Span),
    Exit(i32),
    Invocation {
        span: Span,
        id: &'static str,
        message: String,
    },
    WriteError {
        id: String,
        message: String,
    },
    VariableNotWritable(BindingError),
    Unsupported(Span),
    ExpectedDictionary(Span),
    PropertyNotFound(BindingError),
    PropertyAssignmentException(BindingError),
    ReadOnlyProperty(BindingError),
    Throw {
        id: String,
        span: Span,
        value: Retained,
    },
    /// The host stopped execution. This is never a PowerShell stream error.
    ResourceLimit {
        resource: Resource,
        limit: u64,
        span: Span,
    },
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
            Self::Invocation { id, message, .. } => return Some((id, message.clone())),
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

// A selected arm runs in the same scope. An assignment whose RHS is an
// if statement temporarily diverts success records to its own collector.
struct Resume<'a> {
    rest: &'a [NodeId],
    capture: Option<(Stages, Assignment<'a>)>,
}

struct Scope<'a> {
    branches: Vec<Resume<'a>>,
    remaining: &'a [NodeId],
    function: Option<&'a str>,
    assignment: Option<Assignment<'a>>,
    deferred_event: Option<Result<Event, Error>>,
    exit: Option<i32>,
    begin: Option<NodeId>,
    process: Option<NodeId>,
    stages: Stages,
    pending: Option<Pending>,
    caller: Option<usize>,
    shared: Option<usize>,
    // Named blocks update their enclosing item. A pipeline stage has
    // a private item even when it shares other variables with its caller.
    item_owner: Option<usize>,
    variables: HashMap<String, Value>,
    // A [ref] conversion can occur inside an otherwise read-only expression.
    // Once referenced, the variable's value lives in its traced cell.
    references: std::cell::RefCell<HashMap<String, pwsh_runtime::Handle>>,
    functions: HashMap<String, NodeId>,
}

fn trace_values(roots: &mut Vec<Value>, values: &[Value]) {
    roots.extend(
        values
            .iter()
            .filter(|v| matches!(v, Value::Object(_)))
            .cloned(),
    );
}

impl Scope<'_> {
    fn fail_pipeline(&mut self) {
        // A failed assignment discards its partial result. A failed return
        // leaves earlier success records in the current arm. Drain them
        // through its original stages before resuming the next statement.
        self.pending = match self.assignment.take() {
            Some(Assignment {
                completion: Completion::Return,
                outputs,
                ..
            }) if !outputs.is_empty() => Some(Pending {
                stream: Stream::Batches(vec![outputs.into()]),
                stages: self.stages.clone(),
            }),
            _ => None,
        };
    }

    fn trace(&self, roots: &mut Vec<Value>) {
        let references = self.references.borrow();
        roots.extend(references.values().copied().map(Value::Object));
        for (name, value) in &self.variables {
            if let Value::Object(h) = value
                && !references.contains_key(name)
            {
                roots.push(Value::Object(*h));
            }
        }
        for assignment in self.assignment.iter().chain(
            self.branches
                .iter()
                .filter_map(|b| b.capture.as_ref().map(|(_, a)| a)),
        ) {
            trace_values(roots, &assignment.outputs);
            for target in assignment.targets() {
                match target {
                    Target::Member(v, ..) => roots.push(v.clone()),
                    Target::Index(v, i, ..) => roots.extend([v.clone(), i.clone()]),
                    Target::Variable(_) => {}
                }
            }
        }
        if let Some(pending) = &self.pending {
            match &pending.stream {
                Stream::Array(h, _) | Stream::Cursor(h, _) => roots.push(Value::Object(*h)),
                Stream::Scalar(rest) => trace_values(roots, rest.as_slice()),
                Stream::Batches(batches) => {
                    for rest in batches {
                        let (a, b) = rest.as_slices();
                        trace_values(roots, a);
                        trace_values(roots, b);
                    }
                }
                Stream::Range(..) | Stream::Done => {}
            }
        }
    }
}

fn block(ast: &Program, id: NodeId, stages: Stages) -> Result<Scope<'_>, Error> {
    let Node::ScriptBlock {
        using_statements,
        attributes,
        dynamic_param_block: None,
        begin_block,
        process_block,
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

                traps: None,
                ..
            } => statements,
            _ => return Err(Error::Unsupported(ast.span(*end))),
        },
    };
    Ok(Scope {
        branches: Vec::new(),
        remaining,
        begin: *begin_block,
        function: None,
        assignment: None,
        deferred_event: None,
        exit: None,
        process: *process_block,
        stages,
        pending: None,
        caller: None,
        shared: None,
        item_owner: None,
        variables: HashMap::new(),
        references: Default::default(),
        functions: HashMap::new(),
    })
}

fn name(ast: &Program, id: NodeId) -> Result<&str, Error> {
    match &ast[id] {
        Node::StringConstantExpression { value, .. } => Ok(value),
        _ => Err(Error::Unsupported(ast.span(id))),
    }
}

fn identifier(text: &str) -> String {
    text.chars().map(ordinal_uppercase).collect()
}

// $_ and $PSItem name one variable, including in parameter lists and [ref] cells.
fn variable_key(name: &str) -> String {
    let key = identifier(name);
    if key == "PSITEM" { "_".into() } else { key }
}

fn writable(ast: &Program, id: NodeId, parameter: bool) -> Result<String, Error> {
    let Op::Load(key) = ast.op(id) else {
        return Err(Error::Unsupported(ast.span(id)));
    };
    if matches!(key.as_ref(), "TRUE" | "FALSE") || (parameter && key.as_ref() == "NULL") {
        let Node::VariableExpression {
            variable_path: path,
            ..
        } = &ast[id]
        else {
            unreachable!()
        };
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
    Ok(key.to_string())
}

enum Target<'a> {
    Member(Value, &'a str, Span),
    Variable(NodeId),
    Index(Value, Value, Span),
}

// A return, like an assignment, commits only when its pipeline completes.
// The same failure paths discard the pending operation without changing
// the enclosing branch or any of its collectors.
enum Completion<'a> {
    Store(Vec<Target<'a>>),
    Return,
}

struct Assignment<'a> {
    rhs: NodeId,
    completion: Completion<'a>,
    outputs: Vec<Value>,
}

impl<'a> Assignment<'a> {
    fn targets(&self) -> &[Target<'a>] {
        match &self.completion {
            Completion::Store(targets) => targets,
            Completion::Return => &[],
        }
    }
}

fn assign<'a>(
    ast: &'a Program,
    scopes: &mut Vec<Scope<'a>>,
    frame: &mut Frame<'_>,
    mut id: NodeId,
) -> Result<Option<Event>, Error> {
    // Evaluate receivers before the RHS can rebind their variables. Delay
    // writes and assignment errors until each target's turn, right to left.
    let mut targets = Vec::new();
    while let Op::Assign(left, right) = ast.op(id) {
        targets.push(match &ast[*left] {
            Node::MemberExpression {
                expression,
                member,
                is_static: false,
                null_conditional: false,
            } => {
                let receiver = read(ast, scopes, frame, *expression)?;
                frame.account_operand(&receiver);
                if let Ok(key) = name(ast, *member) {
                    Target::Member(receiver, key, ast.span(id))
                } else if let Value::Object(h) = receiver
                    && matches!(frame.inspect(h), Ok(Object::Dictionary(_)))
                {
                    let mut key = read(ast, scopes, frame, *member)?;
                    if let Ok(Object::Dictionary(d)) = frame.inspect(h)
                        && d.order() == Order::Ordered
                        && !matches!(key, Value::String(_) | Value::Utf16(_))
                    {
                        key = Value::String(
                            data::scalar_string(&key)
                                .ok_or(Error::Unsupported(ast.span(id)))?
                                .into(),
                        );
                    }
                    frame.account_operand(&key);
                    Target::Index(receiver, key, ast.span(id))
                } else {
                    return Err(Error::Unsupported(ast.span(id)));
                }
            }
            Node::IndexExpression {
                target,
                index,
                null_conditional: false,
            } => {
                let receiver = read(ast, scopes, frame, *target)?;
                frame.account_operand(&receiver);
                let key = read(ast, scopes, frame, *index)?;
                frame.account_operand(&key);
                Target::Index(receiver, key, ast.span(*left))
            }
            _ => Target::Variable(*left),
        });
        id = *right;
    }
    if matches!(ast.op(id), Op::Branch(..)) {
        return branch(
            ast,
            scopes,
            frame,
            id,
            Some(Assignment {
                rhs: id,
                completion: Completion::Store(targets),
                outputs: Vec::new(),
            }),
        );
    }
    // Command pipelines may suspend the assignment across function calls.
    // Keep both the receiver and accumulated results rooted until it resumes.
    if let Node::Pipeline {
        pipeline_elements, ..
    } = &ast[id]
        && (pipeline_elements.len() > 1
            || pipeline_elements
                .first()
                .is_some_and(|&n| matches!(ast[n], Node::Command { .. })))
    {
        return start_pipeline(ast, scopes, frame, id, Completion::Store(targets));
    }
    let value = eval(ast, scopes, frame, id)?.unwrap_or(Value::AutomationNull);
    store(ast, scopes, frame, targets, value)?;
    Ok(None)
}

fn store(
    ast: &Program,
    scopes: &mut [Scope<'_>],
    frame: &mut Frame<'_>,
    targets: Vec<Target<'_>>,
    value: Value,
) -> Result<(), Error> {
    let mut targets = targets;
    while let Some(target) = targets.pop() {
        // A completed capture hands its buffer to the array. Refresh the
        // scopes after that transfer and after each write in a chain.
        if frame.execution_limits().heap_bytes.is_some() {
            let span = match target {
                Target::Variable(id) => ast.span(id),
                Target::Index(_, _, s) | Target::Member(_, _, s) => s,
            };
            limits::scopes(frame, scopes, span)?;
            for target in targets.iter().chain([&target]) {
                match target {
                    Target::Member(v, ..) => frame.account_operand(v),
                    Target::Index(v, key, _) => {
                        frame.account_operand(v);
                        frame.account_operand(key);
                    }
                    Target::Variable(_) => {}
                }
            }
            frame.account_operand(&value);
            limits::heap(frame, 0, span)?;
        }
        // Variables copy a boxed value type. Object slots retain the box,
        // even in a chain that also assigns to a variable.
        match target {
            Target::Member(receiver, key, span) if frame.is_managed(&receiver) => {
                members::managed_call(
                    frame,
                    &receiver,
                    &format!("set_{key}"),
                    &[],
                    std::slice::from_ref(&value),
                    span,
                    None,
                )?;
            }
            Target::Member(Value::Object(h), key, span)
                if (key.eq_ignore_ascii_case("Value") || key.eq_ignore_ascii_case("Key"))
                    && matches!(frame.inspect(h), Ok(Object::Entry(_))) =>
            {
                let is_key = key.eq_ignore_ascii_case("Key");
                if frame.execution_limits().heap_bytes.is_some() {
                    let bytes = frame
                        .entry_write_growth(h, is_key, &value)
                        .map_err(|_| Error::Unsupported(span))?;
                    limits::heap(frame, bytes, span)?;
                }
                frame
                    .set_entry(h, is_key, value.clone())
                    .map_err(|_| Error::Unsupported(span))?;
            }
            Target::Member(Value::Object(h), key, span)
                if key.eq_ignore_ascii_case("Value")
                    && matches!(frame.inspect(h), Ok(Object::Reference(_))) =>
            {
                limits::reference_writes(frame, &[(h, &value)], span)?;
                frame
                    .set_reference(h, value.clone())
                    .map_err(|_| Error::Unsupported(span))?;
            }
            Target::Member(Value::Object(h), key, span)
                if matches!(frame.inspect(h), Ok(Object::SerializationInfo(_)))
                    && (key.eq_ignore_ascii_case("AssemblyName")
                        || key.eq_ignore_ascii_case("FullTypeName")) =>
            {
                members::invoke(
                    frame,
                    Value::Object(h),
                    &format!("set_{key}"),
                    std::slice::from_ref(&value),
                    span,
                )?;
            }
            Target::Member(Value::Object(h), key, span)
                if matches!(frame.inspect(h), Ok(Object::Dictionary(_))) =>
            {
                if frame.is_read_only(h) {
                    return Err(data::read_only(span));
                }
                let name = Value::String(key.into());
                if let Ok(Object::Dictionary(map)) = frame.inspect(h) {
                    let insert = map.get(key).is_none();
                    if insert {
                        limits::text(frame, key, span)?;
                        limits::collection(
                            frame,
                            map.entries().len().max(map.lookup_entries().len()) + 1,
                            span,
                        )?;
                    }
                    if frame.execution_limits().heap_bytes.is_some() {
                        let mut usage = frame.heap_usage();
                        if insert || map.order() == Order::Ordered {
                            usage.value(&name);
                        }
                        usage.add_bytes(if insert {
                            map.insertion_heap_growth()
                        } else {
                            map.replacement_heap_growth(frame.key(&name))
                        });
                        limits::heap_total(frame, usage.bytes(), span)?;
                    }
                }
                frame
                    .set_key(
                        h,
                        name,
                        if value == Value::AutomationNull {
                            Value::Null
                        } else {
                            value.clone()
                        },
                    )
                    .map_err(|_| Error::ExpectedDictionary(span))?
            }
            Target::Member(Value::Object(h), key, span)
                if key.eq_ignore_ascii_case("Value")
                    && matches!(frame.inspect(h), Ok(Object::Member(_))) =>
            {
                let ty = members::type_name(frame, &Value::Object(h), span)?;
                return Err(Error::Invocation {
                    span,
                    id: "ExceptionWhenSetting",
                    message: format!(
                        r#"Exception setting "Value": "Cannot set the Value property for PSMemberInfo object of type "{ty}".""#
                    ),
                });
            }
            Target::Member(receiver, key, span) => {
                let binding = BindingError {
                    span,
                    name: key.to_owned(),
                };
                return Err(match receiver {
                    Value::Null | Value::AutomationNull => Error::PropertyNotFound(binding),
                    Value::Object(h)
                        if matches!(frame.inspect(h), Ok(Object::Array(_)))
                            && matches!(
                                identifier(key).as_str(),
                                "COUNT"
                                    | "LENGTH"
                                    | "LONGLENGTH"
                                    | "RANK"
                                    | "ISSYNCHRONIZED"
                                    | "ISREADONLY"
                                    | "ISFIXEDSIZE"
                                    | "SYNCROOT"
                            ) =>
                    {
                        Error::ReadOnlyProperty(binding)
                    }
                    Value::String(_) if key.eq_ignore_ascii_case("Length") => {
                        Error::ReadOnlyProperty(binding)
                    }
                    Value::String(_) if key.eq_ignore_ascii_case("Chars") => {
                        Error::Unsupported(span)
                    }
                    _ => Error::PropertyAssignmentException(binding),
                });
            }
            Target::Index(receiver, keys, span) => {
                refresh_separator(scopes, frame, span)?;
                data::set_index(frame, &receiver, keys, value.clone(), span)?
            }
            Target::Variable(target) => {
                let key = writable(ast, target, false)?;
                let value = limits::copy_entry(frame, value.clone(), ast.span(target))?;
                if key == "_" {
                    let owner = scopes
                        .last()
                        .unwrap()
                        .item_owner
                        .unwrap_or(scopes.len() - 1);
                    set_variable(&mut scopes[owner], frame, key, value);
                } else if key != "NULL" {
                    let owner = scopes.last().unwrap().shared.unwrap_or(scopes.len() - 1);
                    let value = if owner == 0 {
                        commands::bind_preference(&key, value, ast.span(target))?
                    } else {
                        value
                    };
                    set_variable(&mut scopes[owner], frame, key, value);
                }
            }
        }
    }
    Ok(())
}

fn call<'a>(
    ast: &'a Program,
    scopes: &[Scope<'a>],
    frame: &mut Frame<'_>,
    id: NodeId,
    elements: &[NodeId],
    stages: Stages,
) -> Result<Scope<'a>, Error> {
    let (command, args) = elements
        .split_first()
        .ok_or(Error::Unsupported(ast.span(id)))?;
    let key = identifier(name(ast, *command)?);
    let def = ancestors(scopes)
        .find_map(|s| s.functions.get(&key))
        .ok_or(Error::Unsupported(ast.span(*command)))?;
    let Node::FunctionDefinition {
        parameters,
        body,
        name: declared,
        ..
    } = &ast[*def]
    else {
        unreachable!()
    };
    if let Some(limit) = frame.execution_limits().call_depth {
        let active = scopes.iter().filter(|s| s.function.is_some()).count();
        if active >= limit {
            return Err(Error::ResourceLimit {
                resource: Resource::CallDepth,
                limit: limit as u64,
                span: ast.span(id),
            });
        }
    }
    limits::items::<Scope<'_>>(frame, 1, ast.span(id))?;
    let mut child = block(ast, *body, stages)?;
    child.function = Some(declared);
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
        let key = writable(ast, *name, true)?;
        let value = read(ast, scopes, frame, arg)?;
        if frame.execution_limits().heap_bytes.is_some() {
            frame.account_operand(&value);
            limits::heap(frame, 0, ast.span(arg))?;
        }
        child
            .variables
            .insert(key, limits::copy_entry(frame, value, ast.span(arg))?);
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

/// Deliver success and nonterminating errors in stream order.
pub fn run_with_streams(
    session: &mut Session,
    source: &str,
    mut emit: impl FnMut(Result<Retained, Error>) -> ControlFlow<()>,
) -> Result<ControlFlow<()>, Error> {
    execute(session, source, &[], |_, event| match event {
        Event::Success(value) => emit(Ok(value)),
        Event::Error(error) => emit(Err(error)),
        _ => ControlFlow::Continue(()),
    })
}

fn ancestors<'a, 'b>(scopes: &'a [Scope<'b>]) -> impl Iterator<Item = &'a Scope<'b>> {
    std::iter::successors(scopes.last(), |s| s.caller.map(|index| &scopes[index]))
}

fn set_variable(scope: &mut Scope<'_>, frame: &mut Frame<'_>, key: String, value: Value) {
    if let Some(&h) = scope.references.get_mut().get(&key) {
        frame.set_reference(h, value).expect("live variable cell");
    } else {
        scope.variables.insert(key, value);
    }
}

fn lookup<'a>(scopes: &'a [Scope<'_>], frame: &'a Frame<'_>, key: &str) -> Option<&'a Value> {
    ancestors(scopes).find_map(|s| {
        if let Some(h) = s.references.borrow().get(key)
            && let Ok(value) = frame.reference_value(*h)
        {
            return Some(value);
        }
        s.variables.get(key)
    })
}

// A bound method can run in a different scope from the one that created
// it. Read the caller's current $OFS after evaluating arguments, including
// any [ref] writes, and again when a suspended assignment resumes.
fn refresh_separator(scopes: &[Scope<'_>], frame: &mut Frame<'_>, span: Span) -> Result<(), Error> {
    frame.output_field_separator = match lookup(scopes, frame, "OFS") {
        None | Some(Value::Null | Value::AutomationNull) => None,
        Some(Value::String(s)) => Some(ClrString::Text(s.clone())),
        Some(Value::Utf16(s)) => Some(ClrString::Utf16(s.clone())),
        // PowerShell calls ToString on $OFS itself, even for an array.
        Some(value) => Some(
            match members::invoke(frame, value.clone(), "ToString", &[], span)? {
                Some(Value::String(s)) => ClrString::Text(s),
                Some(Value::Utf16(s)) => ClrString::Utf16(s),
                Some(Value::Null) => ClrString::Null,
                _ => return Err(Error::Unsupported(span)),
            },
        ),
    };
    Ok(())
}

#[derive(Clone, Copy)]
enum Stage {
    ForEach { script: NodeId, owner: usize },
    Assign { owner: usize, branch: Option<usize> },
}

// Each input traverses the same immutable pipeline. A consumer advances
// its own cursor without copying the remaining stages for every record.
#[derive(Clone, Default)]
struct Stages {
    steps: Rc<[Stage]>,
    start: usize,
}

impl Stages {
    fn split_first(&self) -> Option<(Stage, Self)> {
        let stage = *self.steps.get(self.start)?;
        Some((
            stage,
            Self {
                steps: Rc::clone(&self.steps),
                start: self.start + 1,
            },
        ))
    }
}

enum Stream {
    Scalar(Option<Value>),
    Batches(Vec<std::collections::VecDeque<Value>>),
    Array(pwsh_runtime::Handle, usize),
    Cursor(pwsh_runtime::Handle, Span),
    Range(range::Range),
    Done,
}

impl Stream {
    // Dictionaries and strings stay scalar. Comparison filters enumerate
    // the same left operands as a pipeline, including live enumerators.
    fn collection(frame: &mut Frame<'_>, value: &Value, span: Span) -> Result<Option<Self>, Error> {
        let Value::Object(h) = *value else {
            return Ok(None);
        };
        Ok(
            match frame.inspect(h).map_err(|_| Error::InvalidArgumentHandle)? {
                Object::Array(_) => Some(Self::Array(h, 0)),
                Object::Enumerator(_) | Object::FieldCursor(_) => Some(Self::Cursor(h, span)),
                Object::List(_) | Object::View(_) | Object::StringCollection(_) => Some(
                    Self::Cursor(members::cursors::start(frame, value, span)?, span),
                ),
                _ => None,
            },
        )
    }

    fn next(&mut self, frame: &mut Frame<'_>) -> Result<Option<Value>, Error> {
        Ok(match self {
            Self::Cursor(h, span) => return members::cursors::next(frame, *h, *span),
            Self::Scalar(value) => value.take(),
            Self::Batches(batches) => loop {
                let Some(batch) = batches.last_mut() else {
                    break None;
                };
                if let Some(item) = batch.pop_front() {
                    break Some(item);
                }
                batches.pop();
            },
            Self::Array(h, index) => {
                let Object::Array(array) = frame.inspect(*h).expect("pending array is rooted")
                else {
                    unreachable!()
                };
                let Some(next) = array.get(*index).cloned() else {
                    return Ok(None);
                };
                *index += 1;
                Some(next)
            }
            Self::Done => None,
            Self::Range(range) => range.next(),
        })
    }
}

struct Pending {
    stream: Stream,
    stages: Stages,
}

fn output(
    ast: &Program,
    scopes: &[Scope<'_>],
    frame: &mut Frame<'_>,
    id: NodeId,
    direct_input: bool,
) -> Result<Stream, Error> {
    // Feed ranges lazily so cancellation never constructs the remainder.
    if let Op::Forward(expression) = ast.op(id)
        && let Op::Binary(Binary::Range, left, right) = ast.op(*expression)
    {
        let a = read(ast, scopes, frame, *left)?;
        frame.account_operand(&a);
        let b = read(ast, scopes, frame, *right)?;
        return Ok(Stream::Range(range::Range::new(
            frame,
            &a,
            &b,
            ast.span(*expression),
        )?));
    }
    Ok(match eval(ast, scopes, frame, id)? {
        Some(value) => {
            if let Some(stream) = Stream::collection(frame, &value, ast.span(id))? {
                return Ok(stream);
            }
            // A direct pipeline input keeps the original box. Emitting a
            // scalar from a function or script block copies its value. The
            // array and cursor paths above pass through their boxed items.
            let value = if direct_input {
                value
            } else {
                limits::copy_entry(frame, value, ast.span(id))?
            };
            Stream::Scalar((value != Value::AutomationNull).then_some(value))
        }
        None => Stream::Done,
    })
}

fn start_pipeline<'a>(
    ast: &'a Program,
    scopes: &mut Vec<Scope<'a>>,
    frame: &mut Frame<'_>,
    rhs: NodeId,
    completion: Completion<'a>,
) -> Result<Option<Event>, Error> {
    let owner = scopes.len() - 1;
    scopes[owner].assignment = Some(Assignment {
        rhs,
        completion,
        outputs: Vec::new(),
    });
    let result = pipeline(ast, scopes, frame, rhs);
    if result.is_err() {
        scopes[owner].assignment = None;
    }
    result
}

fn pipeline<'a>(
    ast: &'a Program,
    scopes: &mut Vec<Scope<'a>>,
    frame: &mut Frame<'_>,
    id: NodeId,
) -> Result<Option<Event>, Error> {
    let owner = scopes.len() - 1;
    let mut stages = Vec::new();
    let first = match &ast[id] {
        Node::Pipeline {
            pipeline_elements,
            background: false,
        } => {
            let (&head, tail) = pipeline_elements
                .split_first()
                .ok_or(Error::Unsupported(ast.span(id)))?;
            for &stage in tail {
                let Node::Command {
                    command_elements,
                    redirections,
                    invocation_operator: InvocationOperator::Unknown,
                    defining_keyword: None,
                } = &ast[stage]
                else {
                    return Err(Error::Unsupported(ast.span(stage)));
                };
                let [cmd, body] = command_elements.as_slice() else {
                    return Err(Error::Unsupported(ast.span(stage)));
                };
                let Node::ScriptBlockExpression { script_block } = &ast[*body] else {
                    return Err(Error::Unsupported(ast.span(stage)));
                };
                if !redirections.is_empty()
                    || !matches!(
                        identifier(name(ast, *cmd)?).as_str(),
                        "FOREACH-OBJECT" | "%" | "FOREACH"
                    )
                {
                    return Err(Error::Unsupported(ast.span(stage)));
                }
                stages.push(Stage::ForEach {
                    script: *script_block,
                    owner,
                });
            }
            head
        }
        _ => id,
    };
    let direct_input = !stages.is_empty();
    let inherited = &scopes[owner].stages;
    // Outside a captured arm a return can still stream directly to the
    // caller. Inside one, keep the operand separate from earlier outputs.
    let collect = match scopes[owner].assignment.as_ref().map(|a| &a.completion) {
        Some(Completion::Store(_)) => true,
        Some(Completion::Return) => scopes[owner].branches.iter().any(|b| b.capture.is_some()),
        None => false,
    };
    let stages = if !collect && stages.is_empty() {
        inherited.clone()
    } else {
        if collect {
            stages.push(Stage::Assign {
                owner,
                branch: None,
            });
        } else {
            stages.extend_from_slice(&inherited.steps[inherited.start..]);
        }
        Stages {
            steps: stages.into(),
            start: 0,
        }
    };
    if let Node::Command {
        command_elements,
        redirections,
        invocation_operator: InvocationOperator::Unknown,
        defining_keyword: None,
    } = &ast[first]
    {
        if !redirections.is_empty() {
            return Err(Error::Unsupported(ast.span(first)));
        }
        let (cmd, args) = command_elements
            .split_first()
            .ok_or(Error::Unsupported(ast.span(first)))?;
        let key = identifier(name(ast, *cmd)?);
        if ancestors(scopes).any(|s| s.functions.contains_key(&key)) {
            let mut child = call(ast, scopes, frame, first, command_elements, stages)?;
            child.caller = Some(owner);
            scopes.push(child);
            return Ok(None);
        }
        return commands::builtin(ast, scopes, frame, first, &key, args);
    }
    let stream = output(ast, scopes, frame, first, direct_input)?;
    scopes[owner].pending = Some(Pending { stream, stages });
    Ok(None)
}

fn branch<'a>(
    ast: &'a Program,
    scopes: &mut [Scope<'a>],
    frame: &mut Frame<'_>,
    id: NodeId,
    assignment: Option<Assignment<'a>>,
) -> Result<Option<Event>, Error> {
    let Op::Branch(clauses, otherwise) = ast.op(id) else {
        unreachable!()
    };
    let mut selected = *otherwise;
    for clause in clauses {
        if read(ast, scopes, frame, clause.condition)?.boolean(frame, ast.span(clause.condition))? {
            selected = Some(clause.body);
            break;
        }
    }
    let owner = scopes.len() - 1;
    let scope = &mut scopes[owner];
    let Some(body) = selected else {
        scope.assignment = assignment;
        return Ok(None);
    };
    let Node::StatementBlock {
        statements,
        traps: None,
    } = &ast[body]
    else {
        return Err(Error::Unsupported(ast.span(body)));
    };
    let capture = assignment.map(|a| {
        let stage = Stage::Assign {
            owner,
            branch: Some(scope.branches.len()),
        };
        let stages = Stages {
            steps: Rc::from([stage]),
            start: 0,
        };
        (std::mem::replace(&mut scope.stages, stages), a)
    });
    scope.branches.push(Resume {
        rest: scope.remaining,
        capture,
    });
    scope.remaining = statements;
    Ok(None)
}

fn step<'a>(
    ast: &'a Program,
    scopes: &mut Vec<Scope<'a>>,
    frame: &mut Frame<'_>,
    id: NodeId,
) -> Result<Option<Event>, Error> {
    let scope = scopes.last_mut().unwrap();
    match ast.op(id) {
        Op::Unsupported(span) => return Err(Error::Unsupported(*span)),
        Op::Branch(..) => return branch(ast, scopes, frame, id, None),
        Op::Assign(..) => return assign(ast, scopes, frame, id),
        Op::Exit(pipeline) => {
            let code = match pipeline {
                None => 0,
                Some(p) => match read(ast, scopes, frame, *p)? {
                    Value::Int32(code) => code,
                    Value::String(s) => s.parse().unwrap_or(0),
                    _ => return Err(Error::Unsupported(ast.span(id))),
                },
            };
            // Evaluate once before abandoning collectors. A nonterminating
            // error in the operand must leave the assignment intact.
            scopes.last_mut().unwrap().exit = Some(code);
        }
        Op::Throw(pipeline) => {
            let value = match pipeline {
                Some(p) => read(ast, scopes, frame, *p)?,
                None => Value::Null,
            };
            let span = ast.span(id);
            let error_id = if matches!(value, Value::Null | Value::AutomationNull) {
                "ScriptHalted".into()
            } else {
                refresh_separator(scopes, frame, span)?;
                data::join_string(frame, &value, span)?.ok_or(Error::Unsupported(span))?
            };
            return Err(Error::Throw {
                span,
                id: error_id,
                value: frame.retain(value).expect("frame value"),
            });
        }
        Op::Return(Some(operand)) => {
            return start_pipeline(ast, scopes, frame, *operand, Completion::Return);
        }
        Op::Return(None) => finish_return(scopes),
        _ => {
            if let Node::FunctionDefinition {
                name,
                is_filter: false,
                is_workflow: false,
                ..
            } = &ast[id]
            {
                let owner = scope.shared.unwrap_or(scopes.len() - 1);
                scopes[owner].functions.insert(identifier(name), id);
            } else {
                return pipeline(ast, scopes, frame, id);
            }
        }
    }
    Ok(None)
}

/// Execute a script in a fresh frame, passing input records to its process block.
/// The host can inspect each event before the next statement mutates its values.
/// Retained values remain valid after return. Breaking cancels pending pipelines.
pub fn execute(
    session: &mut Session,
    source: &str,
    input: &[String],
    emit: impl FnMut(&Frame<'_>, Event) -> ControlFlow<()>,
) -> Result<ControlFlow<()>, Error> {
    CompiledScript::parse_with_limits(source, session.parse_limits())?.execute(session, input, emit)
}

fn finish_return(scopes: &mut [Scope<'_>]) {
    let pending = release_collectors(scopes, false);
    let scope = scopes.last_mut().unwrap();
    scope.remaining = &[];
    scope.process = None;
    scope.pending = pending;
}

// A return leaves one invocation. Exit also abandons assignments in
// its callers. Follow the caller links, skipping suspended producers
// that do not own the active pipeline. An inner scope must drain through
// its saved stages before we can release the collector in its caller.
fn release_collectors(scopes: &mut [Scope<'_>], exit: bool) -> Option<Pending> {
    let mut index = scopes.len().checked_sub(1)?;
    loop {
        let scope = &mut scopes[index];
        let mut captures = scope.branches.drain(..).filter_map(|arm| arm.capture);
        // A return or exit releases existing buffers as separate streams.
        // Never concatenate outer and inner assignments into a larger array.
        let mut batches = Vec::<std::collections::VecDeque<Value>>::new();
        if let Some((stages, first)) = captures.next() {
            scope.stages = stages;
            batches.push(first.outputs.into());
            batches
                .extend(captures.map(|(_, inner)| std::collections::VecDeque::from(inner.outputs)));
        }
        if let Some(assignment) = scope.assignment.take()
            && !assignment.outputs.is_empty()
        {
            batches.push(assignment.outputs.into());
        }
        batches.retain(|b| !b.is_empty());
        if !batches.is_empty() {
            batches.reverse();
            return Some(Pending {
                stream: Stream::Batches(batches),
                stages: scope.stages.clone(),
            });
        }
        if !exit {
            return None;
        }
        index = scope.caller?;
    }
}

fn execute_scoped(
    session: &mut Session,
    ast: &Program,
    input: &[String],
    mut cancelled: impl FnMut() -> bool,
    mut emit: impl FnMut(&Frame<'_>, Event) -> ControlFlow<()>,
) -> Result<ControlFlow<()>, Error> {
    if let Node::ScriptBlock {
        param_block: Some(param),
        ..
    } = &ast[ast.root()]
    {
        return Err(Error::Unsupported(ast.span(*param)));
    }
    let mut scopes = vec![block(ast, ast.root(), Stages::default())?];
    let mut frame = session.frame();
    let metered = frame.execution_limits().heap_bytes.is_some();
    let mut remaining = frame.execution_limits().steps;
    let mut threshold = 64;
    let mut roots = Vec::new();
    let mut inputs = input.iter();
    let mut empty_process = input.is_empty();
    let mut streaming = false;
    while !scopes.is_empty() {
        if cancelled() {
            return Ok(ControlFlow::Break(()));
        }
        if let Some(left) = &mut remaining {
            *left = left.checked_sub(1).ok_or_else(|| Error::ResourceLimit {
                resource: Resource::Steps,
                limit: frame.execution_limits().steps.unwrap(),
                span: ast.span(ast.root()),
            })?;
        }
        // With a heap budget, collect before charging the next statement.
        // Otherwise short-lived garbage could trip the budget before the
        // normal object-count threshold is reached.
        let continuing = std::mem::take(&mut streaming);
        // Once a variable has a reference cell, that cell owns its value.
        // Keep the name for lookup but release any superseded Rc payload.
        if metered && !continuing {
            for scope in &mut scopes {
                for key in scope.references.get_mut().keys() {
                    if let Some(old) = scope.variables.get_mut(key) {
                        *old = Value::Null;
                    }
                }
            }
        }
        if !continuing
            && ((metered && frame.live_objects() != 0) || frame.live_objects() >= threshold)
        {
            for scope in &scopes {
                scope.trace(&mut roots);
            }
            frame
                .collect(&roots)
                .expect("live scopes belong to the session");
            roots.clear();
            threshold = frame.live_objects().saturating_mul(2).max(64);
        }
        let top = scopes.len() - 1;
        if metered && !continuing {
            frame.output_field_separator = None;
            let source = scopes[top].remaining.first().copied().unwrap_or(ast.root());
            limits::scopes(&mut frame, &scopes, ast.span(source))?;
        }
        let scope = &mut scopes[top];
        if let Some(event) = scope.deferred_event.take().transpose()?
            && emit(&frame, event).is_break()
        {
            return Ok(ControlFlow::Break(()));
        }
        if let Some(pending) = scope.pending.as_mut() {
            let value = match pending.stream.next(&mut frame) {
                Ok(Some(value)) => value,
                Ok(None) => {
                    scope.pending = None;
                    continue;
                }
                Err(e) => {
                    scope.fail_pipeline();
                    if let Some(event) = commands::runtime_error(&scopes, &frame, e)?
                        && emit(&frame, event).is_break()
                    {
                        return Ok(ControlFlow::Break(()));
                    }
                    continue;
                }
            };
            if value == Value::AutomationNull {
                continue;
            }
            // Ranges yield inline scalars. An array yields existing values
            // already included in the live arena. Draining either cannot
            // increase the heap unless a consumer stores a record.
            let stable = metered && matches!(pending.stream, Stream::Array(..) | Stream::Range(..));
            if stable {
                limits::per_value(&frame, &value, ast.span(ast.root()))?;
            } else {
                limits::value(&frame, &value, ast.span(ast.root()))?;
            }
            match pending.stages.split_first() {
                Some((Stage::Assign { owner, branch }, _)) => {
                    let sink = match branch {
                        None => scopes[owner].assignment.as_mut(),
                        Some(depth) => scopes[owner].branches[depth]
                            .capture
                            .as_mut()
                            .map(|(_, a)| a),
                    }
                    .expect("active assignment");
                    limits::collection(&frame, sink.outputs.len() + 1, ast.span(sink.rhs))?;
                    if metered && sink.outputs.len() == sink.outputs.capacity() {
                        let growth = pwsh_runtime::HeapUsage::vec_growth::<Value>(
                            sink.outputs.capacity(),
                            sink.outputs.len() + 1,
                        );
                        let mut usage = frame.heap_usage();
                        usage.value(&value);
                        usage.add_bytes(growth);
                        limits::heap_total(&frame, usage.bytes(), ast.span(sink.rhs))?;
                    }
                    streaming = stable && sink.outputs.len() < sink.outputs.capacity();
                    sink.outputs.push(value);
                }
                Some((Stage::ForEach { script, owner }, tail)) => {
                    // ScriptBlock.Invoke accepts only the process or end
                    // clause. Empty input never invokes the script block.
                    if let Node::ScriptBlock {
                        begin_block,
                        process_block,
                        end_block,
                        clean_block,
                        ..
                    } = &ast[script]
                        && (begin_block.is_some()
                            || clean_block.is_some()
                            || process_block.is_some() && end_block.is_some())
                    {
                        // The producer can be a function or an earlier stage.
                        // Stop the whole offending pipeline, then resume its caller.
                        scopes.truncate(owner + 1);
                        scopes[owner].fail_pipeline();
                        let error = Error::Invocation {
                            span: ast.span(script),
                            id: "InvalidOperation,Microsoft.PowerShell.Commands.ForEachObjectCommand",
                            message: "The script block cannot be invoked because it contains more than one clause. The Invoke() method can only be used on script blocks that contain a single clause.".into(),
                        };
                        if let Some(event) = commands::runtime_error(&scopes, &frame, error)?
                            && emit(&frame, event).is_break()
                        {
                            return Ok(ControlFlow::Break(()));
                        }
                        continue;
                    }
                    let mut consumer = block(ast, script, tail)?;
                    consumer.caller = Some(owner);
                    consumer.shared = Some(scopes[owner].shared.unwrap_or(owner));
                    consumer.variables.insert("_".into(), value);
                    scopes.push(consumer);
                }
                None => {
                    streaming = stable;
                    let record = frame.retain(value).expect("frame output");
                    if emit(&frame, Event::Success(record)).is_break() {
                        return Ok(ControlFlow::Break(()));
                    }
                }
            }
            continue;
        }
        if let Some(code) = scope.exit {
            if let Some(pending) = release_collectors(&mut scopes, true) {
                scopes[top].pending = Some(pending);
                continue;
            }
            return Err(Error::Exit(code));
        }
        if let Some(Assignment {
            completion: Completion::Return,
            ..
        }) = &scope.assignment
        {
            finish_return(&mut scopes);
            continue;
        }
        if let Some(Assignment {
            completion: Completion::Store(targets),
            mut outputs,
            ..
        }) = scope.assignment.take()
        {
            let value = match outputs.len() {
                0 => Value::AutomationNull,
                1 => outputs.pop().unwrap(),
                _ => {
                    limits::heap_slot(&frame, ast.span(ast.root()))?;
                    Value::Object(frame.array(outputs).expect("pipeline values"))
                }
            };
            if let Err(e) = store(ast, &mut scopes, &mut frame, targets, value)
                && let Some(event) = commands::runtime_error(&scopes, &frame, e)?
                && emit(&frame, event).is_break()
            {
                return Ok(ControlFlow::Break(()));
            }
            continue;
        }
        let begin = scope.begin.take();
        if let Some(process) = begin.or(scope.process) {
            let value = if begin.is_some() {
                None
            } else if top == 0 {
                inputs
                    .next()
                    .map(|s| {
                        limits::text(&frame, s, ast.span(process))?;
                        if metered {
                            limits::heap(
                                &frame,
                                limits::text_bytes(s.encode_utf16().count())
                                    .max(s.len().saturating_add(2 * size_of::<usize>())),
                                ast.span(process),
                            )?;
                        }
                        Ok(Value::String(s.as_str().into()))
                    })
                    .transpose()?
            } else if scope.function.is_some() {
                // A direct call enters process once without a pipeline item.
                // Writes in begin cannot supply the process input.
                None
            } else {
                scope
                    .references
                    .borrow()
                    .get("_")
                    .and_then(|h| frame.reference_value(*h).ok())
                    .or_else(|| scope.variables.get("_"))
                    .cloned()
            };
            if begin.is_some()
                || value.is_some()
                || (top == 0 && std::mem::take(&mut empty_process))
                || top != 0
            {
                let Node::NamedBlock {
                    statements,
                    traps: None,
                    ..
                } = &ast[process]
                else {
                    return Err(Error::Unsupported(ast.span(process)));
                };
                let value = value.unwrap_or(Value::Null);
                let consumer = Scope {
                    branches: Vec::new(),
                    remaining: statements,
                    begin: None,
                    function: None,
                    assignment: None,
                    deferred_event: None,
                    exit: None,
                    variables: HashMap::new(),
                    references: Default::default(),
                    functions: HashMap::new(),
                    caller: Some(top),
                    shared: Some(scope.shared.unwrap_or(top)),
                    item_owner: Some(top),
                    pending: None,
                    stages: scope.stages.clone(),
                    process: None,
                };
                if begin.is_none() {
                    if top != 0 {
                        scope.process = None;
                    }
                    set_variable(scope, &mut frame, "_".into(), value);
                }
                scopes.push(consumer);
                continue;
            }
            scope.process = None;
        }
        let Some((&id, rest)) = scope.remaining.split_first() else {
            if let Some(resume) = scope.branches.pop() {
                scope.remaining = resume.rest;
                if let Some((stages, assignment)) = resume.capture {
                    scope.stages = stages;
                    scope.assignment = Some(assignment);
                }
                continue;
            }
            scopes.pop();
            continue;
        };
        scopes[top].remaining = rest;
        let event = match step(ast, &mut scopes, &mut frame, id) {
            Ok(None) => continue,
            Ok(Some(e)) => e,
            Err(e) => match commands::runtime_error(&scopes, &frame, e)? {
                Some(event) => event,
                None => continue,
            },
        };
        if emit(&frame, event).is_break() {
            return Ok(ControlFlow::Break(()));
        }
    }
    Ok(ControlFlow::Continue(()))
}

/// Invoke a member kept alive by the host after its producing script returned.
/// Object arguments must belong to this session. A void return is distinct
/// from a retained null. No command text is parsed or generated.
pub fn invoke_bound(
    session: &mut Session,
    member: &Retained,
    arguments: &[Value],
) -> Result<Option<Retained>, Error> {
    session.with_culture(|session| invoke_scoped(session, member, arguments))
}

fn invoke_scoped(
    session: &mut Session,
    member: &Retained,
    arguments: &[Value],
) -> Result<Option<Retained>, Error> {
    let span = Span::new(0, 0);
    let Value::Object(handle) = *member.value() else {
        return Err(Error::ExpectedMember);
    };
    if !matches!(session.inspect(handle), Ok(Object::Member(_)))
        && !matches!(session.inspect(handle), Ok(Object::Managed(m)) if m.receiver().is_some())
    {
        return Err(Error::ExpectedMember);
    }
    for arg in arguments {
        if let Value::Object(h) = arg {
            session
                .inspect(*h)
                .map_err(|_| Error::InvalidArgumentHandle)?;
        }
    }
    // A caller may have released retained values or changed the limit.
    // Object arguments can be raw handles, so protect those during collection.
    let mut frame = session.frame();
    if frame.execution_limits().heap_bytes.is_some() {
        frame
            .collect(arguments)
            .map_err(|_| Error::InvalidArgumentHandle)?;
        let mut usage = pwsh_runtime::HeapUsage::default();
        usage.values(arguments);
        frame.replace_execution_heap(usage);
        limits::heap(&frame, 0, span)?;
    }
    for arg in arguments {
        limits::per_value(&frame, arg, span)?;
    }
    let value = members::invoke(
        &mut frame,
        member.value().clone(),
        "Invoke",
        arguments,
        span,
    )?;
    if let Some(v) = &value {
        limits::value(&frame, v, span)?;
    } else {
        limits::heap(&frame, 0, span)?;
    }
    Ok(value.map(|value| {
        frame
            .retain(value)
            .expect("bound member produced a session value")
    }))
}
