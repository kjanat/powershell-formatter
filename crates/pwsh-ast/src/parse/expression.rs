use super::K;
use super::Mode;
use super::Node;
use super::NodeId;
use super::Op;
use super::Parser;
use super::Span;
use super::Token;
use super::number;
use crate::StringConstantType as StringKind;
use crate::TokenFlags;

// TokenTraits' BinaryPrecedence bits. Equal powers associate to the left,
// including ?? and the three logical operators. Comma binds above range
// and forms a single ArrayLiteral. It separates arguments inside calls.
fn precedence(op: Op) -> Option<u8> {
    use Op::*;
    Some(match op {
        And | Or | Xor => 1,
        Band | Bor | Bxor => 2,
        Join | Ieq | Ine | Ige | Igt | Ilt | Ile | Ilike | Inotlike | Imatch | Inotmatch
        | Ireplace | Icontains | Inotcontains | Iin | Inotin | Isplit | Ceq | Cne | Cge | Cgt
        | Clt | Cle | Clike | Cnotlike | Cmatch | Cnotmatch | Creplace | Ccontains
        | Cnotcontains | Cin | Cnotin | Csplit | Is | IsNot | As | Shl | Shr => 5,
        QuestionQuestion => 7,
        Plus | Minus => 9,
        Multiply | Divide | Rem => 10,
        Format => 12,
        DotDot => 13,
        _ => return None,
    })
}

fn prefix(op: Op) -> bool {
    matches!(
        op,
        Op::Plus
            | Op::Minus
            | Op::PlusPlus
            | Op::MinusMinus
            | Op::Not
            | Op::Bnot
            | Op::Exclaim
            | Op::Join
            | Op::Isplit
            | Op::Csplit
    )
}

enum Prefix {
    Operator(Token),
    Comma(Span),
    Cast(NodeId),
    Attribute(NodeId),
}

impl Parser<'_> {
    pub(super) async fn expression(&mut self, allow_comma: bool) -> NodeId {
        let condition = self.binary(allow_comma).await;
        if self.operator() != Some(Op::QuestionMark) {
            return condition;
        }
        self.input.advance();
        self.newlines();
        let if_true = self
            .nested(async move |p| p.expression(allow_comma).await)
            .await;
        self.newlines_before(K::Operator(crate::OperatorKind::TernaryColon));
        let if_false = if self.operator() == Some(Op::Colon) {
            self.input.advance();
            self.newlines();
            self.nested(async move |p| p.expression(allow_comma).await)
                .await
        } else {
            self.hole("MissingColonInTernaryExpression", self.input.position())
        };
        self.add(
            self.span(condition).join(&self.span(if_false)),
            Node::TernaryExpression {
                condition,
                if_true,
                if_false,
            },
        )
    }

    // Shift higher-precedence operators, reducing left-associative peers
    // before shifting the next operator. Only precedence levels need storage.
    async fn binary(&mut self, allow_comma: bool) -> NodeId {
        let mut left = self.binary_operand(allow_comma, None).await;
        let mut pending = Vec::new();
        while let Some(power) = self.operator().and_then(precedence) {
            while pending.last().is_some_and(|&(_, _, prev)| prev >= power) {
                let (lhs, token, _) = pending.pop().unwrap();
                left = self.binary_node(lhs, token, left);
            }
            let token = self.input.advance().unwrap();
            pending.push((left, token, power));
            self.newlines();
            left = self.binary_operand(allow_comma, Some(token.span.end)).await;
        }
        while let Some((lhs, token, _)) = pending.pop() {
            left = self.binary_node(lhs, token, left);
        }
        left
    }

    fn binary_node(&mut self, left: NodeId, token: Token, right: NodeId) -> NodeId {
        self.add(
            self.span(left).join(&self.span(right)),
            Node::BinaryExpression {
                left,
                right,
                operator: self.syntax(token),
                error_position: token.span,
            },
        )
    }

    async fn binary_operand(&mut self, allow_comma: bool, after: Option<usize>) -> NodeId {
        self.input.set_mode(Mode::ExprOperand);
        // Preserve the next operator or statement. Even across newlines
        // the insertion belongs immediately after the preceding operator.
        let mut left = if let Some(at) = after
            && self.kind() != Some(K::Comma)
            && !self.can_start_operand()
        {
            self.hole("ExpectedValueExpression", at)
        } else {
            self.unary().await
        };
        if allow_comma && self.kind() == Some(K::Comma) {
            let mut elements = vec![left];
            while self.take(K::Comma).is_some() {
                self.newlines();
                elements.push(self.unary().await);
            }
            left = self.add(self.range(&elements), Node::ArrayLiteral { elements });
        }
        left
    }

    pub(super) async fn unary(&mut self) -> NodeId {
        let mut prefixes = Vec::new();
        let child = loop {
            self.input.set_mode(Mode::ExprOperand);
            let Some(token) = self.input.peek() else {
                break self.hole("ExpectedValueExpression", self.input.position());
            };
            if token.kind == K::LBracket {
                if let Some(id) = self.bracket_operand(&mut prefixes).await {
                    break id;
                }
                continue;
            } else if token.kind == K::Comma {
                self.input.advance();
                prefixes.push(Prefix::Comma(token.span));
            } else if token.operator(self.source).is_some_and(prefix) {
                self.input.advance();
                prefixes.push(Prefix::Operator(token));
            } else {
                let primary = self.primary(false).await;
                break self.postfix(primary).await;
            }
            self.newlines();
        };
        self.apply_prefixes(prefixes, child)
    }

    // A type can complete the operand or prefix a following expression.
    async fn bracket_operand(&mut self, prefixes: &mut Vec<Prefix>) -> Option<NodeId> {
        // Attribute arguments distinguish [A()] from a cast or type.
        self.input.checkpoint();
        self.input.advance();
        self.newlines();
        let errors = self.errors.len();
        let attribute = self.type_name(true).await.is_some() && self.kind() == Some(K::LParen);
        self.errors.truncate(errors);
        self.input.rewind();
        if attribute {
            let id = self
                .nested(async move |p| p.attribute().await.expect("looked ahead at attribute"))
                .await;
            let span = self.span(id);
            if !self.can_start_operand() {
                self.errors.push(super::ParseError {
                    phase: super::DiagnosticPhase::Syntax,
                    id: "UnexpectedAttribute",
                    span,
                    incomplete_input: span.end == self.input.end_offset(),
                    synthetic_eof: false,
                });
                return Some(self.add(
                    span,
                    Node::ErrorExpression {
                        nested_ast: Some(vec![id]),
                    },
                ));
            }
            prefixes.push(Prefix::Attribute(id));
            return None;
        }
        let (span, type_name) = self.bracket_type().await;
        // An adjacent dot belongs to the type, even in [int].2.
        // With whitespace, [int] .2 converts a decimal instead.
        self.input.set_mode(Mode::ExprOperator);
        let member = self.operator() == Some(Op::Dot) && self.input.leading_trivia().is_empty();
        let plus = self.operator() == Some(Op::Plus);
        if !plus && !member {
            self.input.set_mode(Mode::ExprOperand);
        }
        if member || !self.can_start_operand() {
            let id = self.add(span, Node::TypeExpression { type_name });
            return Some(self.postfix(id).await);
        }
        prefixes.push(Prefix::Cast(
            self.add(span, Node::TypeConstraint { type_name }),
        ));
        if plus {
            prefixes.push(Prefix::Operator(self.input.advance().unwrap()));
        }
        self.newlines();
        None
    }

    // Keep temporary nodes out of the stack frame retained while parsing
    // nested operands, particularly strings containing subexpressions.
    fn apply_prefixes(&mut self, prefixes: Vec<Prefix>, mut child: NodeId) -> NodeId {
        for p in prefixes.into_iter().rev() {
            let (span, node) = match p {
                Prefix::Attribute(attribute) => (
                    self.span(attribute),
                    Node::AttributedExpression { attribute, child },
                ),
                Prefix::Cast(type_constraint) => (
                    self.span(type_constraint),
                    Node::ConvertExpression {
                        type_constraint,
                        child,
                    },
                ),
                Prefix::Comma(span) => (
                    span,
                    Node::ArrayLiteral {
                        elements: vec![child],
                    },
                ),
                Prefix::Operator(t) => {
                    if matches!(t.operator(self.source), Some(Op::PlusPlus | Op::MinusMinus)) {
                        self.check_target(child, false, true);
                    }
                    (
                        t.span,
                        Node::UnaryExpression {
                            operator: self.syntax(t),
                            child,
                        },
                    )
                }
            };
            let extent = span.join(&self.span(child));
            if let Node::ConvertExpression {
                type_constraint, ..
            } = &node
                && let Node::TypeConstraint { type_name } = self.tree.node(*type_constraint)
                && type_name.full_name.eq_ignore_ascii_case("ordered")
                && !matches!(self.tree.node(child), Node::Hashtable { .. })
            {
                self.semantic_error("OrderedAttributeOnlyOnHashLiteralNode", extent);
            }
            child = self.add(extent, node);
        }
        self.input.set_mode(Mode::ExprOperator);
        child
    }

    // In [int],$x the comma separates elements. Only [int](,$x) casts
    // the single-element array.
    pub(super) fn can_start_operand(&mut self) -> bool {
        self.input.peek().is_some_and(|t| {
            matches!(
                t.kind,
                K::Variable
                    | K::SplattedVariable
                    | K::Number
                    | K::LCurly
                    | K::AtCurly
                    | K::AtParen
                    | K::DollarParen
                    | K::LParen
                    | K::LBracket
            ) || t.kind.is_string()
                || t.operator(self.source).is_some_and(prefix)
        })
    }

    pub(super) fn variable(&mut self, t: Token, argument: bool) -> Node {
        let splatted = t.kind == K::SplattedVariable;
        if splatted && !argument {
            self.semantic_error("SplattingNotPermitted", t.span);
        }
        let text = &t.text(self.source)[1..];
        let path = if let Some(braced) = text.strip_prefix('{') {
            let mut chars = braced.strip_suffix('}').unwrap_or(braced).chars();
            let mut out = String::new();
            while let Some(c) = chars.next() {
                out.push(if c == '`' {
                    chars.next().unwrap_or(c)
                } else {
                    c
                });
            }
            out
        } else {
            text.to_string()
        };
        let variable_path = if path
            .get(..6)
            .is_some_and(|s| s.eq_ignore_ascii_case("using:"))
        {
            path[6..].into()
        } else {
            path
        };
        Node::VariableExpression {
            variable_path,
            splatted,
        }
    }

    pub(super) fn is_using(&self, receiver: NodeId) -> bool {
        matches!(self.tree.node(receiver), Node::VariableExpression { .. })
            && self.span(receiver).text(self.source)[1..]
                .trim_start_matches('{')
                .get(..6)
                .is_some_and(|s| s.eq_ignore_ascii_case("using:"))
    }

    pub(super) async fn primary(&mut self, argument: bool) -> NodeId {
        let Some(t) = self.input.peek() else {
            return self.hole("ExpectedValueExpression", self.input.position());
        };
        if matches!(
            t.kind,
            K::Semicolon | K::Newline | K::Pipe | K::RCurly | K::RParen | K::RBracket
        ) || t.operator(self.source) == Some(Op::Colon)
        {
            return self.hole("ExpectedValueExpression", self.input.position());
        }
        self.input.advance();
        let node = match t.kind {
            K::Variable | K::SplattedVariable => self.variable(t, argument),
            K::Number => match number::parse(t.text(self.source)) {
                Some(value) => Node::ConstantExpression { value },
                None => {
                    self.error("BadNumericConstant", t.span);
                    Node::ErrorExpression { nested_ast: None }
                }
            },
            k if k.is_string() => return self.string(t).await,
            K::LParen => {
                return self
                    .nested(async move |p| {
                        p.newlines();
                        let pipeline = if matches!(
                            p.kind(),
                            None | Some(K::RParen | K::Semicolon | K::RCurly)
                        ) {
                            let at = p.missing("ExpectedExpression", t.span.end);
                            p.add(
                                at,
                                Node::ErrorStatement {
                                    kind: None,
                                    nested_ast: None,
                                    flags: None,
                                    conditions: None,
                                    bodies: None,
                                },
                            )
                        } else {
                            p.pipeline().await
                        };
                        p.newlines_before(K::RParen);
                        let end = p.close(K::RParen, "MissingEndParenthesisInExpression");
                        p.add(t.span.join(&end), Node::ParenExpression { pipeline })
                    })
                    .await;
            }
            K::DollarParen | K::AtParen => return self.subexpression(t).await,
            K::AtCurly => return self.nested(async move |p| p.hashtable(t.span).await).await,
            K::LCurly => {
                return self
                    .nested(async move |p| {
                        let script_block = p.script(Some(t.span)).await;
                        p.add(
                            p.span(script_block),
                            Node::ScriptBlockExpression { script_block },
                        )
                    })
                    .await;
            }
            _ => {
                self.error("UnexpectedToken", t.span);
                Node::ErrorExpression { nested_ast: None }
            }
        };
        self.add(t.span, node)
    }

    pub(super) async fn subexpression(&mut self, t: Token) -> NodeId {
        self.nested(async move |p| {
            let (extent, traps, statements) = p.statements(Some(K::RParen)).await;
            let sub_expression = p.add(extent, Node::StatementBlock { statements, traps });
            let end = if let Some(close) = p.take(K::RParen) {
                close.span
            } else {
                p.expected_token("MissingEndParenthesisInSubexpression");
                Span::new(t.span.start, t.span.end.max(extent.end))
            };
            let node = if t.kind == K::AtParen {
                Node::ArrayExpression { sub_expression }
            } else {
                Node::SubExpression { sub_expression }
            };
            p.add(t.span.join(&end), node)
        })
        .await
    }

    pub(super) async fn bareword(&mut self, t: Token) -> NodeId {
        if t.kind == K::Generic
            && t.text(self.source)
                .contains(super::interpolation::is_special)
        {
            return self.expandable(t.span, t.span, StringKind::BareWord).await;
        }
        self.add(
            t.span,
            Node::StringConstantExpression {
                value: t.text(self.source).into(),
                string_constant_type: StringKind::BareWord,
            },
        )
    }

    async fn string(&mut self, t: Token) -> NodeId {
        let raw = t.text(self.source);
        let here = matches!(t.kind, K::HereStringLiteral | K::HereStringExpandable);
        let single = matches!(t.kind, K::StringLiteral | K::HereStringLiteral);
        let s = if here { &raw[1..] } else { raw };
        let mut chars = s.chars();
        chars.next();
        let mut start = t.span.end - chars.as_str().len();
        if !t.flags.contains(TokenFlags::UNTERMINATED) {
            if here {
                chars.next_back();
            }
            chars.next_back();
        }
        let inner = chars.as_str();
        let (inner, string_constant_type) = if here {
            let body = inner.trim_start_matches([' ', '\t']);
            let value = body
                .strip_prefix("\r\n")
                .or_else(|| body.strip_prefix(['\r', '\n']))
                .unwrap_or(body);
            start += inner.len() - value.len();
            let value = value
                .strip_suffix("\r\n")
                .or_else(|| value.strip_suffix(['\n', '\r']))
                .unwrap_or(value);
            (
                value,
                if single {
                    StringKind::SingleQuotedHereString
                } else {
                    StringKind::DoubleQuotedHereString
                },
            )
        } else {
            (
                inner,
                if single {
                    StringKind::SingleQuoted
                } else {
                    StringKind::DoubleQuoted
                },
            )
        };
        if !single && inner.contains(super::interpolation::is_special) {
            return self
                .expandable(
                    t.span,
                    Span::new(start, start + inner.len()),
                    string_constant_type,
                )
                .await;
        }
        let value = if here {
            inner.into()
        } else {
            decode_quotes(inner, single)
        };
        self.add(
            t.span,
            Node::StringConstantExpression {
                value,
                string_constant_type,
            },
        )
    }

    pub(super) async fn member_access(&mut self, mut receiver: NodeId) -> NodeId {
        let using = self.is_using(receiver);
        loop {
            self.input.set_mode(Mode::ExprOperator);
            let Some(t) = self.input.peek() else { break };
            if t.span.start != self.span(receiver).end {
                break;
            }
            let op = t.operator(self.source);
            if t.kind == K::LBracket || op == Some(Op::QuestionLBracket) {
                self.input.advance();
                self.newlines();
                self.input.set_mode(Mode::ExprOperand);
                let (index, end) = if self.can_start_operand() || self.kind() == Some(K::Comma) {
                    let index = self.nested(async move |p| p.expression(true).await).await;
                    self.newlines_before(K::RBracket);
                    (index, self.close(K::RBracket, "MissingEndSquareBracket"))
                } else {
                    self.missing("MissingArrayIndexExpression", t.span.end);
                    let index = self.add(t.span, Node::ErrorExpression { nested_ast: None });
                    (index, self.take(K::RBracket).map_or(t.span, |r| r.span))
                };
                receiver = self.add(
                    self.span(receiver).join(&end),
                    Node::IndexExpression {
                        target: receiver,
                        index,
                        null_conditional: op == Some(Op::QuestionLBracket),
                    },
                );
            } else if matches!(op, Some(Op::Dot | Op::QuestionDot | Op::ColonColon)) {
                self.input.advance();
                self.newlines();
                receiver = self.member(receiver, op.unwrap()).await;
            } else {
                break;
            }
        }
        if using {
            if let Some(invalid) = self.invalid_using(receiver) {
                self.semantic_error("InvalidUsingExpression", self.span(invalid));
            }
            receiver = self.add(
                self.span(receiver),
                Node::UsingExpression {
                    sub_expression: receiver,
                },
            );
        }
        receiver
    }

    async fn postfix(&mut self, primary: NodeId) -> NodeId {
        let mut receiver = self.member_access(primary).await;
        if matches!(self.operator(), Some(Op::PlusPlus | Op::MinusMinus)) {
            let t = self.input.advance().unwrap();
            self.check_target(receiver, false, true);
            let mut operator = self.syntax(t);
            operator.kind.insert_str(0, "Postfix");
            receiver = self.add(
                self.span(receiver).join(&t.span),
                Node::UnaryExpression {
                    operator,
                    child: receiver,
                },
            );
        }
        receiver
    }

    // Walk a using expression from the outside in. Constant subscripts
    // are resolved locally, while instance calls and dynamic names need
    // runspace state and cannot be captured.
    fn invalid_using(&self, mut id: NodeId) -> Option<NodeId> {
        loop {
            match self.tree.node(id) {
                Node::VariableExpression { .. } => return None,
                Node::MemberExpression {
                    expression, member, ..
                } if matches!(
                    self.tree.node(*member),
                    Node::StringConstantExpression { .. }
                ) =>
                {
                    id = *expression
                }
                Node::IndexExpression { target, index, .. } => {
                    if !self.constant_index(*index) {
                        return Some(*index);
                    }
                    id = *target;
                }
                _ => return Some(id),
            }
        }
    }

    fn constant_index(&self, index: NodeId) -> bool {
        let mut pending = vec![index];
        while let Some(id) = pending.pop() {
            match self.tree.node(id) {
                Node::StringConstantExpression { .. } | Node::ConstantExpression { .. } => {}
                Node::VariableExpression { variable_path, .. }
                    if ["true", "false", "null"]
                        .iter()
                        .any(|s| s.eq_ignore_ascii_case(variable_path)) => {}
                Node::ArrayLiteral { elements } => pending.extend(elements),
                Node::UnaryExpression { child, .. }
                | Node::CommandExpression {
                    expression: child, ..
                } => pending.push(*child),
                Node::ParenExpression { pipeline } => pending.push(*pipeline),
                Node::Pipeline {
                    pipeline_elements, ..
                } if pipeline_elements.len() == 1 => pending.push(pipeline_elements[0]),
                Node::BinaryExpression {
                    left,
                    right,
                    operator,
                    ..
                } if operator.kind != "DotDot" => pending.extend([left, right]),
                _ => return false,
            }
        }
        true
    }

    async fn member(&mut self, expression: NodeId, op: Op) -> NodeId {
        self.input.set_mode(Mode::ExprOperand);
        let member = match self.kind() {
            Some(K::Identifier | K::Generic | K::Keyword(_)) => {
                let token = self.input.advance().unwrap();
                self.bareword(token).await
            }
            Some(
                K::Variable
                | K::LParen
                | K::DollarParen
                | K::StringLiteral
                | K::StringExpandable
                | K::Number
                | K::LCurly
                | K::AtParen
                | K::AtCurly,
            ) => self.primary(false).await,
            _ => self.hole("MissingPropertyName", self.input.position()),
        };
        let is_static = op == Op::ColonColon;
        let null_conditional = op == Op::QuestionDot;
        let span = self.span(expression).join(&self.span(member));
        let generic_type_arguments = self.method_types().await;
        if self.kind() != Some(K::LParen) || !self.input.leading_trivia().is_empty() {
            return self.add(
                span,
                Node::MemberExpression {
                    expression,
                    member,
                    is_static,
                    null_conditional,
                },
            );
        }
        self.input.advance();
        let (end, arguments) = self.method_arguments().await;
        self.add(
            span.join(&end),
            Node::InvokeMemberExpression {
                expression,
                member,
                is_static,
                null_conditional,
                generic_type_arguments,
                arguments,
            },
        )
    }

    pub(super) async fn method_arguments(&mut self) -> (Span, Option<Vec<NodeId>>) {
        self.newlines();
        let mut args = Vec::new();
        if !matches!(self.kind(), Some(K::RParen | K::Comma)) {
            loop {
                args.push(self.nested(async move |p| p.expression(false).await).await);
                self.newlines_before(K::RParen);
                self.newlines_before(K::Comma);
                if self.take(K::Comma).is_none() {
                    break;
                }
                self.newlines();
                if matches!(self.kind(), None | Some(K::RParen | K::Comma)) {
                    self.missing("MissingExpressionAfterToken", self.input.position());
                    break;
                }
            }
        }
        let end = self.close(K::RParen, "MissingEndParenthesisInMethodCall");
        (end, (!args.is_empty()).then_some(args))
    }

    pub(super) fn check_target(&mut self, target: NodeId, destructure: bool, increment: bool) {
        let mut pending = vec![target];
        while let Some(id) = pending.pop() {
            match self.tree.node(id) {
                Node::VariableExpression { .. }
                | Node::IndexExpression {
                    null_conditional: false,
                    ..
                }
                | Node::InvokeMemberExpression {
                    null_conditional: false,
                    ..
                }
                | Node::MemberExpression {
                    null_conditional: false,
                    ..
                } => {}
                Node::ArrayLiteral { elements } if destructure => {
                    pending.extend(elements.iter().rev().copied())
                }
                Node::ConvertExpression { child, .. }
                | Node::AttributedExpression { child, .. } => pending.push(*child),
                Node::ParenExpression { pipeline } => pending.push(*pipeline),
                Node::Pipeline {
                    pipeline_elements, ..
                } if pipeline_elements.len() == 1 => pending.push(pipeline_elements[0]),
                Node::CommandExpression {
                    expression,
                    redirections,
                } if redirections.is_empty() => pending.push(*expression),
                _ => {
                    self.semantic_error(
                        if increment {
                            "OperatorRequiresVariableOrProperty"
                        } else {
                            "InvalidLeftHandSide"
                        },
                        self.span(id),
                    );
                }
            }
        }
    }
}

pub(super) fn decode_quotes(inner: &str, single: bool) -> String {
    let mut value = String::with_capacity(inner.len());
    let mut chars = inner.chars();
    while let Some(c) = chars.next() {
        // PowerShell keeps the second quote of a doubled pair,
        // including pairs of different typographic quotes.
        let quote = matches!(
            (single, c),
            (true, '\'' | '\u{2018}'..='\u{201b}') | (false, '"' | '\u{201c}'..='\u{201e}')
        );
        value.push(if quote { chars.next().unwrap_or(c) } else { c });
    }
    value
}
