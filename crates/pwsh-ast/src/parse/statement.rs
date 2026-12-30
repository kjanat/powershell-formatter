//! Statement boundaries needed by expression lists, script blocks and hash
//! values. Each production leaves the next separator to its caller.
use super::K;
use super::Mode;
use super::Node;
use super::NodeId;
use super::Op;
use super::Parser;
use super::Span;
use crate::Clause;
use crate::KeyValue;
use crate::Keyword;

impl Parser<'_> {
    pub(super) fn newlines_before(&mut self, kind: K) {
        if self.kind() != Some(K::Newline) {
            return;
        }
        self.input.checkpoint();
        self.newlines();
        if self.kind() == Some(kind) {
            self.input.commit()
        } else {
            self.input.rewind()
        }
    }

    pub(super) fn separators(&mut self) {
        while matches!(self.kind(), Some(K::Newline | K::Semicolon)) {
            self.input.advance();
        }
    }

    pub(super) async fn statements(
        &mut self,
        stop: Option<K>,
    ) -> (Span, Option<Vec<NodeId>>, Vec<NodeId>) {
        let mut traps = Vec::new();
        let mut extent: Option<Span> = None;
        let mut statements = Vec::new();
        loop {
            self.separators();
            let Some(k) = self.kind() else { break };
            if Some(k) == stop {
                break;
            }
            if k.is_close_delimiter() || matches!(k, K::AndAnd | K::OrOr) {
                if k.is_close_delimiter() && stop.is_some() {
                    break;
                }
                let t = self.input.advance().unwrap();
                self.error("UnexpectedToken", t.span);
                continue;
            }
            let start = self.input.position();
            let Some(mut statement) = self.try_statement(false).await else {
                if let Some(t) = self.input.peek()
                    && Some(t.kind) != stop
                {
                    self.error("UnexpectedToken", t.span);
                    self.input.advance();
                }
                continue;
            };
            let span = self.span(statement);
            extent = Some(extent.map_or(span, |s| s.join(&span)));
            if matches!(self.tree.node(statement), Node::TrapStatement { .. }) {
                traps.push(statement);
                continue;
            }
            statements.push(statement);
            // A closing statement block is itself a boundary, even on
            // the right of an assignment: $x = if ($a) { 1 } & cmd
            while let Node::AssignmentStatement { right, .. } = self.tree.node(statement) {
                statement = *right;
            }
            if matches!(
                self.tree.node(statement),
                Node::IfStatement { .. }
                    | Node::ErrorStatement { .. }
                    | Node::TypeDefinition { .. }
                    | Node::ConfigurationDefinition { .. }
                    | Node::BlockStatement { .. }
                    | Node::DataStatement { .. }
                    | Node::FunctionDefinition { .. }
                    | Node::DoWhileStatement { .. }
                    | Node::DoUntilStatement { .. }
                    | Node::WhileStatement { .. }
                    | Node::ForStatement { .. }
                    | Node::ForEachStatement { .. }
                    | Node::TryStatement { .. }
                    | Node::SwitchStatement { .. }
            ) {
                continue;
            }
            // A background job can be followed directly by a new statement.
            if self.input.position() > start
                && matches!(
                    self.input
                        .tokens()
                        .last()
                        .and_then(|t| t.operator(self.source)),
                    Some(Op::Ampersand | Op::AndAnd | Op::OrOr)
                )
            {
                continue;
            }
            if let Some(next) = self.input.peek()
                && Some(next.kind) != stop
                && !next.kind.is_close_delimiter()
                && !matches!(next.kind, K::Semicolon | K::Newline | K::AndAnd | K::OrOr)
            {
                self.error("UnexpectedToken", next.span);
                if self.input.position() == start {
                    self.input.advance();
                }
            }
        }
        (
            extent.unwrap_or_default(),
            (!traps.is_empty()).then_some(traps),
            statements,
        )
    }

    pub(super) async fn hashtable(&mut self, open: Span) -> NodeId {
        let mut key_value_pairs = Vec::new();
        let mut keys = std::collections::HashSet::new();
        loop {
            self.separators();
            self.input.set_mode(Mode::HashKey);
            let key = match self.kind() {
                None | Some(K::RCurly | K::RParen | K::RBracket) => break,
                Some(K::Generic | K::Identifier | K::Keyword(_)) => {
                    let key = self.input.advance().unwrap();
                    self.bareword(key).await
                }
                _ => self.unary().await,
            };
            // PowerShell checks literal keys by their string value at
            // parse time, so 1 and '1' collide even though their types differ.
            let literal = match self.tree.node(key) {
                Node::StringConstantExpression { value, .. } => Some(self.ordinal_key(value)),
                Node::ConstantExpression { value } => Some(self.ordinal_key(&value.value)),
                _ => None,
            };
            if let Some(value) = literal
                && !keys.insert(value)
            {
                self.semantic_error("DuplicateKeyInHashLiteral", self.span(key));
            }
            self.input.set_mode(Mode::ExprOperator);
            let value = if self.operator() == Some(Op::Equals) {
                self.input.advance();
                self.newlines();
                self.statement(false).await
            } else {
                self.hole("MissingEqualsInHashLiteral", self.input.position())
            };
            key_value_pairs.push(KeyValue { key, value });
            if !matches!(self.kind(), Some(K::Semicolon | K::Newline)) {
                break;
            }
        }
        let end = self.close(K::RCurly, "MissingEndCurlyBrace");
        self.add(open.join(&end), Node::Hashtable { key_value_pairs })
    }

    pub(super) async fn block(&mut self) -> NodeId {
        self.newlines();
        let Some(open) = self.take(K::LCurly) else {
            let at = self.missing("MissingStatementBlock", self.input.position());
            return self.add(
                at,
                Node::StatementBlock {
                    statements: vec![],
                    traps: None,
                },
            );
        };
        let (extent, traps, statements) = self.statements(Some(K::RCurly)).await;
        let end = self.block_end(open.span, extent);
        self.add(
            open.span.join(&end),
            Node::StatementBlock { statements, traps },
        )
    }

    fn partial_if(
        &mut self,
        span: Span,
        clauses: Vec<Clause>,
        condition: Option<NodeId>,
    ) -> NodeId {
        let children = clauses
            .into_iter()
            .flat_map(|c| [c.condition, c.body])
            .chain(condition)
            .collect();
        self.partial(span, children)
    }

    pub(super) async fn if_statement(&mut self) -> NodeId {
        let mut clauses = Vec::new();
        let begin = self.input.peek().unwrap().span;
        loop {
            let keyword = self.input.advance().unwrap();
            self.newlines_before(K::LParen);
            let Some(open) = self.take(K::LParen) else {
                self.missing("MissingOpenParenthesisInIfStatement", keyword.span.end);
                return self.partial_if(begin.join(&keyword.span), clauses, None);
            };
            self.newlines();
            let condition = if let Some(condition) = self.try_pipeline(false).await {
                condition
            } else {
                let span = self.missing("IfStatementMissingCondition", open.span.end);
                if self.kind() != Some(K::RParen) {
                    return self.partial_if(begin.join(&open.span), clauses, None);
                }
                self.partial(span, vec![])
            };
            let newline = self.kind() == Some(K::Newline);
            self.newlines();
            let Some(close) = self.take(K::RParen) else {
                if !newline
                    && let Some(next) = self.input.peek()
                    && !matches!(next.kind, K::Semicolon | K::RCurly | K::RBracket)
                {
                    self.error("UnexpectedToken", next.span);
                }
                self.expected_token("MissingEndParenthesisAfterStatement");
                return self.partial_if(
                    begin.join(&self.span(condition)),
                    clauses,
                    Some(condition),
                );
            };
            self.newlines_before(K::LCurly);
            if self.kind() != Some(K::LCurly) {
                self.errors.push(super::ParseError {
                    phase: super::DiagnosticPhase::Syntax,
                    id: "MissingStatementBlock",
                    span: close.span,
                    incomplete_input: self.input.peek().is_none(),
                    synthetic_eof: false,
                });
                return self.partial_if(begin.join(&close.span), clauses, Some(condition));
            }
            let body = self.block().await;
            clauses.push(Clause { condition, body });
            self.input.set_mode(Mode::StatementStart);
            self.newlines_before(K::Keyword(Keyword::ElseIf));
            if self.kind() == Some(K::Keyword(Keyword::ElseIf)) {
                continue;
            }
            self.newlines_before(K::Keyword(Keyword::Else));
            let mut else_clause = None;
            if let Some(t) = self.take(K::Keyword(Keyword::Else)) {
                self.newlines_before(K::LCurly);
                if self.kind() != Some(K::LCurly) {
                    self.missing("MissingStatementBlockAfterElse", t.span.end);
                    return self.partial_if(begin.join(&t.span), clauses, None);
                }
                else_clause = Some(self.block().await)
            }
            let end = self.span(else_clause.unwrap_or(body));
            return self.add(
                begin.join(&end),
                Node::IfStatement {
                    clauses,
                    else_clause,
                },
            );
        }
    }
}
