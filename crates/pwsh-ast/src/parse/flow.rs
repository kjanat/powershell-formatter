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

    pub(super) async fn jump(&mut self) -> NodeId {
        let keyword = self.input.advance().unwrap();
        let arg = if matches!(keyword.kind, K::Keyword(Keyword::Break | Keyword::Continue)) {
            self.command_argument(false).await
        } else if matches!(
            self.kind(),
            None | Some(K::Newline | K::Semicolon | K::RParen | K::RCurly)
        ) {
            None
        } else {
            self.try_pipeline(false).await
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

    async fn constraint(&mut self) -> NodeId {
        let (span, type_name) = self.bracket_type().await;
        self.add(span, Node::TypeConstraint { type_name })
    }

    pub(super) async fn exception(&mut self) -> NodeId {
        let start = self.input.advance().unwrap();
        if start.kind == K::Keyword(Keyword::Trap) {
            self.newlines();
            let trap_type = if self.kind() == Some(K::LBracket) {
                Some(self.constraint().await)
            } else {
                None
            };
            let body = self.block().await;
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
        let body = self.block().await;
        let mut catch_clauses = vec![];
        loop {
            self.input.set_mode(Mode::StatementStart);
            self.newlines_before(K::Keyword(Keyword::Catch));
            let Some(catch) = self.take(K::Keyword(Keyword::Catch)) else {
                break;
            };
            if let Some(&previous) = catch_clauses.last()
                && matches!(
                    self.tree.node(previous),
                    Node::CatchClause {
                        is_catch_all: true,
                        ..
                    }
                )
            {
                let at = self.span(previous).end;
                self.semantic_error("EmptyCatchNotLast", Span::new(at, at));
            }
            self.newlines_before(K::LBracket);
            let mut catch_types = vec![];
            while self.kind() == Some(K::LBracket) {
                catch_types.push(self.constraint().await);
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
            let body = self.block().await;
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
            Some(self.block().await)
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

    async fn header_field(&mut self) -> Option<NodeId> {
        self.newlines();
        if matches!(self.kind(), None | Some(K::Semicolon | K::RParen)) {
            return None;
        }
        self.try_pipeline(false).await
    }

    pub(super) async fn loop_statement(&mut self) -> NodeId {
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
            return self.switch_statement(start, keyword, label).await;
        }
        let mut parallel = false;
        let mut throttle_limit = None;
        let mut invalid_flag = None;
        let before_flags = self.checkpoint();
        if kind == Keyword::Foreach {
            loop {
                self.input.set_mode(Mode::CommandArgs);
                let Some(t) = self.take(K::Parameter) else {
                    break;
                };
                match super::option_name(t.text(self.source), &["-parallel", "-throttlelimit"]) {
                    Some("-parallel") => parallel = true,
                    Some("-throttlelimit") => {
                        // Only the last limit survives in the public tree.
                        self.rewind(before_flags);
                        throttle_limit = self.command_argument(false).await;
                        if throttle_limit.is_none() {
                            self.missing("MissingThrottleLimit", t.span.end);
                        }
                    }
                    _ => {
                        invalid_flag = Some(t.span);
                        self.error("InvalidForeachFlag", t.span);
                    }
                }
                self.newlines();
            }
            if invalid_flag.is_some() {
                self.rewind(before_flags);
                throttle_limit = None;
            }
            self.input.set_mode(Mode::StatementStart);
        }
        let mut until = false;
        let do_body = if kind == Keyword::Do {
            let body = self.block().await;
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
            let at = if kind == Keyword::Foreach {
                self.rewind(before_flags);
                self.missing("MissingOpenParenthesisAfterKeyword", keyword.end)
            } else {
                self.missing("MissingOpenParenthesisAfterKeyword", self.input.position())
            };
            return self.partial(start.join(&at), do_body.into_iter().collect());
        }
        self.newlines();
        let mut variable = None;
        let mut initializer = None;
        let mut iterator = None;
        if kind == Keyword::Foreach {
            if self.kind() != Some(K::Variable) {
                self.rewind(before_flags);
                let end = self.missing("MissingVariableNameAfterForeach", self.input.position());
                return self.partial(start.join(&end), vec![]);
            }
            variable = Some(self.primary(false).await);
            self.input.set_mode(Mode::StatementStart);
            self.newlines();
            if let Some(in_token) = self.take(K::Keyword(Keyword::In)) {
                self.newlines();
                if matches!(self.kind(), None | Some(K::RParen)) {
                    let end = self.missing("MissingForeachExpression", in_token.span.end);
                    return self.partial(
                        start.join(&end),
                        [throttle_limit, variable].into_iter().flatten().collect(),
                    );
                }
            } else {
                self.missing("MissingInInForeach", self.input.position());
            }
            self.newlines();
        }
        let condition = if kind == Keyword::For {
            initializer = self.header_field().await;
            // A newline can itself separate fields. After a semicolon,
            // leading newlines belong to the following field.
            if self.take(K::Semicolon).is_some() || self.take(K::Newline).is_some() {
                let field = self.header_field().await;
                if self.take(K::Semicolon).is_some() || self.take(K::Newline).is_some() {
                    iterator = self.header_field().await
                }
                field
            } else {
                None
            }
        } else {
            Some(self.pipeline().await)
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
                [throttle_limit, variable, initializer, condition, iterator]
                    .into_iter()
                    .flatten()
                    .collect(),
            );
        }
        let body = self.block().await;
        let node = if let Some(variable) = variable {
            if let Some(flag) = invalid_flag {
                return self.partial(start.join(&flag), vec![variable, condition.unwrap(), body]);
            }
            let span = start.join(&self.span(body));
            if parallel || throttle_limit.is_some() {
                self.semantic_error("KeywordParameterReservedForFutureUse", span);
            }
            if throttle_limit.is_some() && !parallel {
                self.semantic_error("ThrottleLimitRequiresParallelFlag", span);
            }
            Node::ForEachStatement {
                variable,
                condition: condition.unwrap(),
                body,
                label,
                throttle_limit,
                parallel,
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

    async fn switch_statement(
        &mut self,
        start: Span,
        keyword: Span,
        label: Option<String>,
    ) -> NodeId {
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
                    filename = Some(self.command_argument(false).await.unwrap_or_else(|| {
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
            Some(self.add(
                span,
                Node::Pipeline {
                    pipeline_elements: vec![element],
                    background: false,
                },
            ))
        } else {
            let open = self.close(K::LParen, "MissingOpenParenthesisAfterKeyword");
            self.newlines();
            let value = self.try_pipeline(false).await;
            if value.is_none() {
                self.missing("PipelineValueRequired", open.end);
            }
            self.newlines_before(K::RParen);
            self.close(K::RParen, "MissingEndParenthesisAfterStatement");
            value
        };
        self.newlines_before(K::LCurly);

        // A valid default has no condition node. Keep its token until we
        // know whether recovery needs the full list of alternating nodes.
        enum Case {
            Pattern(NodeId),
            Default(crate::Token),
        }
        let mut cases = vec![];
        let mut seen_default = false;
        let mut invalid = condition.is_none();
        let mut extent;
        if let Some(open) = self.take(K::LCurly) {
            extent = open.span;
            self.newlines();
            loop {
                self.input.set_mode(Mode::CommandArgs);
                let Some(t) = self.input.peek() else { break };
                let case = if t.text(self.source).eq_ignore_ascii_case("default") {
                    self.input.advance();
                    Case::Default(t)
                } else if let Some(id) = self.command_argument(false).await {
                    Case::Pattern(id)
                } else {
                    break;
                };
                self.newlines_before(K::LCurly);
                if self.kind() != Some(K::LCurly) {
                    extent = self.missing("MissingSwitchStatementClause", self.input.position());
                    cases.push((case, None));
                    invalid = true;
                    break;
                }
                let body = self.block().await;
                // Only a default with a body counts as a clause. Report its
                // body errors before checking for another default.
                if let Case::Default(token) = &case {
                    if seen_default {
                        self.error("MultipleSwitchDefaultClauses", token.span);
                        invalid = true;
                    }
                    seen_default = true;
                }
                extent = self.span(body);
                cases.push((case, Some(body)));
                self.separators();
            }
            if cases.is_empty() {
                self.missing("MissingSwitchConditionExpression", open.span.end);
                invalid = true;
            }
            self.newlines();
            if let Some(close) = self.take(K::RCurly) {
                if !invalid {
                    extent = close.span;
                }
            } else if matches!(cases.last(), Some((_, Some(_)))) {
                // A missing clause already explains the incomplete input.
                // Header or duplicate-default errors do not close this block.
                self.block_end(open.span, extent);
                invalid = true;
            }
        } else {
            extent = self.missing("MissingCurlyBraceInSwitchStatement", self.input.position());
            invalid = true;
        }

        if invalid {
            let mut bodies = Vec::new();
            for (case, body) in cases {
                bodies.push(match case {
                    Case::Pattern(id) => id,
                    Case::Default(token) => self.bareword(token).await,
                });
                bodies.extend(body);
            }
            let flags = header
                .into_iter()
                .map(|(name, extent)| crate::ErrorFlag {
                    name: name.into(),
                    token: crate::SyntaxToken {
                        kind: "Parameter".into(),
                        extent,
                    },
                    argument: condition.filter(|_| name == "file"),
                })
                .collect::<Vec<_>>();
            return self.add(
                start.join(&extent),
                Node::ErrorStatement {
                    kind: Some(crate::SyntaxToken {
                        kind: "Switch".into(),
                        extent: keyword,
                    }),
                    nested_ast: None,
                    flags: (!flags.is_empty()).then_some(flags),
                    conditions: condition.filter(|_| filename.is_none()).map(|id| vec![id]),
                    bodies: (!bodies.is_empty()).then_some(bodies),
                },
            );
        }
        let mut clauses = vec![];
        let mut default = None;
        for (case, body) in cases {
            let body = body.expect("complete switch clause");
            match case {
                Case::Default(_) => default = Some(body),
                Case::Pattern(condition) => clauses.push(Clause { condition, body }),
            }
        }
        if flags.contains(SwitchFlags::PARALLEL) {
            self.semantic_error("KeywordParameterReservedForFutureUse", start.join(&extent));
        }
        self.add(
            start.join(&extent),
            Node::SwitchStatement {
                condition: condition.expect("complete switch header"),
                clauses,
                default,
                label,
                flags,
            },
        )
    }
}
