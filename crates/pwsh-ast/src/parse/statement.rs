//! Statement boundaries needed by expression lists, script blocks and hash
//! values. Each production leaves the next separator to its caller.
use super::{K, Mode, Node, NodeId, Op, Parser, Span};
use crate::{BlockKind, Clause, InvocationOperator, KeyValue, Keyword, OperatorKind};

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

    pub(super) fn script(&mut self, open: Option<Span>) -> NodeId {
        let statements = self.statements(open.map(|_| K::RCurly));
        let extent = match open {
            Some(s) if statements.is_empty() => Span::new(s.end, s.end),
            _ => self.range(&statements),
        };
        let block = self.add(
            extent,
            Node::NamedBlock {
                block_kind: BlockKind::End,
                unnamed: true,
                traps: None,
                statements,
            },
        );
        let span = if let Some(open) = open {
            open.join(&self.close(K::RCurly, "MissingEndCurlyBrace"))
        } else {
            Span::new(0, self.source.len())
        };
        self.add(
            span,
            Node::ScriptBlock {
                using_statements: vec![],
                attributes: vec![],
                param_block: None,
                dynamic_param_block: None,
                begin_block: None,
                process_block: None,
                end_block: Some(block),
                clean_block: None,
                requirements: None,
            },
        )
    }

    fn separators(&mut self) {
        while matches!(self.kind(), Some(K::Newline | K::Semicolon)) {
            self.input.advance();
        }
    }

    pub(super) fn statements(&mut self, stop: Option<K>) -> Vec<NodeId> {
        let mut statements = Vec::new();
        loop {
            self.separators();
            let Some(k) = self.kind() else { break };
            if Some(k) == stop {
                break;
            }
            if k.is_close_delimiter() {
                if stop.is_some() {
                    break;
                }
                let t = self.input.advance().unwrap();
                self.error("UnexpectedToken", t.span);
                continue;
            }
            let start = self.input.position();
            statements.push(self.statement(false));
            if let Some(next) = self.input.peek()
                && Some(next.kind) != stop
                && !matches!(next.kind, K::Semicolon | K::Newline)
            {
                self.error("UnexpectedToken", next.span);
                if self.input.position() == start {
                    self.input.advance();
                }
            }
        }
        statements
    }

    // Assignments associate right to left. A single RHS expression is a
    // CommandExpression, without the Pipeline wrapper of a standalone one.
    pub(super) fn statement(&mut self, rhs: bool) -> NodeId {
        self.input.set_mode(Mode::StatementStart);
        if self.kind() == Some(K::Keyword(Keyword::If)) {
            return self.nested(Self::if_statement);
        }
        let first = if matches!(self.kind(), Some(K::Generic | K::Identifier)) {
            self.command()
        } else {
            let expression = self.expression(true);
            if let Some(t) = self.take(K::Operator(OperatorKind::Assignment)) {
                self.check_target(
                    expression,
                    t.operator(self.source) == Some(Op::Equals),
                    false,
                );
                self.newlines();
                let right = self.nested(|p| p.statement(true));
                return self.add(
                    self.span(expression).join(&self.span(right)),
                    Node::AssignmentStatement {
                        left: expression,
                        right,
                        operator: self.syntax(t),
                        error_position: t.span,
                    },
                );
            }
            self.add(
                self.span(expression),
                Node::CommandExpression {
                    expression,
                    redirections: vec![],
                },
            )
        };
        if rhs
            && matches!(self.tree.node(first), Node::CommandExpression { .. })
            && self.kind() != Some(K::Pipe)
        {
            return first;
        }
        let mut pipeline_elements = vec![first];
        while self.take(K::Pipe).is_some() {
            self.newlines();
            self.input.set_mode(Mode::StatementStart);
            if !matches!(self.kind(), Some(K::Generic | K::Identifier)) {
                self.missing("EmptyPipeElement", self.input.position());
                break;
            }
            pipeline_elements.push(self.command());
        }
        self.add(
            self.range(&pipeline_elements),
            Node::Pipeline {
                pipeline_elements,
                background: false,
            },
        )
    }

    // Keep bare words and splatted arguments in command mode. A parenthesis
    // inside an argument enters the expression grammar again.
    fn command(&mut self) -> NodeId {
        let name = self.input.advance().unwrap();
        let mut command_elements = vec![self.bareword(name)];
        loop {
            self.input.set_mode(Mode::CommandArgs);
            let Some(t) = self.input.peek() else { break };
            let arg = match t.kind {
                K::Identifier | K::Generic => {
                    self.input.advance();
                    self.bareword(t)
                }
                K::Parameter => {
                    self.input.advance();
                    self.add(
                        t.span,
                        Node::CommandParameter {
                            argument: None,
                            parameter_name: t.text(self.source).chars().skip(1).collect(),
                            error_position: t.span,
                        },
                    )
                }
                K::Variable
                | K::SplattedVariable
                | K::Number
                | K::LParen
                | K::DollarParen
                | K::AtParen
                | K::AtCurly
                | K::LCurly
                | K::StringLiteral
                | K::StringExpandable
                | K::HereStringLiteral
                | K::HereStringExpandable => {
                    let arg = self.primary(true);
                    self.postfix(arg)
                }
                _ => break,
            };
            command_elements.push(arg);
        }
        self.add(
            self.range(&command_elements),
            Node::Command {
                command_elements,
                redirections: vec![],
                invocation_operator: InvocationOperator::Unknown,
                defining_keyword: None,
            },
        )
    }

    pub(super) fn hashtable(&mut self, open: Span) -> NodeId {
        let mut key_value_pairs = Vec::new();
        let mut keys = std::collections::HashSet::new();
        loop {
            self.separators();
            self.input.set_mode(Mode::HashKey);
            let key = match self.kind() {
                None | Some(K::RCurly | K::RParen | K::RBracket) => break,
                Some(K::Generic | K::Identifier | K::Keyword(_)) => {
                    let key = self.input.advance().unwrap();
                    self.bareword(key)
                }
                _ => self.unary(),
            };
            // PowerShell checks literal keys by their string value at
            // parse time, so 1 and '1' collide even though their types differ.
            let literal = match self.tree.node(key) {
                Node::StringConstantExpression { value, .. } => Some(value.to_lowercase()),
                Node::ConstantExpression { value } => Some(value.value.to_lowercase()),
                _ => None,
            };
            if let Some(value) = literal
                && !keys.insert(value)
            {
                self.error("DuplicateKeyInHashLiteral", self.span(key));
            }
            self.input.set_mode(Mode::ExprOperator);
            let value = if self.operator() == Some(Op::Equals) {
                self.input.advance();
                self.newlines();
                self.statement(false)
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

    fn block(&mut self) -> NodeId {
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
        let statements = self.statements(Some(K::RCurly));
        let end = self.close(K::RCurly, "MissingEndCurlyBrace");
        self.add(
            open.span.join(&end),
            Node::StatementBlock {
                statements,
                traps: None,
            },
        )
    }

    fn if_statement(&mut self) -> NodeId {
        let mut clauses = Vec::new();
        let mut else_clause = None;
        let begin = self.input.peek().unwrap().span;
        loop {
            let keyword = self.input.advance().unwrap();
            self.newlines();
            if self.take(K::LParen).is_none() {
                self.missing("MissingOpenParenthesisInIfStatement", keyword.span.end);
            }
            self.newlines();
            let condition = self.statement(false);
            self.newlines_before(K::RParen);
            self.close(K::RParen, "MissingEndParenthesisAfterStatement");
            let body = self.block();
            clauses.push(Clause { condition, body });
            self.input.set_mode(Mode::StatementStart);
            self.newlines_before(K::Keyword(Keyword::ElseIf));
            if self.kind() == Some(K::Keyword(Keyword::ElseIf)) {
                continue;
            }
            self.newlines_before(K::Keyword(Keyword::Else));
            if self.take(K::Keyword(Keyword::Else)).is_some() {
                else_clause = Some(self.block())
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
