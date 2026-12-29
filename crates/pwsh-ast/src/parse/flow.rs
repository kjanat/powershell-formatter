//! Statements that own a pipeline, condition or nested statement list.
use super::K;
use super::Mode;
use super::Node;
use super::NodeId;
use super::Parser;
use super::Span;
use crate::Clause;
use crate::Keyword;
use crate::SwitchFlags;

impl Parser<'_> {
    pub(super) fn partial(&mut self, span: Span, children: Vec<NodeId>) -> NodeId {
        self.add(
            span,
            Node::ErrorStatement {
                kind: None,
                nested_ast: (!children.is_empty()).then_some(children),
                flags: None,
                conditions: None,
                bodies: None,
            },
        )
    }

    pub(super) fn jump(&mut self) -> NodeId {
        let keyword = self.input.advance().unwrap();
        let arg = if matches!(keyword.kind, K::Keyword(Keyword::Break | Keyword::Continue)) {
            self.command_argument(false)
        } else if matches!(
            self.kind(),
            None | Some(K::Newline | K::Semicolon | K::RParen | K::RCurly)
        ) {
            None
        } else {
            self.try_statement(false)
        };
        let span = arg.map_or(keyword.span, |id| keyword.span.join(&self.span(id)));
        let node = match keyword.kind {
            K::Keyword(Keyword::Break) => Node::BreakStatement { label: arg },
            K::Keyword(Keyword::Continue) => Node::ContinueStatement { label: arg },
            K::Keyword(Keyword::Exit) => Node::ExitStatement { pipeline: arg },
            K::Keyword(Keyword::Return) => Node::ReturnStatement { pipeline: arg },
            _ => Node::ThrowStatement {
                pipeline: arg,
                is_rethrow: arg.is_none(),
            },
        };
        self.add(span, node)
    }

    fn constraint(&mut self) -> NodeId {
        let (span, type_name) = self.bracket_type();
        self.add(span, Node::TypeConstraint { type_name })
    }

    pub(super) fn exception(&mut self) -> NodeId {
        let start = self.input.advance().unwrap();
        if start.kind == K::Keyword(Keyword::Trap) {
            self.newlines();
            let trap_type = (self.kind() == Some(K::LBracket)).then(|| self.constraint());
            let body = self.block();
            return self.add(
                start.span.join(&self.span(body)),
                Node::TrapStatement { trap_type, body },
            );
        }
        self.newlines_before(K::LCurly);
        if self.kind() != Some(K::LCurly) {
            self.missing("MissingTryStatementBlock", start.span.end);
            return self.partial(start.span, vec![]);
        }
        let body = self.block();
        let mut catch_clauses = vec![];
        loop {
            self.input.set_mode(Mode::StatementStart);
            self.newlines_before(K::Keyword(Keyword::Catch));
            let Some(catch) = self.take(K::Keyword(Keyword::Catch)) else {
                break;
            };
            self.newlines_before(K::LBracket);
            let mut catch_types = vec![];
            while self.kind() == Some(K::LBracket) {
                catch_types.push(self.constraint());
                self.newlines_before(K::Comma);
                if self.take(K::Comma).is_none() {
                    break;
                }
                self.newlines();
            }
            self.newlines_before(K::LCurly);
            if self.kind() != Some(K::LCurly) {
                let end = self.missing("MissingCatchHandlerBlock", self.input.position());
                let mut children = vec![body];
                children.extend(catch_clauses);
                children.extend(catch_types);
                return self.partial(start.span.join(&end), children);
            }
            let body = self.block();
            catch_clauses.push(self.add(
                catch.span.join(&self.span(body)),
                Node::CatchClause {
                    is_catch_all: catch_types.is_empty(),
                    catch_types,
                    body,
                },
            ));
        }
        self.newlines_before(K::Keyword(Keyword::Finally));
        let finally = if let Some(t) = self.take(K::Keyword(Keyword::Finally)) {
            self.newlines_before(K::LCurly);
            if self.kind() != Some(K::LCurly) {
                self.missing("MissingFinallyStatementBlock", t.span.end);
                let mut children = vec![body];
                children.extend(catch_clauses);
                return self.partial(start.span.join(&t.span), children);
            }
            Some(self.block())
        } else {
            None
        };
        let Some(end) = finally.or_else(|| catch_clauses.last().copied()) else {
            let span = start.span.join(&self.span(body));
            self.missing("MissingCatchOrFinally", span.end);
            return self.partial(span, vec![body]);
        };
        self.add(
            start.span.join(&self.span(end)),
            Node::TryStatement {
                body,
                catch_clauses,
                finally,
            },
        )
    }

    fn header_field(&mut self) -> Option<NodeId> {
        self.newlines();
        if matches!(self.kind(), None | Some(K::Semicolon | K::RParen)) {
            return None;
        }
        self.try_statement(false)
    }

    pub(super) fn loop_statement(&mut self) -> NodeId {
        let start = self.input.peek().unwrap().span;
        let label = self
            .take(K::Label)
            .map(|t| t.text(self.source)[1..].to_owned());
        self.input.set_mode(Mode::StatementStart);
        self.newlines();
        let Some(K::Keyword(
            kind @ (Keyword::While
            | Keyword::Foreach
            | Keyword::For
            | Keyword::Do
            | Keyword::Switch),
        )) = self.kind()
        else {
            self.error("UnexpectedToken", start);
            return self.partial(start, vec![]);
        };
        let keyword = self.input.advance().unwrap().span;
        self.newlines();
        if kind == Keyword::Switch {
            return self.switch_statement(start, keyword, label);
        }
        let mut until = false;
        let do_body = if kind == Keyword::Do {
            let body = self.block();
            self.input.set_mode(Mode::StatementStart);
            self.newlines();
            until = self.take(K::Keyword(Keyword::Until)).is_some();
            if !until && self.take(K::Keyword(Keyword::While)).is_none() {
                let span = start.join(&self.span(body));
                self.missing("MissingWhileOrUntilInDoWhile", span.end);
                return self.partial(span, vec![body]);
            }
            self.newlines();
            Some(body)
        } else {
            None
        };
        if self.take(K::LParen).is_none() {
            let at = self.missing("MissingOpenParenthesisAfterKeyword", self.input.position());
            return self.partial(start.join(&at), do_body.into_iter().collect());
        }
        self.newlines();
        let mut variable = None;
        let mut initializer = None;
        let mut iterator = None;
        if kind == Keyword::Foreach {
            if self.kind() != Some(K::Variable) {
                let end = self.missing("MissingVariableNameAfterForeach", self.input.position());
                return self.partial(start.join(&end), vec![]);
            }
            variable = Some(self.primary(false));
            self.input.set_mode(Mode::StatementStart);
            self.newlines();
            if self.take(K::Keyword(Keyword::In)).is_none() {
                self.missing("MissingInInForeach", self.input.position());
            }
            self.newlines();
        }
        let condition = if kind == Keyword::For {
            initializer = self.header_field();
            // A newline can itself separate fields. After a semicolon,
            // leading newlines belong to the following field.
            if self.take(K::Semicolon).is_some() || self.take(K::Newline).is_some() {
                let field = self.header_field();
                if self.take(K::Semicolon).is_some() || self.take(K::Newline).is_some() {
                    iterator = self.header_field()
                }
                field
            } else {
                None
            }
        } else {
            Some(self.statement(false))
        };
        self.newlines_before(K::RParen);
        let end = self.close(K::RParen, "MissingEndParenthesisAfterStatement");
        if let Some(body) = do_body {
            let condition = condition.unwrap();
            let node = if until {
                Node::DoUntilStatement {
                    body,
                    label,
                    condition,
                }
            } else {
                Node::DoWhileStatement {
                    body,
                    label,
                    condition,
                }
            };
            return self.add(start.join(&end), node);
        }
        self.newlines_before(K::LCurly);
        if self.kind() != Some(K::LCurly) {
            self.missing("MissingLoopStatement", end.end);
            return self.partial(
                start.join(&end),
                [variable, initializer, condition, iterator]
                    .into_iter()
                    .flatten()
                    .collect(),
            );
        }
        let body = self.block();
        let node = if let Some(variable) = variable {
            Node::ForEachStatement {
                variable,
                condition: condition.unwrap(),
                body,
                label,
                throttle_limit: None,
                parallel: false,
            }
        } else if kind == Keyword::For {
            Node::ForStatement {
                initializer,
                condition,
                iterator,
                body,
                label,
            }
        } else {
            Node::WhileStatement {
                condition: condition.unwrap(),
                body,
                label,
            }
        };
        self.add(start.join(&self.span(body)), node)
    }

    fn switch_statement(&mut self, start: Span, keyword: Span, label: Option<String>) -> NodeId {
        // Keep the last spelling of each flag for a partial switch header.
        let mut header = std::collections::BTreeMap::new();
        let mut flags = SwitchFlags::empty();
        // Only the last -File argument belongs to the tree. No other
        // header flags create nodes, so a repeated -File can rewind here.
        let before_filename = self.checkpoint();
        let mut filename = None;
        loop {
            self.input.set_mode(Mode::CommandArgs);
            let Some(t) = self.take(K::Parameter) else {
                break;
            };
            let option = super::option_name(
                t.text(self.source),
                &[
                    "-regex",
                    "-wildcard",
                    "-exact",
                    "-casesensitive",
                    "-parallel",
                    "-file",
                ],
            );
            if let Some(name) = option {
                header.insert(&name[1..], t.span);
            }
            match option {
                Some(pattern @ ("-regex" | "-wildcard" | "-exact")) => {
                    // Exact matching is the absence of either pattern flag.
                    flags.remove(SwitchFlags::WILDCARD | SwitchFlags::REGEX);
                    if pattern == "-regex" {
                        flags.insert(SwitchFlags::REGEX)
                    }
                    if pattern == "-wildcard" {
                        flags.insert(SwitchFlags::WILDCARD)
                    }
                }
                Some("-casesensitive") => flags.insert(SwitchFlags::CASE_SENSITIVE),
                Some("-parallel") => flags.insert(SwitchFlags::PARALLEL),
                Some("-file") => {
                    self.newlines();
                    if filename.is_some() {
                        self.rewind(before_filename);
                    }
                    filename = Some(self.command_argument(false).unwrap_or_else(|| {
                        self.hole("MissingFilenameOption", self.input.position())
                    }));
                    flags.insert(SwitchFlags::FILE);
                }
                _ => self.error("InvalidSwitchFlag", t.span),
            }
        }
        let condition = if let Some(expression) = filename {
            let span = self.span(expression);
            let element = self.add(
                span,
                Node::CommandExpression {
                    expression,
                    redirections: vec![],
                },
            );
            self.add(
                span,
                Node::Pipeline {
                    pipeline_elements: vec![element],
                    background: false,
                },
            )
        } else {
            self.close(K::LParen, "MissingOpenParenthesisAfterKeyword");
            self.newlines();
            let value = self.statement(false);
            self.newlines_before(K::RParen);
            self.close(K::RParen, "MissingEndParenthesisAfterStatement");
            value
        };
        self.newlines_before(K::LCurly);
        if self.take(K::LCurly).is_none() {
            let end = self.missing("MissingCurlyBraceInSwitchStatement", self.input.position());
            let flags = header
                .into_iter()
                .map(|(name, extent)| crate::ErrorFlag {
                    name: name.into(),
                    token: crate::SyntaxToken {
                        kind: "Parameter".into(),
                        extent,
                    },
                    argument: (name == "file").then_some(condition),
                })
                .collect::<Vec<_>>();
            return self.add(
                start.join(&end),
                Node::ErrorStatement {
                    kind: Some(crate::SyntaxToken {
                        kind: "Switch".into(),
                        extent: keyword,
                    }),
                    nested_ast: None,
                    flags: (!flags.is_empty()).then_some(flags),
                    conditions: filename.is_none().then(|| vec![condition]),
                    bodies: None,
                },
            );
        }
        let mut clauses = vec![];
        let mut default = None;
        loop {
            self.separators();
            self.input.set_mode(Mode::CommandArgs);
            let Some(t) = self.input.peek() else { break };
            if t.text(self.source).eq_ignore_ascii_case("default") {
                self.input.advance();
                let mark = self.checkpoint();
                let body = self.block();
                if default.is_some() {
                    self.rewind(mark);
                    self.error("MultipleSwitchDefaultClauses", t.span);
                } else {
                    default = Some(body)
                }
            } else {
                let Some(condition) = self.command_argument(false) else {
                    break;
                };
                let body = self.block();
                clauses.push(Clause { condition, body });
            }
        }
        let end = self.close(K::RCurly, "MissingEndCurlyBrace");
        self.add(
            start.join(&end),
            Node::SwitchStatement {
                condition,
                clauses,
                default,
                label,
                flags,
            },
        )
    }
}
