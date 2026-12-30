//! Command-mode words, parameters and positional arguments.
use super::K;
use super::Mode;
use super::Node;
use super::NodeId;
use super::Op;
use super::Parser;
use super::Span;
use super::Token;
use crate::InvocationOperator;
use crate::OperatorKind;
use crate::StringConstantType;

impl Parser<'_> {
    pub(super) async fn command(&mut self) -> Option<NodeId> {
        let first = self.input.peek()?;
        let invocation_operator = match first.operator(self.source) {
            Some(Op::Ampersand) => InvocationOperator::Ampersand,
            Some(Op::Dot) => InvocationOperator::Dot,
            _ => InvocationOperator::Unknown,
        };
        let invoked = invocation_operator != InvocationOperator::Unknown;
        if invoked {
            self.input.advance();
        }
        // Once an expression has been ruled out, even punctuation can
        // start a command name (for example a Unix path).
        let mut command_elements = Vec::new();
        let mut redirections = Vec::new();
        let mut parameters = true;
        let mut end = first.span.end;
        loop {
            self.input.set_mode(Mode::CommandArgs);
            let Some(t) = self.input.peek() else { break };
            if !command_elements.is_empty() && self.redirection(&mut redirections).await {
                end = self.input.position();
                continue;
            }
            let element = match t.kind {
                K::Unknown
                    if t.text(self.source) == "`" && t.span.end == self.input.end_offset() =>
                {
                    self.input.advance();
                    self.errors.push(super::ParseError {
                        phase: super::DiagnosticPhase::Lexical,
                        id: "IncompleteString",
                        span: Span::new(t.span.end, t.span.end),
                        synthetic_eof: true,
                        incomplete_input: true,
                    });
                    break;
                }
                K::Comma => {
                    self.input.advance();
                    self.error("MissingArgument", t.span);
                    self.newlines();
                    end = t.span.end;
                    continue;
                }
                K::Operator(OperatorKind::StopParsing) => {
                    self.input.advance();
                    command_elements.push(self.bareword(t).await);
                    let span = if let Some(raw) = self.take(K::RawArgument) {
                        raw.span
                    } else {
                        let at = self
                            .input
                            .leading_trivia()
                            .last()
                            .map_or(t.span.end, |ws| ws.span.end);
                        Span::new(at, at)
                    };
                    end = span.end;
                    command_elements.push(self.add(
                        span,
                        Node::StringConstantExpression {
                            value: span.text(self.source).into(),
                            string_constant_type: StringConstantType::BareWord,
                        },
                    ));
                    break;
                }
                _ if t.text(self.source) == "--" => {
                    self.input.advance();
                    let id = if parameters {
                        self.parameter(t).await
                    } else {
                        self.bareword(t).await
                    };
                    parameters = false;
                    id
                }
                K::Operator(OperatorKind::Redirection) => {
                    self.input.advance();
                    self.bareword(t).await
                }
                _ if command_elements.is_empty() => {
                    let Some(name) = self.command_argument(true).await else {
                        break;
                    };
                    name
                }
                K::Parameter if parameters => {
                    self.input.advance();
                    self.parameter(t).await
                }
                _ => match self.argument_list(true).await {
                    Some(id) => id,
                    None => break,
                },
            };
            end = self.span(element).end;
            command_elements.push(element);
        }
        if command_elements.is_empty() {
            if invoked {
                self.error("MissingExpression", first.span);
            }
            return None;
        }
        Some(self.add(
            Span::new(first.span.start, end),
            Node::Command {
                command_elements,
                redirections,
                invocation_operator,
                defining_keyword: None,
            },
        ))
    }

    pub(super) async fn parameter(&mut self, token: Token) -> NodeId {
        let mut text = token.text(self.source).chars();
        text.next();
        let name = text.as_str();
        let (parameter_name, argument) = if let Some(name) = name.strip_suffix(':') {
            let argument = self.argument_list(false).await;
            if argument.is_none() && self.kind() != Some(K::Comma) {
                self.error(
                    "ParameterRequiresArgument",
                    Span::new(token.span.end, token.span.end),
                );
            }
            (name, argument)
        } else {
            (name, None)
        };
        let span = argument.map_or(token.span, |id| token.span.join(&self.span(id)));
        self.add(
            span,
            Node::CommandParameter {
                argument,
                parameter_name: parameter_name.into(),
                error_position: token.span,
            },
        )
    }

    // In command mode commas group a single argument, including after -Name:.
    // Whitespace alone separates independent command elements.
    pub(super) async fn argument_list(&mut self, allow_splat: bool) -> Option<NodeId> {
        let first = self.command_argument(allow_splat).await?;
        if self.kind() != Some(K::Comma) {
            return Some(first);
        }
        let mut elements = vec![first];
        while let Some(comma) = self.take(K::Comma) {
            self.newlines();
            let Some(next) = self.command_argument(allow_splat).await else {
                self.missing("MissingExpression", comma.span.end);
                return Some(self.add(
                    self.span(first).join(&comma.span),
                    Node::ErrorExpression {
                        nested_ast: Some(elements),
                    },
                ));
            };
            elements.push(next);
        }
        if allow_splat {
            for &element in &elements {
                if matches!(
                    self.tree.node(element),
                    Node::VariableExpression { splatted: true, .. }
                ) {
                    self.semantic_error("SplattingNotPermittedInArgumentList", self.span(element));
                }
            }
        }
        Some(self.add(self.range(&elements), Node::ArrayLiteral { elements }))
    }

    pub(super) async fn command_argument(&mut self, allow_splat: bool) -> Option<NodeId> {
        self.input.set_mode(Mode::CommandArgs);
        let t = self.input.peek()?;
        if t.text(self.source) == "--" {
            return None;
        }
        match t.kind {
            K::Newline
            | K::Semicolon
            | K::RParen
            | K::RCurly
            | K::Comma
            | K::AndAnd
            | K::OrOr
            | K::Pipe
            | K::Operator(OperatorKind::Redirection | OperatorKind::Invocation) => None,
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
                let value = self.primary(allow_splat).await;
                let id = self.member_access(value).await;
                if allow_splat && id != value && t.kind == K::SplattedVariable {
                    self.semantic_error("SplattingNotPermitted", t.span);
                }
                self.input.set_mode(Mode::CommandArgs);
                Some(id)
            }
            _ => {
                self.input.advance();
                if t.kind == K::Operator(OperatorKind::StopParsing) {
                    self.input.cancel_verbatim();
                }
                Some(self.bareword(t).await)
            }
        }
    }
}
