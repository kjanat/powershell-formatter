//! PowerShell 7.7.1 node and supporting data types.

use crate::{NodeId, Span};
use bitflags::bitflags;

/// Type spelling and resolution-independent information for an ITypeName.
/// Parsed paths contain at most 64 type names, including the leaf.
/// Manually built types have no depth limit. Their destruction is iterative,
/// but derived Clone and Debug still recurse through components.
#[derive(Debug, Clone)]
pub struct TypeName {
    pub extent: Span,
    pub name: String,
    pub full_name: String,
    pub assembly_name: Option<String>,
    pub is_generic: bool,
    pub array_rank: Option<usize>,
    /// The type before the final array or generic suffix, and its arguments.
    pub components: Option<Box<TypeComponents>>,
}

#[derive(Debug, Clone)]
pub struct TypeComponents {
    pub base: TypeName,
    pub arguments: Vec<TypeName>,
}

impl Drop for TypeComponents {
    fn drop(&mut self) {
        // Builder accepts arbitrary metadata, including on rejected nodes.
        // Detach every owning edge before dropping the box that contains it.
        let mut pending = Vec::new();
        pending.extend(self.take_children());
        while let Some(mut parts) = pending.pop() {
            pending.extend(parts.take_children());
        }
    }
}

impl TypeComponents {
    fn take_children(&mut self) -> impl Iterator<Item = Box<Self>> {
        std::iter::once(&mut self.base)
            .chain(&mut self.arguments)
            .filter_map(|ty| ty.components.take())
    }
}

impl TypeName {
    pub(crate) fn remap(&mut self, map: &impl Fn(Span) -> Span) {
        self.extent = map(self.extent);
        if let Some(parts) = &mut self.components {
            parts.base.remap(map);
            for arg in &mut parts.arguments {
                arg.remap(map);
            }
        }
    }
}

#[derive(Debug, Clone, Default)]
pub struct ScriptRequirements {
    pub application_id: Option<String>,
    pub ps_version: Option<String>,
    pub ps_editions: Vec<String>,
    pub modules: Vec<ModuleSpecification>,
    pub assemblies: Vec<String>,
    pub elevation_required: bool,
}

#[derive(Debug, Clone)]
pub struct ModuleSpecification {
    pub name: String,
    pub guid: Option<String>,
    pub minimum_version: Option<String>,
    pub maximum_version: Option<String>,
    pub required_version: Option<String>,
}

/// Reference type and invariant value, e.g. System.Int32 and "42".
/// The enclosing node's span preserves the original literal spelling.
#[derive(Debug, Clone)]
pub struct Constant {
    pub type_name: String,
    pub value: String,
}

/// A PowerShell TokenKind name and location. The formatter's TokenKind
/// groups several operators that must stay distinct here.
#[derive(Debug, Clone)]
pub struct SyntaxToken {
    pub kind: String,
    pub extent: Span,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BlockKind {
    Begin,
    Process,
    End,
    Clean,
    DynamicParam,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UsingKind {
    Assembly,
    Command,
    Module,
    Namespace,
    Type,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConfigurationType {
    Resource,
    Meta,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum StringConstantType {
    SingleQuoted,
    SingleQuotedHereString,
    DoubleQuoted,
    DoubleQuotedHereString,
    BareWord,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum RedirectionStream {
    All,
    Output,
    Error,
    Warning,
    Verbose,
    Debug,
    Information,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum InvocationOperator {
    Unknown,
    Dot,
    Ampersand,
}

bitflags! {
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct TypeAttributes: u8 {
        const CLASS = 1;
        const INTERFACE = 2;
        const ENUM = 4;
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct MemberAttributes: u8 {
        const PUBLIC = 1;
        const PRIVATE = 2;
        const STATIC = 16;
        const LITERAL = 32;
        const HIDDEN = 64;
    }
    #[derive(Debug, Clone, Copy, PartialEq, Eq)]
    pub struct SwitchFlags: u8 {
        const FILE = 1;
        const REGEX = 2;
        const WILDCARD = 4;
        const EXACT = 8;
        const CASE_SENSITIVE = 16;
        const PARALLEL = 32;
    }
}

#[derive(Debug, Clone)]
pub struct Clause {
    pub condition: NodeId,
    pub body: NodeId,
}
#[derive(Debug, Clone)]
pub struct KeyValue {
    pub key: NodeId,
    pub value: NodeId,
}
#[derive(Debug, Clone)]
pub struct ErrorFlag {
    pub name: String,
    pub token: SyntaxToken,
    pub argument: Option<NodeId>,
}

// Each variant declares child roles in traversal order inside braces,
// followed by optional scalar metadata in parentheses. Generate the kind
// inventory and edge collection together to avoid a second hand-written map.
macro_rules! nodes {
    ($($kind:ident { $($child:ident: $ty:ty),* $(,)? }
        $( ( $($field:ident: $scalar:ty),* $(,)? ) )? ),* $(,)?) => {
        /// One variant for each public concrete PowerShell AST class.
        #[derive(Debug, Clone)]
        pub enum Node {
            $($kind { $($child: $ty,)* $( $($field: $scalar,)* )? },)*
        }

        #[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
        pub enum NodeKind { $($kind,)* }

        impl NodeKind {
            pub const ALL: &'static [Self] = &[$(Self::$kind,)*];

            /// Pinned reference class name, including the Ast suffix.
            pub const fn name(self) -> &'static str {
                match self { $(Self::$kind => concat!(stringify!($kind), "Ast"),)* }
            }
        }

        impl Node {
            pub const fn kind(&self) -> NodeKind {
                match self { $(Self::$kind { .. } => NodeKind::$kind,)* }
            }

            // Reconstruct only topology for differential tests. Keep the mapping
            // exhaustive without maintaining a second list of variants.
            #[cfg(test)]
            pub(crate) fn from_audit(kind: &str, roles: &mut crate::audit::Roles) -> Self {
                match kind {
                    $(concat!(stringify!($kind), "Ast") => Self::$kind {
                        $($child: roles.take(stringify!($child)),)*
                        $($($field: crate::audit::Placeholder::placeholder(),)*)?
                    },)*
                    _ => panic!("unknown PowerShell node {kind}"),
                }
            }

            pub(crate) fn append_children(&self, out: &mut Vec<NodeId>) {
                match self {
                    $(Self::$kind { $($child,)* .. } => { $( $child.append_to(out); )* },)*
                }
            }
        }
    };
}

nodes! {
    ErrorStatement {
        nested_ast: Option<Vec<NodeId>>, flags: Option<Vec<ErrorFlag>>,
        conditions: Option<Vec<NodeId>>, bodies: Option<Vec<NodeId>>,
    } (kind: Option<SyntaxToken>),
    ErrorExpression { nested_ast: Option<Vec<NodeId>> },
    ScriptBlock {
        using_statements: Vec<NodeId>, attributes: Vec<NodeId>, param_block: Option<NodeId>,
        dynamic_param_block: Option<NodeId>, begin_block: Option<NodeId>,
        process_block: Option<NodeId>, end_block: Option<NodeId>, clean_block: Option<NodeId>,
    } (requirements: Option<Box<ScriptRequirements>>),
    ParamBlock { attributes: Vec<NodeId>, parameters: Vec<NodeId> },
    NamedBlock { traps: Option<Vec<NodeId>>, statements: Vec<NodeId> } (
        block_kind: BlockKind, unnamed: bool,
    ),
    NamedAttributeArgument { argument: NodeId } (argument_name: String, expression_omitted: bool),
    Attribute { positional_arguments: Vec<NodeId>, named_arguments: Vec<NodeId> } (type_name: TypeName),
    TypeConstraint {} (type_name: TypeName),
    Parameter { attributes: Vec<NodeId>, name: NodeId, default_value: Option<NodeId> },
    StatementBlock { traps: Option<Vec<NodeId>>, statements: Vec<NodeId> },
    TypeDefinition { attributes: Vec<NodeId>, base_types: Vec<NodeId>, members: Vec<NodeId> } (
        name: String, type_attributes: TypeAttributes,
    ),
    UsingStatement { name: Option<NodeId>, module_specification: Option<NodeId>, alias: Option<NodeId> } (
        using_kind: UsingKind,
    ),
    PropertyMember { property_type: Option<NodeId>, attributes: Vec<NodeId>, initial_value: Option<NodeId> } (
        name: String, property_attributes: MemberAttributes,
    ),
    FunctionMember {
        attributes: Vec<NodeId>, return_type: Option<NodeId>, definition: NodeId,
    } (name: String, method_attributes: MemberAttributes, is_constructor: bool),
    FunctionDefinition { parameters: Option<Vec<NodeId>>, body: NodeId } (
        name: String, is_filter: bool, is_workflow: bool,
    ),
    IfStatement { clauses: Vec<Clause>, else_clause: Option<NodeId> },
    DataStatement { commands_allowed: Vec<NodeId>, body: NodeId } (variable: Option<String>),
    ForEachStatement { throttle_limit: Option<NodeId>, variable: NodeId, condition: NodeId, body: NodeId } (
        label: Option<String>, parallel: bool,
    ),
    ForStatement {
        initializer: Option<NodeId>, condition: Option<NodeId>, iterator: Option<NodeId>, body: NodeId,
    } (label: Option<String>),
    DoWhileStatement { condition: NodeId, body: NodeId } (label: Option<String>),
    DoUntilStatement { condition: NodeId, body: NodeId } (label: Option<String>),
    WhileStatement { condition: NodeId, body: NodeId } (label: Option<String>),
    SwitchStatement { condition: NodeId, clauses: Vec<Clause>, default: Option<NodeId> } (
        label: Option<String>, flags: SwitchFlags,
    ),
    CatchClause { catch_types: Vec<NodeId>, body: NodeId } (is_catch_all: bool),
    TryStatement { body: NodeId, catch_clauses: Vec<NodeId>, finally: Option<NodeId> },
    TrapStatement { trap_type: Option<NodeId>, body: NodeId },
    BreakStatement { label: Option<NodeId> },
    ContinueStatement { label: Option<NodeId> },
    ReturnStatement { pipeline: Option<NodeId> },
    ExitStatement { pipeline: Option<NodeId> },
    ThrowStatement { pipeline: Option<NodeId> } (is_rethrow: bool),
    PipelineChain { lhs_pipeline_chain: NodeId, rhs_pipeline: NodeId } (
        operator: SyntaxToken, background: bool,
    ),
    Pipeline { pipeline_elements: Vec<NodeId> } (background: bool),
    CommandParameter { argument: Option<NodeId> } (parameter_name: String, error_position: Span),
    Command { command_elements: Vec<NodeId>, redirections: Vec<NodeId> } (
        invocation_operator: InvocationOperator, defining_keyword: Option<String>,
    ),
    CommandExpression { expression: NodeId, redirections: Vec<NodeId> },
    MergingRedirection {} (from_stream: RedirectionStream, to_stream: RedirectionStream),
    FileRedirection { location: NodeId } (from_stream: RedirectionStream, append: bool),
    AssignmentStatement { left: NodeId, right: NodeId } (operator: SyntaxToken, error_position: Span),
    ConfigurationDefinition { instance_name: NodeId, body: NodeId } (configuration_type: ConfigurationType),
    DynamicKeywordStatement { command_elements: Vec<NodeId> },
    TernaryExpression { condition: NodeId, if_true: NodeId, if_false: NodeId },
    BinaryExpression { left: NodeId, right: NodeId } (operator: SyntaxToken, error_position: Span),
    UnaryExpression { child: NodeId } (operator: SyntaxToken),
    BlockStatement { body: NodeId } (kind: SyntaxToken),
    AttributedExpression { attribute: NodeId, child: NodeId },
    ConvertExpression { type_constraint: NodeId, child: NodeId },
    MemberExpression { expression: NodeId, member: NodeId } (is_static: bool, null_conditional: bool),
    InvokeMemberExpression { expression: NodeId, member: NodeId, arguments: Option<Vec<NodeId>> } (
        generic_type_arguments: Option<Vec<TypeName>>, is_static: bool, null_conditional: bool,
    ),
    BaseCtorInvokeMemberExpression { expression: NodeId, member: NodeId, arguments: Option<Vec<NodeId>> } (
        generic_type_arguments: Option<Vec<TypeName>>, is_static: bool, null_conditional: bool,
    ),
    TypeExpression {} (type_name: TypeName),
    VariableExpression {} (variable_path: String, splatted: bool),
    ConstantExpression {} (value: Constant),
    StringConstantExpression {} (value: String, string_constant_type: StringConstantType),
    ExpandableStringExpression { nested_expressions: Vec<NodeId> } (
        value: String, string_constant_type: StringConstantType,
        // UTF-8 byte ranges in Value, before, between and after the substitutions.
        literal_segments: Vec<std::ops::Range<usize>>,
    ),
    ScriptBlockExpression { script_block: NodeId },
    ArrayLiteral { elements: Vec<NodeId> },
    Hashtable { key_value_pairs: Vec<KeyValue> },
    ArrayExpression { sub_expression: NodeId },
    ParenExpression { pipeline: NodeId },
    SubExpression { sub_expression: NodeId },
    UsingExpression { sub_expression: NodeId },
    IndexExpression { target: NodeId, index: NodeId } (null_conditional: bool),
}

trait Children {
    fn append_to(&self, out: &mut Vec<NodeId>);
}

impl Children for NodeId {
    fn append_to(&self, out: &mut Vec<NodeId>) {
        out.push(*self);
    }
}

impl<T: Children> Children for Option<T> {
    fn append_to(&self, out: &mut Vec<NodeId>) {
        if let Some(value) = self {
            value.append_to(out);
        }
    }
}

impl<T: Children> Children for Vec<T> {
    fn append_to(&self, out: &mut Vec<NodeId>) {
        for value in self {
            value.append_to(out);
        }
    }
}

impl Children for Clause {
    fn append_to(&self, out: &mut Vec<NodeId>) {
        out.extend([self.condition, self.body]);
    }
}

impl Children for KeyValue {
    fn append_to(&self, out: &mut Vec<NodeId>) {
        out.extend([self.key, self.value]);
    }
}

impl Children for ErrorFlag {
    fn append_to(&self, out: &mut Vec<NodeId>) {
        self.argument.append_to(out);
    }
}
