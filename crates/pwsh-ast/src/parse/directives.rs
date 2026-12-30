//! File-scoped imports and restricted data sections. Names and module
//! specifications are syntax only, never passed to a loader or command host.
use super::K;
use super::Mode;
use super::Node;
use super::NodeId;
use super::Parser;
use super::Span;
use crate::InvocationOperator;
use crate::Keyword;
use crate::UsingKind;

impl Parser<'_> {
    pub(super) async fn using_directives(&mut self) -> Vec<NodeId> {
        let mut directives = vec![];
        while self.kind() == Some(K::Keyword(Keyword::Using)) {
            if let Some(id) = self.using_statement().await {
                directives.push(id);
                if let Some(next) = self.input.peek()
                    && !matches!(next.kind, K::Newline | K::Semicolon)
                {
                    self.error("MissingStatementTerminator", next.span);
                    break;
                }
            }
            self.input.set_mode(Mode::StatementStart);
            self.separators();
        }
        directives
    }

    pub(super) async fn misplaced_using(&mut self) -> NodeId {
        let start = self.input.peek().unwrap().span;
        // Misplaced directives stay in the statement list for recovery.
        let id = self
            .using_statement()
            .await
            .unwrap_or_else(|| self.partial(Span::new(start.start, self.input.position()), vec![]));
        self.error("UsingMustBeAtStartOfScript", self.span(id));
        id
    }

    async fn using_statement(&mut self) -> Option<NodeId> {
        let start = self.input.advance().unwrap().span;
        self.input.set_mode(Mode::UsingDirective);
        let kind = self.input.peek().and_then(|t| match t.kind {
            K::Keyword(Keyword::Module) => Some(UsingKind::Module),
            K::Keyword(Keyword::Namespace) => Some(UsingKind::Namespace),
            K::Keyword(Keyword::Assembly) => Some(UsingKind::Assembly),
            _ if t.text(self.source).eq_ignore_ascii_case("type") => Some(UsingKind::Type),
            _ if t.text(self.source).eq_ignore_ascii_case("command") => Some(UsingKind::Command),
            _ => None,
        });
        let Some(using_kind) = kind else {
            self.missing("MissingUsingStatementDirective", start.end);
            return None;
        };
        self.input.advance();
        let mark = self.checkpoint();
        let Some(item) = self
            .using_item("MissingUsingItemName", using_kind == UsingKind::Module)
            .await
        else {
            self.rewind(mark);
            return None;
        };
        let (name, module_specification) = if matches!(self.tree.node(item), Node::Hashtable { .. })
        {
            (None, Some(item))
        } else {
            (Some(item), None)
        };
        self.input.set_mode(Mode::CommandArgs);
        let alias = if using_kind != UsingKind::Assembly
            && name.is_some()
            && self
                .input
                .peek()
                .is_some_and(|t| t.text(self.source) == "=")
        {
            self.input.advance();
            let Some(alias) = self.using_item("MissingNamespaceAlias", false).await else {
                self.rewind(mark);
                return None;
            };
            Some(alias)
        } else if matches!(using_kind, UsingKind::Type | UsingKind::Command) {
            self.missing("MissingEqualsInUsingAlias", self.span(item).end);
            self.rewind(mark);
            return None;
        } else {
            None
        };
        let span = start.join(&self.span(alias.unwrap_or(item)));
        if alias.is_some() {
            self.semantic_error("UsingStatementNotSupported", span);
        } else if using_kind == UsingKind::Namespace
            && let Node::StringConstantExpression { value, .. } = self.tree.node(item)
            && !value.split('.').all(valid_identifier)
        {
            self.semantic_error("InvalidNamespaceValue", self.span(item));
        }
        Some(self.add(
            span,
            Node::UsingStatement {
                using_kind,
                name,
                module_specification,
                alias,
            },
        ))
    }

    async fn using_item(&mut self, missing: &'static str, allow_spec: bool) -> Option<NodeId> {
        let at = self.input.position();
        let Some(item) = self.command_argument(false).await else {
            self.missing(missing, at);
            return None;
        };
        let mut span = self.span(item);
        while let Some(comma) = self.take(K::Comma) {
            self.newlines();
            let Some(extra) = self.command_argument(false).await else {
                self.missing("MissingExpression", comma.span.end);
                span = span.join(&comma.span);
                break;
            };
            span = span.join(&self.span(extra));
        }
        if span == self.span(item)
            && (matches!(self.tree.node(item), Node::StringConstantExpression { .. })
                || allow_spec && matches!(self.tree.node(item), Node::Hashtable { .. }))
        {
            Some(item)
        } else {
            self.error("InvalidValueForUsingItemName", span);
            None
        }
    }

    pub(super) async fn data_statement(&mut self) -> NodeId {
        let start = self.input.advance().unwrap().span;
        self.input.set_mode(Mode::CommandArgs);
        let variable = self
            .take(K::Generic)
            .map(|t| t.text(self.source).to_owned());
        let mut commands_allowed = vec![];
        if let Some(option) = self.take(K::Parameter) {
            if super::option_name(
                option.text(self.source).trim_end_matches(':'),
                &["-supportedcommand"],
            )
            .is_none()
            {
                self.error("InvalidParameterForDataSectionStatement", option.span);
                return self.partial(start.join(&option.span), vec![]);
            }
            loop {
                let at = self.input.position();
                self.newlines();
                let Some(id) = self.command_argument(false).await else {
                    let end =
                        self.missing("MissingValueForSupportedCommandInDataSectionStatement", at);
                    return self.partial(start.join(&end), commands_allowed);
                };
                commands_allowed.push(id);
                if self.take(K::Comma).is_none() {
                    break;
                }
            }
        }
        self.newlines_before(K::LCurly);
        if self.kind() != Some(K::LCurly) {
            let end = self.missing("MissingStatementBlockForDataSection", self.input.position());
            return self.partial(start.join(&end), commands_allowed);
        }
        let body = self.block().await;
        self.check_data(body, &commands_allowed);
        self.add(
            start.join(&self.span(body)),
            Node::DataStatement {
                variable,
                commands_allowed,
                body,
            },
        )
    }

    // Check literal allowlists only. A variable in -SupportedCommand makes
    // the set unknowable at parse time. Never attempt to resolve its value.
    fn check_data(&mut self, body: NodeId, commands: &[NodeId]) {
        let mut allowed = std::collections::HashSet::from(["convertfrom-stringdata".to_owned()]);
        let mut dynamic = false;
        for &id in commands {
            if let Node::StringConstantExpression { value, .. } = self.tree.node(id) {
                allowed.insert(value.to_ascii_lowercase());
            } else {
                dynamic = true;
            }
        }
        let mut pending = vec![body];
        while let Some(id) = pending.pop() {
            let node = self.tree.node(id);
            let error = match node {
                Node::Command {
                    invocation_operator: InvocationOperator::Dot,
                    ..
                } => Some("DotSourcingNotSupportedInDataSection"),
                Node::Command {
                    command_elements, ..
                } => {
                    let name = command_elements.first().map(|&first| self.tree.node(first));
                    match name {
                        Some(Node::StringConstantExpression { value, .. }) => (!dynamic
                            && !allowed.contains(&value.to_ascii_lowercase()))
                        .then_some("CmdletNotInAllowedListForDataSection"),
                        _ => Some("OperatorNotSupportedInDataSection"),
                    }
                }
                Node::VariableExpression { variable_path, .. } => {
                    match variable_path.to_ascii_lowercase().as_str() {
                        "true" | "false" | "null" | "psculture" | "psuiculture" => None,
                        _ => Some("VariableReferenceNotSupportedInDataSection"),
                    }
                }
                Node::AssignmentStatement { .. } => {
                    Some("AssignmentStatementNotSupportedInDataSection")
                }
                Node::InvokeMemberExpression { .. } => Some("MethodCallNotSupportedInDataSection"),
                Node::FileRedirection { .. } | Node::MergingRedirection { .. } => {
                    Some("RedirectionNotSupportedInDataSection")
                }
                Node::ScriptBlock { .. } => Some("ScriptBlockNotSupportedInDataSection"),
                Node::FunctionDefinition { .. } => {
                    Some("FunctionDeclarationNotSupportedInDataSection")
                }
                Node::DataStatement { .. } => Some("DataSectionStatementNotSupportedInDataSection"),
                Node::SwitchStatement { .. } => Some("SwitchStatementNotSupportedInDataSection"),
                Node::TryStatement { .. } => Some("TryStatementNotSupportedInDataSection"),
                Node::TrapStatement { .. } => Some("TrapStatementNotSupportedInDataSection"),
                Node::DoUntilStatement { .. } | Node::DoWhileStatement { .. } => {
                    Some("DoWhileStatementNotSupportedInDataSection")
                }
                Node::ForEachStatement { .. } => Some("ForeachStatementNotSupportedInDataSection"),
                Node::MemberExpression { .. } => Some("PropertyReferenceNotSupportedInDataSection"),
                Node::IndexExpression { .. } => Some("ArrayReferenceNotSupportedInDataSection"),
                Node::WhileStatement { .. } | Node::ForStatement { .. } => {
                    Some("ForWhileStatementNotSupportedInDataSection")
                }
                Node::ReturnStatement { .. }
                | Node::BreakStatement { .. }
                | Node::ContinueStatement { .. }
                | Node::ThrowStatement { .. }
                | Node::ExitStatement { .. } => {
                    Some("FlowControlStatementNotSupportedInDataSection")
                }
                _ => None,
            };
            let old_len = pending.len();
            node.append_children(&mut pending);
            pending[old_len..].reverse();
            if let Some(error) = error {
                self.semantic_error(error, self.span(id));
            }
        }
    }
}

fn valid_identifier(part: &str) -> bool {
    let mut chars = part.chars();
    chars.next().is_some_and(|c| c == '_' || c.is_alphabetic())
        && chars.all(|c| c == '_' || c.is_alphanumeric())
}
