//! Class and enum declarations. Types stay symbolic, including base classes
//! and interfaces that are unavailable in the host process.
use super::K;
use super::Mode;
use super::Node;
use super::NodeId;
use super::Op;
use super::Parser;
use super::Span;
use super::Token;
use crate::Keyword;
use crate::MemberAttributes;
use crate::StringConstantType;
use crate::TypeAttributes;

struct MemberHeader {
    start: Span,
    flags: MemberAttributes,
    attributes: Vec<NodeId>,
    ty: Option<NodeId>,
}

impl Parser<'_> {
    pub(super) fn type_definition(&mut self, attributes: Vec<NodeId>) -> NodeId {
        let Some(keyword) = self.input.advance() else {
            let span = self.range(&attributes);
            self.missing("MissingTypeBody", span.end);
            return self.partial(span, attributes);
        };
        let is_enum = keyword.kind == K::Keyword(Keyword::Enum);
        let start = attributes.first().map_or(keyword.span, |id| self.span(*id));
        self.input.set_mode(Mode::DefinitionName);
        let Some(name) = self.take(K::Identifier) else {
            self.missing("MissingNameAfterKeyword", keyword.span.end);
            return self.partial(start.join(&keyword.span), attributes);
        };
        let name = name.text(self.source);
        let mut base_types = vec![];
        self.input.set_mode(Mode::ExprOperator);
        self.newlines_before(K::Operator(crate::OperatorKind::TernaryColon));
        if self.operator() == Some(Op::Colon) {
            self.input.advance();
            loop {
                self.newlines();
                let Some(type_name) = self.type_name(false) else {
                    self.missing("MissingTypename", self.input.position());
                    break;
                };
                base_types.push(self.add(type_name.extent, Node::TypeConstraint { type_name }));
                self.newlines_before(K::Comma);
                if self.take(K::Comma).is_none() {
                    break;
                }
            }
        }
        self.newlines_before(K::LCurly);
        let Some(open) = self.take(K::LCurly) else {
            let end = self.missing("MissingTypeBody", self.input.position());
            return self.partial(
                start.join(&end),
                attributes.into_iter().chain(base_types).collect(),
            );
        };
        let mut members = Vec::new();
        let end = loop {
            self.separators();
            self.input.set_mode(Mode::ExprOperand);
            if let Some(close) = self.take(K::RCurly) {
                break close.span;
            }
            if matches!(self.kind(), None | Some(K::RBracket | K::RParen)) {
                // Report a missing terminator at the start of the type
                // body even when it was detected at end of input.
                self.missing("MissingEndCurlyBrace", self.input.position());
                self.errors.last_mut().unwrap().span = Span::new(open.span.end, open.span.end);
                break Span::new(open.span.end, self.range(&members).end.max(open.span.end));
            }
            let position = self.input.position();
            let mark = self.checkpoint();
            if let Some(member) = self.type_member(name, is_enum) {
                members.push(member);
            } else {
                // A partial signature can own several attributes and
                // parameters even when no valid member node survives.
                self.rewind(mark);
                if self.input.position() == position {
                    self.input.advance();
                }
            }
        };
        self.add(
            start.join(&end),
            Node::TypeDefinition {
                name: name.into(),
                type_attributes: if is_enum {
                    TypeAttributes::ENUM
                } else {
                    TypeAttributes::CLASS
                },
                attributes,
                base_types,
                members,
            },
        )
    }

    fn type_member(&mut self, class_name: &str, is_enum: bool) -> Option<NodeId> {
        let mut header = MemberHeader {
            start: self.input.peek()?.span,
            flags: MemberAttributes::PUBLIC,
            attributes: vec![],
            ty: None,
        };
        if is_enum {
            header.flags |= MemberAttributes::STATIC | MemberAttributes::LITERAL;
            // The scanner still recognizes class modifiers in an enum.
            if matches!(
                self.kind(),
                Some(K::Identifier | K::Keyword(Keyword::Hidden | Keyword::Static))
            ) {
                let name = self.input.advance()?;
                return Some(self.property(header, name.text(self.source).into()));
            }
            self.error("MissingEnumValue", header.start);
            return None;
        }
        loop {
            self.input.set_mode(Mode::ExprOperand);
            let flag = match self.kind() {
                Some(K::Keyword(Keyword::Hidden)) => MemberAttributes::HIDDEN,
                Some(K::Keyword(Keyword::Static)) => MemberAttributes::STATIC,
                Some(K::LBracket) => {
                    let mark = self.checkpoint();
                    let id = self.attribute()?;
                    if matches!(self.tree.node(id), Node::TypeConstraint { .. }) {
                        if header.ty.is_some() {
                            self.error("TooManyTypes", self.span(id));
                            self.rewind(mark);
                        } else {
                            header.ty = Some(id);
                        }
                    } else {
                        header.attributes.push(id);
                    }
                    continue;
                }
                _ => break,
            };
            let qualifier = self.input.advance().unwrap();
            if header.flags.contains(flag) {
                self.error("DuplicateQualifier", qualifier.span);
            }
            header.flags |= flag;
            self.newlines();
        }
        if let Some(token) = self.take(K::Variable) {
            let raw = &token.text(self.source)[1..];
            let name = raw
                .strip_prefix('{')
                .and_then(|s| s.strip_suffix('}'))
                .unwrap_or(raw);
            let name = name.split_once(':').map_or(name, |(_, local)| local);
            let mut chars = name.chars();
            let mut decoded = String::with_capacity(name.len());
            while let Some(c) = chars.next() {
                decoded.push(if c == '`' {
                    chars.next().unwrap_or(c)
                } else {
                    c
                });
            }
            return Some(self.property(header, decoded));
        }
        if let Some(name) = self.take(K::Identifier) {
            return self.class_method(header, class_name, name);
        }
        self.missing("IncompleteMemberDefinition", self.input.position());
        None
    }

    fn property(&mut self, header: MemberHeader, name: String) -> NodeId {
        self.input.set_mode(Mode::ExprOperator);
        let has_equals = self.operator() == Some(Op::Equals);
        let initial_value = if has_equals {
            let equals = self.input.advance().unwrap();
            self.newlines();
            self.input.set_mode(Mode::ExprOperand);
            if header.flags.contains(MemberAttributes::LITERAL)
                && !self.can_start_operand()
                && self.kind() != Some(K::Comma)
            {
                self.missing("ExpectedValueExpression", equals.span.end);
                None
            } else {
                Some(self.expression(true))
            }
        } else {
            None
        };
        // A semicolon belongs to the property extent. A newline does not.
        if self.take(K::Semicolon).is_none()
            && (!has_equals || initial_value.is_some())
            && !matches!(self.kind(), Some(K::RCurly | K::Newline))
        {
            self.missing("MissingPropertyTerminator", self.input.position());
        }
        self.add(
            Span::new(header.start.start, self.input.position()),
            Node::PropertyMember {
                name,
                property_attributes: header.flags,
                attributes: header.attributes,
                property_type: header.ty,
                initial_value,
            },
        )
    }

    fn class_method(
        &mut self,
        header: MemberHeader,
        class_name: &str,
        token: Token,
    ) -> Option<NodeId> {
        let name = token.text(self.source);
        let is_constructor = name.eq_ignore_ascii_case(class_name);
        self.newlines_before(K::LParen);
        if self.take(K::LParen).is_none() {
            self.missing("MissingMethodParameterList", token.span.end);
            return None;
        }
        let parameters = self.parameters();
        self.input.set_mode(Mode::ExprOperator);
        let base_call = if is_constructor && !header.flags.contains(MemberAttributes::STATIC) {
            self.newlines_before(K::Operator(crate::OperatorKind::TernaryColon));
            Some(self.base_constructor()?)
        } else {
            None
        };
        self.newlines_before(K::LCurly);
        let Some(open) = self.take(K::LCurly) else {
            self.missing("MissingFunctionBody", self.input.position());
            return None;
        };
        let body = self.script_body(Some(open.span), false, base_call);
        if let Node::ScriptBlock {
            param_block: Some(param),
            ..
        } = self.tree.node(body)
        {
            self.semantic_error("ParamBlockNotAllowedInMethod", self.span(*param));
        }
        if let Node::ScriptBlock {
            dynamic_param_block,
            begin_block,
            process_block,
            end_block,
            clean_block,
            ..
        } = self.tree.node(body)
            && let Some(id) = [
                *dynamic_param_block,
                *begin_block,
                *process_block,
                *end_block,
                *clean_block,
            ]
            .into_iter()
            .flatten()
            .next()
            && matches!(self.tree.node(id), Node::NamedBlock { unnamed: false, .. })
        {
            let span = if Some(id) == *clean_block {
                Span::new(0, 0)
            } else {
                self.span(id)
            };
            self.semantic_error("NamedBlockNotAllowedInMethod", span);
        }
        if let Some(ty) = header.ty {
            if is_constructor {
                self.semantic_error("ConstructorCantHaveReturnType", self.span(ty));
            } else if let Node::TypeConstraint { type_name } = self.tree.node(ty)
                && !type_name.name.eq_ignore_ascii_case("void")
                && !type_name.name.eq_ignore_ascii_case("System.Void")
                && let Node::ScriptBlock {
                    end_block: Some(end),
                    ..
                } = self.tree.node(body)
                && let Node::NamedBlock { statements, .. } = self.tree.node(*end)
                && statements.is_empty()
            {
                self.semantic_error("MethodHasCodePathNotReturn", token.span);
            }
        }
        let end = self.span(body);
        let definition = self.add(
            token.span.join(&end),
            Node::FunctionDefinition {
                name: name.into(),
                is_filter: false,
                is_workflow: false,
                parameters: (!parameters.is_empty()).then_some(parameters),
                body,
            },
        );
        Some(self.add(
            header.start.join(&end),
            Node::FunctionMember {
                name: name.into(),
                method_attributes: header.flags,
                attributes: header.attributes,
                return_type: header.ty,
                is_constructor,
                definition,
            },
        ))
    }

    fn base_constructor(&mut self) -> Option<NodeId> {
        let (base, span, arguments) = if self.operator() == Some(Op::Colon) {
            let colon = self.input.advance().unwrap();
            self.newlines();
            if !self
                .input
                .peek()
                .is_some_and(|t| t.text(self.source).eq_ignore_ascii_case("base"))
            {
                self.missing("MissingBaseCtorCall", colon.span.end);
                return None;
            }
            let base = self.input.advance().unwrap().span;
            if self.take(K::LParen).is_none() {
                self.missing("MissingMethodParameterList", base.end);
                return None;
            }
            let (end, args) = self.method_arguments();
            (base, base.join(&end), args)
        } else {
            // PowerShell inserts a parameterless base invocation even
            // without an explicit base clause. It has no source position.
            (Span::default(), Span::default(), None)
        };
        let expression = self.add(
            base,
            Node::VariableExpression {
                variable_path: "this".into(),
                splatted: false,
            },
        );
        let member = self.add(
            base,
            Node::StringConstantExpression {
                value: ".ctor".into(),
                string_constant_type: StringConstantType::BareWord,
            },
        );
        let call = self.add(
            span,
            Node::BaseCtorInvokeMemberExpression {
                expression,
                member,
                arguments,
                generic_type_arguments: None,
                is_static: false,
                null_conditional: false,
            },
        );
        Some(self.add(
            span,
            Node::CommandExpression {
                expression: call,
                redirections: vec![],
            },
        ))
    }
}
