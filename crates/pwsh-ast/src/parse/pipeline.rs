//! Assignments enclose the entire right-hand statement. Pipelines bind
//! tighter than && and ||, which group left to right at the same precedence.
use super::K;
use super::Mode;
use super::Node;
use super::NodeId;
use super::Op;
use super::Parser;
use super::Span;
use super::Token;
use crate::Keyword;
use crate::OperatorKind;

impl Parser<'_> {
    pub(super) async fn statement(&mut self, rhs: bool) -> NodeId {
        let at = self.input.position();
        if rhs {
            self.newlines();
        }
        self.try_statement(rhs).await.unwrap_or_else(|| {
            let span = self.missing("ExpectedValueExpression", at);
            self.error_statement(span, None, None)
        })
    }

    pub(super) async fn try_statement(&mut self, rhs: bool) -> Option<NodeId> {
        self.input.set_mode(Mode::StatementStart);
        use Keyword::*;
        match self.kind() {
            Some(K::Keyword(If)) => return Some(self.nested(Self::if_statement).await),
            Some(K::Keyword(Configuration)) => {
                if let Some(kind) = self.context.configuration {
                    return Some(
                        self.nested(async move |p| p.configuration(kind).await)
                            .await,
                    );
                }
                self.unavailable_configuration();
                return None;
            }
            Some(K::Generic | K::Identifier) if self.is_dynamic_keyword() => {
                return Some(self.nested(Self::dynamic_keyword).await);
            }
            Some(K::Keyword(Data)) => return Some(self.nested(Self::data_statement).await),
            Some(K::Keyword(Using)) => return Some(self.nested(Self::misplaced_using).await),
            Some(K::Keyword(Parallel | Sequence)) => {
                return Some(self.nested(Self::legacy_block).await);
            }
            Some(K::Keyword(Class | Enum)) => {
                return Some(
                    self.nested(async move |p| p.type_definition(vec![]).await)
                        .await,
                );
            }
            Some(K::LBracket)
                if matches!(
                    self.declaration_after_attributes().await,
                    Some(Class | Enum)
                ) =>
            {
                return Some(
                    self.nested(async move |p| {
                        let attributes = p.attributes().await;
                        p.input.set_mode(Mode::StatementStart);
                        p.type_definition(attributes).await
                    })
                    .await,
                );
            }
            Some(K::Keyword(Function | Filter | Workflow)) => {
                return Some(self.nested(Self::function).await);
            }
            Some(K::Keyword(Try | Trap)) => return Some(self.nested(Self::exception).await),
            Some(K::Keyword(Break | Continue | Throw | Return | Exit)) => {
                return Some(self.nested(Self::jump).await);
            }
            Some(K::Label | K::Keyword(For | Foreach | While | Do | Switch)) => {
                return Some(self.nested(Self::loop_statement).await);
            }
            _ => {}
        }
        self.try_pipeline(rhs).await
    }

    pub(super) async fn pipeline(&mut self) -> NodeId {
        let at = self.input.position();
        self.try_pipeline(false).await.unwrap_or_else(|| {
            let span = self.missing("ExpectedValueExpression", at);
            self.error_statement(span, None, None)
        })
    }

    // Keywords in a pipeline position name commands. Only an assignment's
    // right side can re-enter full statement grammar from here.
    pub(super) async fn try_pipeline(&mut self, rhs: bool) -> Option<NodeId> {
        let mark = self.checkpoint();
        let mut first = self.stage_expression().await;
        if let Some(left) = first
            && let Some(t) = self.take(K::Operator(OperatorKind::Assignment))
        {
            self.check_target(left, t.operator(self.source) == Some(Op::Equals), false);
            let right = self.nested(async move |p| p.statement(true).await).await;
            return Some(self.add(
                self.span(left).join(&self.span(right)),
                Node::AssignmentStatement {
                    left,
                    right,
                    operator: self.syntax(t),
                    error_position: t.span,
                },
            ));
        }

        let mut chain: Option<(NodeId, Token)> = None;
        loop {
            let start = self.input.peek();
            let pipeline_elements = self.pipeline_elements(first.take()).await;
            if pipeline_elements.is_empty() {
                let (lhs, op) = chain?;
                if let Some(t) = start {
                    if t.kind != K::Operator(OperatorKind::Invocation) {
                        self.error("EmptyPipelineChainElement", op.span.join(&t.span));
                    }
                    let span = self.span(lhs).join(&op.span);
                    return Some(self.error_statement(span, Some(op), Some(lhs)));
                }
                return Some(lhs);
            }
            let span = self.range(&pipeline_elements);
            let background = self.operator() == Some(Op::Ampersand);
            if background {
                self.input.advance();
                if matches!(self.kind(), Some(K::AndAnd | K::OrOr)) {
                    let end = self.input.advance().unwrap().span;
                    let start = chain.map_or(span, |(lhs, _)| self.span(lhs));
                    self.error("BackgroundOperatorInPipelineChain", end);
                    self.rewind(mark);
                    return Some(self.error_statement(start.join(&end), None, None));
                }
            }
            let next = if matches!(self.kind(), Some(K::AndAnd | K::OrOr)) {
                let op = self.input.advance().unwrap();
                self.newlines();
                if self.kind().is_none() {
                    self.missing("EmptyPipelineChainElement", op.span.end);
                    None
                } else {
                    Some(op)
                }
            } else {
                None
            };
            // Assignment RHSs omit the wrapper only for a lone foreground
            // expression. A command, chain or background job retains it.
            if rhs
                && !background
                && next.is_none()
                && chain.is_none()
                && pipeline_elements.len() == 1
                && matches!(
                    self.tree.node(pipeline_elements[0]),
                    Node::CommandExpression { .. }
                )
            {
                return Some(pipeline_elements[0]);
            }
            let pipeline = self.add(
                span,
                Node::Pipeline {
                    pipeline_elements,
                    background: background && chain.is_none(),
                },
            );
            let lhs = match chain {
                Some((lhs_pipeline_chain, op)) => self.add(
                    self.span(lhs_pipeline_chain).join(&span),
                    Node::PipelineChain {
                        lhs_pipeline_chain,
                        rhs_pipeline: pipeline,
                        operator: self.syntax(op),
                        background,
                    },
                ),
                None => pipeline,
            };
            let Some(op) = next else { return Some(lhs) };
            chain = Some((lhs, op));
            first = self.stage_expression().await;
        }
    }

    async fn stage_expression(&mut self) -> Option<NodeId> {
        self.input.set_mode(Mode::StatementStart);
        if self.can_start_operand() || self.kind() == Some(K::Comma) {
            Some(self.expression(true).await)
        } else {
            None
        }
    }

    async fn pipeline_elements(&mut self, mut expression: Option<NodeId>) -> Vec<NodeId> {
        let mut elements = Vec::new();
        let mut pipe: Option<Token> = None;
        loop {
            if let Some(expr) = expression.take() {
                if !elements.is_empty() {
                    self.error("ExpressionsMustBeFirstInPipeline", self.span(expr));
                }
                let mut redirections = Vec::new();
                let mut span = self.span(expr);
                while self.kind() == Some(K::Operator(OperatorKind::Redirection)) {
                    let input = self.operator() == Some(Op::RedirectInStd);
                    self.redirection(&mut redirections).await;
                    span.end = if input {
                        self.span(expr).end
                    } else {
                        self.input.position()
                    };
                }
                elements.push(self.add(
                    span,
                    Node::CommandExpression {
                        expression: expr,
                        redirections,
                    },
                ));
            } else if let Some(command) = self.command().await {
                elements.push(command);
            } else if let Some(previous) = pipe
                && (!elements.is_empty() || self.kind() == Some(K::Pipe))
            {
                self.missing("EmptyPipeElement", previous.span.end);
            }
            let Some(next) = self.continuation() else {
                break;
            };
            if elements.is_empty() && pipe.is_none() {
                let incomplete_input = self.input.peek().is_none();
                self.errors.push(super::ParseError {
                    phase: super::DiagnosticPhase::Syntax,
                    id: "EmptyPipeElement",
                    span: next.span,
                    synthetic_eof: false,
                    incomplete_input,
                });
            }
            self.newlines();
            if self.kind().is_none() {
                self.missing("EmptyPipeElement", next.span.end);
                break;
            }
            pipe = Some(next);
            expression = self.stage_expression().await;
        }
        elements
    }

    // A pipe at the start of the next line continues a pipeline across
    // comments, but a blank line separates statements. Rewind all trivia
    // when this turns out to be a statement boundary.
    fn continuation(&mut self) -> Option<Token> {
        if self.kind() != Some(K::Newline) {
            return self.take(K::Pipe);
        }
        self.input.checkpoint();
        self.input.advance();
        while self.kind() == Some(K::Newline)
            && self
                .input
                .leading_trivia()
                .iter()
                .any(|t| t.kind.is_comment())
        {
            self.input.advance();
        }
        // A leading || also continues the statement, at chain precedence.
        if matches!(self.kind(), Some(K::Pipe | K::OrOr)) {
            self.input.commit();
            self.take(K::Pipe)
        } else {
            self.input.rewind();
            None
        }
    }

    fn error_statement(
        &mut self,
        span: Span,
        kind: Option<Token>,
        child: Option<NodeId>,
    ) -> NodeId {
        self.add(
            span,
            Node::ErrorStatement {
                nested_ast: child.map(|id| vec![id]),
                kind: kind.map(|t| self.syntax(t)),
                flags: None,
                conditions: None,
                bodies: None,
            },
        )
    }
}
