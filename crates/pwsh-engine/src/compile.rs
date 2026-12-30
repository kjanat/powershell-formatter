//! Lower syntax once. Instruction addresses double as source-map keys.
//! Neither the constant pool nor the program may contain session handles.
use super::*;
use pwsh_ast::Ast;
use pwsh_ast::ParseResult;
use std::ops::Deref;

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Relation {
    Eq,
    Ne,
    Lt,
    Le,
    Gt,
    Ge,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Binary {
    Add,
    Subtract,
    Multiply,
    Divide,
    Remainder,
    Range,
    Compare(Relation, bool),
}

impl Binary {
    fn decode(kind: &str) -> Option<Self> {
        use Relation::*;
        Some(match kind {
            "Plus" => Self::Add,
            "Minus" => Self::Subtract,
            "Multiply" => Self::Multiply,
            "Divide" => Self::Divide,
            "Rem" => Self::Remainder,
            "DotDot" => Self::Range,
            "Ieq" | "Ceq" => Self::Compare(Eq, kind == "Ieq"),
            "Ine" | "Cne" => Self::Compare(Ne, kind == "Ine"),
            "Ilt" | "Clt" => Self::Compare(Lt, kind == "Ilt"),
            "Ile" | "Cle" => Self::Compare(Le, kind == "Ile"),
            "Igt" | "Cgt" => Self::Compare(Gt, kind == "Igt"),
            "Ige" | "Cge" => Self::Compare(Ge, kind == "Ige"),
            _ => return None,
        })
    }
}

#[derive(Clone, Copy)]
pub(super) enum Unary {
    Plus,
    Minus,
    Not,
}

pub(super) enum Op {
    Constant(usize),
    Load(Box<str>),
    Forward(NodeId),
    Unary(Unary, NodeId),
    Binary(Binary, NodeId, NodeId),
    Assign(NodeId, NodeId),
    Branch(Box<[pwsh_ast::Clause]>, Option<NodeId>),
    Return(Option<NodeId>),
    Exit(Option<NodeId>),
    Throw(Option<NodeId>),
    Unsupported(Span),
    // Existing command, member, type and aggregate adapters use the rich
    // node payload while evaluating their operands through this program.
    Adapter,
}

pub(super) struct Program {
    tree: Ast,
    code: Box<[Op]>,
    pub(super) constants: Box<[Value]>,
}

impl Deref for Program {
    type Target = Ast;
    fn deref(&self) -> &Ast {
        &self.tree
    }
}

impl Program {
    pub(super) fn op(&self, id: NodeId) -> &Op {
        &self.code[id.index()]
    }
}

fn lower(tree: &Ast, id: NodeId, node: &Node, pool: &mut Vec<Value>) -> Op {
    let mut constant = |value| {
        pool.push(value);
        Op::Constant(pool.len() - 1)
    };
    match node {
        Node::ConstantExpression { value } => match data::constant(value, tree.span(id)) {
            Ok(value) => constant(value),
            Err(_) => Op::Unsupported(tree.span(id)),
        },
        Node::StringConstantExpression { value, .. } => {
            constant(Value::String(value.as_str().into()))
        }
        Node::VariableExpression {
            variable_path,
            splatted: false,
        } if !variable_path.contains(':') => Op::Load(variable_key(variable_path).into()),
        Node::VariableExpression { .. } => Op::Unsupported(tree.span(id)),
        Node::Pipeline {
            pipeline_elements,
            background: false,
        } if pipeline_elements.len() == 1 => Op::Forward(pipeline_elements[0]),
        Node::Pipeline {
            background: true, ..
        } => Op::Unsupported(tree.span(id)),
        Node::CommandExpression {
            expression,
            redirections,
        } if redirections.is_empty() => Op::Forward(*expression),
        Node::ParenExpression { pipeline } => Op::Forward(*pipeline),
        Node::BinaryExpression {
            left,
            right,
            operator,
            ..
        } => match Binary::decode(&operator.kind) {
            Some(op) => Op::Binary(op, *left, *right),
            None => Op::Unsupported(operator.extent),
        },
        Node::UnaryExpression {
            operator, child, ..
        } => match operator.kind.as_str() {
            "Plus" => Op::Unary(Unary::Plus, *child),
            "Minus" => Op::Unary(Unary::Minus, *child),
            "Not" | "Exclaim" => Op::Unary(Unary::Not, *child),
            _ => Op::Unsupported(operator.extent),
        },
        Node::AssignmentStatement {
            left,
            right,
            operator,
            ..
        } => {
            if operator.kind == "Equals" {
                Op::Assign(*left, *right)
            } else {
                Op::Unsupported(operator.extent)
            }
        }
        Node::IfStatement {
            clauses,
            else_clause,
        } => Op::Branch(clauses.as_slice().into(), *else_clause),
        Node::ReturnStatement { pipeline } => Op::Return(*pipeline),
        Node::ExitStatement { pipeline } => Op::Exit(*pipeline),
        Node::ThrowStatement { pipeline, .. } => Op::Throw(*pipeline),
        _ => Op::Adapter,
    }
}

/// A reusable program owning the source and its syntax tree. Each invocation
/// creates fresh variables and mutable objects in the supplied session.
pub struct CompiledScript(Program);

/// Consume a parse result without reading tokens or parsing the source again.
/// Reject recovery nodes anywhere, even in code that would never execute.
/// Unsupported operations are reported only when reached.
pub fn compile(parsed: ParseResult) -> Result<CompiledScript, Error> {
    if let Some(error) = parsed.errors.first() {
        return Err(Error::Parse(error.span));
    }
    let tree = parsed.ast;
    let mut code = Vec::with_capacity(tree.nodes().len());
    let mut constants = Vec::new();
    for (id, node) in tree.nodes() {
        if matches!(
            node,
            Node::ErrorStatement { .. } | Node::ErrorExpression { .. }
        ) {
            return Err(Error::Parse(tree.span(id)));
        }
        code.push(lower(&tree, id, node, &mut constants));
    }
    Ok(CompiledScript(Program {
        tree,
        code: code.into_boxed_slice(),
        constants: constants.into_boxed_slice(),
    }))
}

impl CompiledScript {
    /// Parse with the runtime's identifier casing rules and compile once.
    pub fn parse(source: &str) -> Result<Self, Error> {
        Self::parse_with_limits(source, Default::default())
    }

    /// Apply the host's source budgets before lowering the tree.
    pub fn parse_with_limits(source: &str, limits: pwsh_ast::ParseLimits) -> Result<Self, Error> {
        let parsed =
            pwsh_ast::parse_with_options(source, Default::default(), ordinal_uppercase, limits)
                .map_err(|error| Error::ResourceLimit {
                    resource: super::Resource::Parse(error.resource),
                    limit: error.limit as u64,
                    span: error.span,
                })?;
        compile(parsed)
    }

    /// Original text for resolving diagnostic spans.
    pub fn source(&self) -> &str {
        self.0.source()
    }

    /// Emit typed records in order. Breaking the sink cancels all pending work.
    pub fn execute(
        &self,
        session: &mut Session,
        input: &[String],
        emit: impl FnMut(&Frame<'_>, Event) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, Error> {
        self.execute_until(session, input, || false, emit)
    }

    /// Also poll for cancellation before each statement and pipeline step,
    /// including steps which emit no record. Both cancellation paths return
    /// ControlFlow::Break and release the invocation's frame.
    pub fn execute_until(
        &self,
        session: &mut Session,
        input: &[String],
        cancelled: impl FnMut() -> bool,
        emit: impl FnMut(&Frame<'_>, Event) -> ControlFlow<()>,
    ) -> Result<ControlFlow<()>, Error> {
        session.with_culture(|session| execute_scoped(session, &self.0, input, cancelled, emit))
    }
}
