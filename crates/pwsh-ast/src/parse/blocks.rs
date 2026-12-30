//! Script bodies, parameter lists and declaration attributes.
use super::K;
use super::Mode;
use super::Node;
use super::NodeId;
use super::Op;
use super::Parser;
use super::Span;
use crate::BlockKind;
use crate::Constant;
use crate::Keyword;

fn named(kind: Option<K>) -> Option<BlockKind> {
    Some(match kind? {
        K::Keyword(Keyword::Begin) => BlockKind::Begin,
        K::Keyword(Keyword::End) => BlockKind::End,
        K::Keyword(Keyword::Process) => BlockKind::Process,
        K::Keyword(Keyword::Clean) => BlockKind::Clean,
        K::Keyword(Keyword::DynamicParam) => BlockKind::DynamicParam,
        _ => return None,
    })
}

impl Parser<'_> {
    pub(super) async fn script(&mut self, open: Option<Span>) -> NodeId {
        self.script_body(open, false, None).await
    }

    pub(super) async fn script_body(
        &mut self,
        open: Option<Span>,
        filter: bool,
        base_call: Option<NodeId>,
    ) -> NodeId {
        self.input.set_mode(Mode::StatementStart);
        self.newlines();
        let using_statements = if open.is_none() {
            self.using_directives().await
        } else {
            vec![]
        };
        let param_block = self.param_block().await;
        self.input.set_mode(Mode::StatementStart);
        self.separators();
        let mut dynamic_param_block = None;
        let mut begin_block = None;
        let mut process_block = None;
        let mut end_block = None;
        let mut clean_block = None;
        if base_call.is_none() && named(self.kind()).is_some() {
            while let Some(block_kind) = named(self.kind()) {
                let mark = self.checkpoint();
                let start = self.input.advance().unwrap().span;
                self.newlines();
                let Some(brace) = self.take(K::LCurly) else {
                    self.missing("MissingNamedStatementBlock", start.end);
                    break;
                };
                let (extent, traps, statements) = self.statements(Some(K::RCurly)).await;
                let span = start.join(&self.block_end(brace.span, extent));
                let slot = match block_kind {
                    BlockKind::Begin => &mut begin_block,
                    BlockKind::End => &mut end_block,
                    BlockKind::Process => &mut process_block,
                    BlockKind::Clean => &mut clean_block,
                    BlockKind::DynamicParam => &mut dynamic_param_block,
                };
                if slot.is_some() {
                    self.rewind(mark);
                    self.error("DuplicateScriptCommandClause", span);
                } else {
                    *slot = Some(self.add(
                        span,
                        Node::NamedBlock {
                            block_kind,
                            unnamed: false,
                            traps,
                            statements,
                        },
                    ));
                }
                self.input.set_mode(Mode::StatementStart);
                self.separators();
            }
            // Consume invalid trailing statements without attaching them to an explicit block.
            if !matches!(self.kind(), None | Some(K::RCurly))
                || (open.is_none() && self.kind().is_some())
            {
                let token = self.input.peek().unwrap();
                self.error("MissingNamedBlocks", token.span);
                let mark = self.checkpoint();
                self.statements(open.map(|_| K::RCurly)).await;
                self.rewind(mark);
            }
        } else {
            let (mut extent, traps, mut statements) =
                self.statements(open.map(|_| K::RCurly)).await;
            if extent == Span::default()
                && let Some(start) = open
                && let Some(close) = self.input.peek()
                && close.kind == K::RCurly
                && let Some((last, _)) = self.source[start.end..close.span.start]
                    .char_indices()
                    .next_back()
            {
                // The reference empty block ends just before the final
                // character of trivia. Keep the byte offset UTF-8 aligned.
                extent = Span::new(start.end, start.end + last);
            }
            if let Some(id) = param_block {
                extent = if statements.is_empty() && traps.is_none() {
                    self.span(id)
                } else {
                    self.span(id).join(&extent)
                };
            }
            // A base constructor invocation precedes the written statements
            // in the tree, but its span lies outside the method body.
            if let Some(call) = base_call {
                statements.insert(0, call);
            }
            let block_kind = if filter {
                BlockKind::Process
            } else {
                BlockKind::End
            };
            let block = Some(self.add(
                extent,
                Node::NamedBlock {
                    block_kind,
                    unnamed: true,
                    traps,
                    statements,
                },
            ));
            if filter {
                process_block = block
            } else {
                end_block = block
            }
        }
        let span = match open {
            Some(start) => {
                let content = [
                    param_block,
                    dynamic_param_block,
                    begin_block,
                    process_block,
                    end_block,
                    clean_block,
                ]
                .into_iter()
                .flatten()
                .map(|id| self.span(id))
                .max_by_key(|s| s.end)
                .unwrap_or_default();
                start.join(&self.block_end(start, content))
            }
            None => Span::new(0, self.source.len()),
        };
        let requirements = if open.is_none() {
            // Commit any trailing comment held in the EOF lookahead.
            if self.kind().is_none() {
                self.input.advance();
            }
            self.requirements()
        } else {
            None
        };
        self.add(
            span,
            Node::ScriptBlock {
                using_statements,
                attributes: vec![],
                param_block,
                dynamic_param_block,
                begin_block,
                process_block,
                end_block,
                clean_block,
                requirements,
            },
        )
    }

    pub(super) async fn function(&mut self) -> NodeId {
        let keyword = self.input.advance().unwrap();
        let is_filter = keyword.kind == K::Keyword(Keyword::Filter);
        self.input.set_mode(Mode::DefinitionName);
        self.newlines();
        if matches!(
            self.kind(),
            None | Some(K::LCurly | K::RCurly | K::Semicolon | K::LParen)
        ) {
            self.missing("MissingNameAfterKeyword", keyword.span.end);
            return self.partial(keyword.span, vec![]);
        }
        let raw = self.input.advance().unwrap().text(self.source);
        let name = function_name(raw);
        self.newlines();
        let parameters = if self.take(K::LParen).is_some() {
            let params = self.parameters().await;
            (!params.is_empty()).then_some(params)
        } else {
            None
        };
        self.newlines_before(K::LCurly);
        let Some(open) = self.take(K::LCurly) else {
            let end = self.missing("MissingFunctionBody", self.input.position());
            return self.partial(keyword.span.join(&end), parameters.unwrap_or_default());
        };
        let is_workflow = keyword.kind == K::Keyword(Keyword::Workflow);
        let outer = std::mem::replace(&mut self.in_workflow, is_workflow);
        let body = self.script_body(Some(open.span), is_filter, None).await;
        self.in_workflow = outer;
        if is_workflow {
            self.semantic_error(
                "WorkflowNotSupportedInPowerShellCore",
                keyword.span.join(&self.span(body)),
            );
        }
        if parameters.is_some()
            && let Node::ScriptBlock {
                param_block: Some(id),
                ..
            } = self.tree.node(body)
        {
            self.semantic_error("OnlyOneParameterListAllowed", self.span(*id));
        }
        self.add(
            keyword.span.join(&self.span(body)),
            Node::FunctionDefinition {
                name,
                is_filter,
                is_workflow,
                parameters,
                body,
            },
        )
    }

    // Param blocks and class declarations both look past leading attributes.
    // Index nested brackets in the same pass, so a script block in an
    // attribute argument does not rescan all of its descendants. A separate
    // cursor keeps speculative tokens and diagnostics out of the result.
    pub(super) async fn declaration_after_attributes(&mut self) -> Option<Keyword> {
        // A leading bracket starts a type in both a declaration and a cast.
        // Check a host path budget before looking past the entire list.
        if self.limits.type_depth.is_some() && self.kind() == Some(K::LBracket) {
            self.input.checkpoint();
            let errors = self.errors.len();
            self.input.advance();
            self.newlines();
            self.type_name(true).await;
            self.errors.truncate(errors);
            self.input.rewind();
        }
        let end = self.input.end_offset();
        let mut start = self.input.peek()?.span.start;
        loop {
            let mut probe = self.input.nested(Span::new(start, end))?;
            loop {
                let t = probe.advance()?;
                match t.kind {
                    K::Newline => continue,
                    K::Keyword(Keyword::Param) => {
                        while probe.peek().is_some_and(|t| t.kind == K::Newline) {
                            probe.advance();
                        }
                        return probe
                            .peek()
                            .is_some_and(|t| t.kind == K::LParen)
                            .then_some(Keyword::Param);
                    }
                    K::Keyword(k @ (Keyword::Class | Keyword::Enum)) => return Some(k),
                    K::LBracket => {
                        if let Some(&after) = self.attribute_ends.get(&t.span.start) {
                            start = after;
                        } else {
                            let mut opens = vec![t.span.start];
                            while !opens.is_empty() {
                                let Some(token) = probe.advance() else {
                                    // Every still open attribute reaches this cursor's EOF.
                                    self.attribute_ends
                                        .extend(opens.into_iter().map(|pos| (pos, end)));
                                    return None;
                                };
                                match token.kind {
                                    K::LBracket
                                    | K::Operator(crate::OperatorKind::NullConditionalIndex) => {
                                        opens.push(token.span.start)
                                    }
                                    K::RBracket => {
                                        let open = opens.pop().expect("pending bracket");
                                        self.attribute_ends.insert(open, token.span.end);
                                    }
                                    _ => {}
                                }
                            }
                            start = probe.position();
                        }
                        break;
                    }
                    _ => return None,
                }
            }
        }
    }

    async fn param_block(&mut self) -> Option<NodeId> {
        if !matches!(self.kind(), Some(K::LBracket | K::Keyword(Keyword::Param)))
            || self.declaration_after_attributes().await != Some(Keyword::Param)
        {
            return None;
        }
        let mark = self.checkpoint();
        let attributes = self.attributes().await;
        self.input.set_mode(Mode::StatementStart);
        let Some(start) = self.take(K::Keyword(Keyword::Param)) else {
            self.rewind(mark);
            return None;
        };
        self.newlines();
        let parameters = if self.take(K::LParen).is_some() {
            self.parameters().await
        } else {
            self.missing(
                "MissingOpenParenthesisInFunctionParameterList",
                start.span.end,
            );
            vec![]
        };
        Some(self.add(
            Span::new(start.span.start, self.input.position()),
            Node::ParamBlock {
                attributes,
                parameters,
            },
        ))
    }

    pub(super) async fn parameters(&mut self) -> Vec<NodeId> {
        let mut parameters = vec![];
        let mut names = std::collections::HashSet::new();
        loop {
            self.input.set_mode(Mode::ExprOperand);
            let after_separator = self.input.position();
            self.newlines();
            let Some(start) = self.input.peek() else {
                break;
            };
            if start.kind == K::RParen {
                if !parameters.is_empty() {
                    self.missing("MissingExpressionAfterToken", after_separator);
                }
                break;
            }
            let attributes = self.attributes().await;
            let name = if self.kind() == Some(K::Variable) {
                self.primary(false).await
            } else {
                self.hole("InvalidFunctionParameter", self.input.position())
            };
            self.newlines();
            self.input.set_mode(Mode::ExprOperator);
            if let Node::VariableExpression { variable_path, .. } = self.tree.node(name)
                && !names.insert(self.ordinal_key(variable_path))
            {
                self.semantic_error("DuplicateFormalParameter", self.span(name));
            }
            let default_value = if self.operator() == Some(Op::Equals) {
                self.input.advance();
                self.newlines();
                Some(self.expression(false).await)
            } else {
                None
            };
            parameters.push(self.add(
                start.span.join(&self.span(default_value.unwrap_or(name))),
                Node::Parameter {
                    attributes,
                    name,
                    default_value,
                },
            ));
            self.newlines();
            if self.take(K::Comma).is_none() {
                break;
            }
        }
        self.close(K::RParen, "MissingEndParenthesisInFunctionParameterList");
        parameters
    }

    pub(super) async fn attributes(&mut self) -> Vec<NodeId> {
        let mut attributes = vec![];
        while let Some(attribute) = self.attribute().await {
            attributes.push(attribute);
        }
        attributes
    }

    pub(super) async fn attribute(&mut self) -> Option<NodeId> {
        let open = self.take(K::LBracket)?;
        self.newlines();
        let Some(type_name) = self.type_name(true).await else {
            self.missing("MissingTypename", open.span.end);
            return None;
        };
        let node = if self.take(K::LParen).is_some() {
            let mut positional_arguments = vec![];
            let mut named_arguments = vec![];
            let mut seen = std::collections::HashSet::new();
            loop {
                self.input.set_mode(Mode::ExprOperand);
                self.newlines();
                if matches!(self.kind(), None | Some(K::RParen | K::RBracket)) {
                    break;
                }
                if let Some(t) = self.take(K::Identifier) {
                    self.input.set_mode(Mode::ExprOperator);
                    let expression_omitted = self.operator() != Some(Op::Equals);
                    let argument = if expression_omitted {
                        self.add(
                            t.span,
                            Node::ConstantExpression {
                                value: Constant {
                                    type_name: "System.Boolean".into(),
                                    value: "True".into(),
                                },
                            },
                        )
                    } else {
                        self.input.advance();
                        self.newlines();
                        self.expression(false).await
                    };
                    let span = t.span.join(&self.span(argument));
                    if !seen.insert(self.ordinal_key(t.text(self.source))) {
                        self.semantic_error("DuplicateNamedArgument", span);
                    }
                    named_arguments.push(self.add(
                        span,
                        Node::NamedAttributeArgument {
                            argument_name: t.text(self.source).into(),
                            argument,
                            expression_omitted,
                        },
                    ));
                } else {
                    positional_arguments.push(self.expression(false).await);
                }
                self.newlines();
                if self.take(K::Comma).is_none() {
                    break;
                }
            }
            self.close(K::RParen, "MissingEndParenthesisInAttribute");
            Node::Attribute {
                type_name,
                positional_arguments,
                named_arguments,
            }
        } else {
            Node::TypeConstraint { type_name }
        };
        let end = self.close(K::RBracket, "EndSquareBracketExpectedAtEndOfAttribute");
        self.newlines();
        Some(self.add(open.span.join(&end), node))
    }
}

// Generic names retain their original token extent but expose the decoded value.
fn function_name(raw: &str) -> String {
    let mut name = String::with_capacity(raw.len());
    let mut chars = raw.chars();
    while let Some(c) = chars.next() {
        if c != '`' {
            name.push(c);
            continue;
        }
        name.push(match chars.next().unwrap_or('`') {
            '0' => '\0',
            'a' => '\x07',
            'b' => '\x08',
            'e' => '\x1b',
            'f' => '\x0c',
            'n' => '\n',
            'r' => '\r',
            't' => '\t',
            'v' => '\x0b',
            other => other,
        });
    }
    name
}
