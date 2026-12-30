use crate::LineIndex;
use crate::Node;
use crate::NodeKind;
use crate::Position;
use crate::Span;
use crate::Token;
use std::num::NonZeroUsize;
use std::ops::ControlFlow;
use std::ops::Index;
use std::ops::Range;

/// An identity within one builder and its resulting tree. Do not mix trees.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NodeId(NonZeroUsize);

impl NodeId {
    /// Zero-based position in [Ast::nodes], local to this tree.
    pub fn index(self) -> usize {
        self.0.get() - 1
    }
}

struct Entry {
    node: Node,
    span: Span,
    parent: Option<NodeId>,
    children: Range<usize>,
}

/// A bottom-up arena builder. Children must already exist and may have
/// exactly one parent. This enforces tree topology, not grammar rules.
#[derive(Default)]
pub struct Builder {
    source: std::sync::Arc<str>,
    entries: Vec<Entry>,
    edges: Vec<NodeId>,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum BuildError {
    InvalidSpan(Span),
    UnknownNode(NodeId),
    AlreadyParented(NodeId),
    Disconnected(NodeId),
}

impl std::fmt::Display for BuildError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(f, "invalid syntax tree: {self:?}")
    }
}

impl std::error::Error for BuildError {}

impl Builder {
    pub fn new(source: impl Into<String>) -> Self {
        Self {
            source: source.into().into(),
            ..Self::default()
        }
    }

    pub(crate) fn for_parser(source: &str) -> Self {
        Self {
            source: source.into(),
            entries: Vec::new(),
            edges: Vec::new(),
        }
    }

    pub(crate) fn shared_source(&self) -> &std::sync::Arc<str> {
        &self.source
    }

    /// Reject invalid UTF-8 boundaries and conflicting edges before
    /// committing the node. A failed insertion leaves this builder usable.
    pub fn add(&mut self, span: Span, node: Node) -> Result<NodeId, BuildError> {
        if self.source.get(span.start..span.end).is_none() {
            return Err(BuildError::InvalidSpan(span));
        }
        let id = NodeId(NonZeroUsize::new(self.entries.len() + 1).unwrap());
        let start = self.edges.len();
        node.append_children(&mut self.edges);
        for i in start..self.edges.len() {
            let child = self.edges[i];
            let error = match self.entries.get_mut(child.index()) {
                None => BuildError::UnknownNode(child),
                Some(entry) if entry.parent.is_some() => BuildError::AlreadyParented(child),
                Some(entry) => {
                    entry.parent = Some(id);
                    continue;
                }
            };
            for previous in &self.edges[start..i] {
                self.entries[previous.index()].parent = None;
            }
            self.edges.truncate(start);
            return Err(error);
        }
        self.entries.push(Entry {
            node,
            span,
            parent: None,
            children: start..self.edges.len(),
        });
        Ok(id)
    }

    pub(crate) fn node(&self, id: NodeId) -> &Node {
        &self.entries[id.index()].node
    }

    pub(crate) fn span(&self, id: NodeId) -> Span {
        self.entries[id.index()].span
    }

    // The child scanner builds directly into the parent's arena so that
    // its NodeIds are stable even when a quote escape changes the source.
    pub(crate) fn swap_arena(&mut self, other: &mut Self) {
        std::mem::swap(&mut self.entries, &mut other.entries);
        std::mem::swap(&mut self.edges, &mut other.edges);
    }

    // Only the subtree from a decoded nested scan uses its local offsets.
    pub(crate) fn remap(&mut self, mark: usize, map: impl Fn(Span) -> Span) {
        use Node::*;
        for entry in &mut self.entries[mark..] {
            if entry.span != Span::default() {
                entry.span = map(entry.span);
            }
            match &mut entry.node {
                TypeExpression { type_name }
                | TypeConstraint { type_name }
                | Attribute { type_name, .. } => type_name.remap(&map),
                InvokeMemberExpression {
                    generic_type_arguments: Some(args),
                    ..
                }
                | BaseCtorInvokeMemberExpression {
                    generic_type_arguments: Some(args),
                    ..
                } => {
                    for arg in args {
                        arg.remap(&map)
                    }
                }
                CommandParameter { error_position, .. } => *error_position = map(*error_position),
                BinaryExpression {
                    operator,
                    error_position,
                    ..
                }
                | AssignmentStatement {
                    operator,
                    error_position,
                    ..
                } => {
                    *error_position = map(*error_position);
                    operator.extent = map(operator.extent);
                }
                PipelineChain { operator, .. }
                | UnaryExpression { operator, .. }
                | BlockStatement { kind: operator, .. } => operator.extent = map(operator.extent),
                ErrorStatement { kind, flags, .. } => {
                    if let Some(t) = kind {
                        t.extent = map(t.extent)
                    }
                    for f in flags.iter_mut().flatten() {
                        f.token.extent = map(f.token.extent)
                    }
                }
                _ => {}
            }
        }
    }

    pub(crate) fn checkpoint(&self) -> usize {
        self.entries.len()
    }

    /// Undo a discarded production, including links to earlier children.
    pub(crate) fn rewind(&mut self, mark: usize) {
        if let Some(first) = self.entries.get(mark) {
            for child in self.edges.drain(first.children.start..) {
                self.entries[child.index()].parent = None;
            }
            self.entries.truncate(mark);
        }
    }

    pub fn finish(self, root: NodeId) -> Result<Ast, BuildError> {
        let tokens = pwsh_parser::tokenize(&self.source).tokens;
        self.finish_with_tokens(root, tokens)
    }

    pub(crate) fn finish_with_tokens(
        self,
        root: NodeId,
        tokens: Vec<Token>,
    ) -> Result<Ast, BuildError> {
        let entry = self
            .entries
            .get(root.index())
            .ok_or(BuildError::UnknownNode(root))?;
        if entry.parent.is_some() {
            return Err(BuildError::AlreadyParented(root));
        }
        for (index, entry) in self.entries.iter().enumerate() {
            if index != root.index() && entry.parent.is_none() {
                return Err(BuildError::Disconnected(NodeId(
                    NonZeroUsize::new(index + 1).unwrap(),
                )));
            }
        }
        Ok(Ast {
            lines: LineIndex::new(&self.source),
            tokens,
            source: self.source,
            entries: self.entries,
            edges: self.edges,
            root,
        })
    }
}

/// Immutable tree with lossless formatter tokens, including all trivia.
/// Index by NodeId for typed access. Ownership is flat even at extreme depths.
pub struct Ast {
    source: std::sync::Arc<str>,
    tokens: Vec<Token>,
    lines: LineIndex,
    entries: Vec<Entry>,
    edges: Vec<NodeId>,
    root: NodeId,
}

impl Index<NodeId> for Ast {
    type Output = Node;
    fn index(&self, id: NodeId) -> &Node {
        &self.entries[id.index()].node
    }
}

impl Ast {
    pub fn root(&self) -> NodeId {
        self.root
    }

    /// All nodes in arena order, including nested script blocks. Each child
    /// precedes its parent, allowing dense side tables indexed by [NodeId::index].
    pub fn nodes(&self) -> impl ExactSizeIterator<Item = (NodeId, &Node)> {
        self.entries
            .iter()
            .enumerate()
            .map(|(i, entry)| (NodeId(NonZeroUsize::new(i + 1).unwrap()), &entry.node))
    }

    pub fn source(&self) -> &str {
        &self.source
    }

    pub fn tokens(&self) -> &[Token] {
        &self.tokens
    }

    pub fn line_index(&self) -> &LineIndex {
        &self.lines
    }

    pub fn span(&self, id: NodeId) -> Span {
        self.entries[id.index()].span
    }

    pub fn text(&self, id: NodeId) -> &str {
        self.span(id).text(&self.source)
    }

    /// One-based line and UTF-16 column for both ends of a half-open span.
    pub fn positions(&self, id: NodeId) -> (Position, Position) {
        let span = self.span(id);
        (
            self.lines.position(&self.source, span.start),
            self.lines.position(&self.source, span.end),
        )
    }

    /// All structural children, including fields PowerShell does not visit.
    pub fn children(&self, id: NodeId) -> &[NodeId] {
        &self.edges[self.entries[id.index()].children.clone()]
    }

    pub fn parent(&self, id: NodeId) -> Option<NodeId> {
        self.entries[id.index()].parent
    }

    /// Starts with the direct parent and ends with the root.
    pub fn ancestors(&self, id: NodeId) -> impl Iterator<Item = NodeId> + '_ {
        std::iter::successors(self.parent(id), |&parent| self.parent(parent))
    }

    /// Depth-first pre-order matching PowerShell's AstVisitor2. Return the
    /// stopping ID. Use [Self::children] to inspect unvisited structural edges.
    pub fn visit(
        &self,
        start: NodeId,
        nested: Nested,
        mut visitor: impl FnMut(NodeId, &Node) -> Visit,
    ) -> ControlFlow<NodeId> {
        let mut pending = vec![start];
        while let Some(id) = pending.pop() {
            let node = &self[id];
            match visitor(id, node) {
                Visit::Stop => return ControlFlow::Break(id),
                Visit::Skip => continue,
                Visit::Continue => {}
            }
            if nested == Nested::Skip
                && matches!(
                    node.kind(),
                    NodeKind::FunctionDefinition
                        | NodeKind::TrapStatement
                        | NodeKind::ScriptBlockExpression
                )
            {
                continue;
            }
            // These fields have parents but are omitted by InternalVisit in ast.cs.
            let children = self.children(id);
            let visited = match node {
                Node::DataStatement { body, .. } => std::slice::from_ref(body),
                Node::ForEachStatement {
                    throttle_limit: Some(_),
                    ..
                } => &children[1..],
                _ => children,
            };
            pending.extend(visited.iter().rev());
        }
        ControlFlow::Continue(())
    }

    /// Match PowerShell's Ast.Find, including the starting node.
    /// AstSearcher inherits the default base-constructor callback, so it
    /// searches the arguments and receiver without testing the call itself.
    pub fn find(
        &self,
        start: NodeId,
        nested: Nested,
        mut predicate: impl FnMut(&Node) -> bool,
    ) -> Option<NodeId> {
        self.visit(start, nested, |_, node| {
            if node.kind() != NodeKind::BaseCtorInvokeMemberExpression && predicate(node) {
                Visit::Stop
            } else {
                Visit::Continue
            }
        })
        .break_value()
    }
}

/// PowerShell's searchNestedScriptBlocks option. With [Nested::Skip], visit
/// functions, traps and script block expressions without entering their children.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Nested {
    Enter,
    Skip,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Visit {
    Continue,
    /// Omit this node's children but continue with its siblings.
    Skip,
    /// End the entire traversal immediately.
    Stop,
}

#[cfg(kani)]
mod proofs;
