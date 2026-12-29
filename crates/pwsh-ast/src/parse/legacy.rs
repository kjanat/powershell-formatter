//! Context-sensitive statement keywords and legacy workflow blocks.
use super::K;
use super::Node;
use super::NodeId;
use super::Parser;
use super::SyntaxToken;
use crate::Keyword;

impl Parser<'_> {
    pub(super) fn starts_type_definition(&mut self) -> bool {
        self.input.checkpoint();
        self.skip_attributes();
        let found = matches!(
            self.kind(),
            Some(K::Keyword(Keyword::Class | Keyword::Enum))
        );
        self.input.rewind();
        found
    }

    pub(super) fn legacy_block(&mut self) -> NodeId {
        let token = self.input.advance().unwrap();
        if !self.in_workflow {
            self.semantic_error("UnexpectedKeyword", token.span);
        }
        let kind = SyntaxToken {
            kind: if token.kind == K::Keyword(Keyword::Parallel) {
                "Parallel"
            } else {
                "Sequence"
            }
            .into(),
            extent: token.span,
        };
        let body = self.block();
        self.add(
            token.span.join(&self.span(body)),
            Node::BlockStatement { kind, body },
        )
    }
}

impl Parser<'_> {
    // Without DSC, 7.7.1 rejects the instance name and consumes the
    // following token. Statement recovery diagnoses the next unexpected token.
    pub(super) fn unavailable_configuration(&mut self) {
        let keyword = self.input.advance().unwrap();
        let Some(name) = self.input.peek() else {
            self.missing("MissingConfigurationName", keyword.span.end);
            return;
        };
        if matches!(name.kind, K::LCurly | K::Newline | K::Semicolon | K::RCurly) {
            self.missing("MissingConfigurationName", keyword.span.end);
            return;
        }
        self.input.advance();
        self.error("ParserError", name.span);
        if self.kind() != Some(K::RCurly) {
            self.input.advance();
        }
    }

    pub(super) fn configuration(&mut self, configuration_type: crate::ConfigurationType) -> NodeId {
        let keyword = self.input.advance().unwrap();
        if matches!(
            self.kind(),
            None | Some(K::LCurly | K::Newline | K::Semicolon | K::RCurly)
        ) {
            self.missing("MissingConfigurationName", keyword.span.end);
            return self.partial(keyword.span, vec![]);
        }
        let Some(instance_name) = self.command_argument(false) else {
            self.missing("MissingConfigurationName", keyword.span.end);
            return self.partial(keyword.span, vec![]);
        };
        self.newlines_before(K::LCurly);
        let Some(open) = self.take(K::LCurly) else {
            let span = keyword.span.join(&self.span(instance_name));
            self.missing("MissingStatementBlockForConfiguration", span.end);
            return self.partial(span, vec![instance_name]);
        };
        let script_block = self.script(Some(open.span));
        let body = self.add(
            self.span(script_block),
            Node::ScriptBlockExpression { script_block },
        );
        self.add(
            keyword.span.join(&self.span(body)),
            Node::ConfigurationDefinition {
                configuration_type,
                instance_name,
                body,
            },
        )
    }

    pub(super) fn is_dynamic_keyword(&mut self) -> bool {
        !self.context.dynamic_keywords.is_empty()
            && self.input.peek().is_some_and(|t| {
                self.context
                    .dynamic_keywords
                    .iter()
                    .any(|name| name.eq_ignore_ascii_case(t.text(self.source)))
            })
    }

    pub(super) fn dynamic_keyword(&mut self) -> NodeId {
        let first = self.input.advance().unwrap();
        let mut command_elements = vec![self.bareword(first)];
        loop {
            self.input.set_mode(super::Mode::CommandArgs);
            let element = if let Some(t) = self.take(K::Parameter) {
                self.parameter(t)
            } else if let Some(value) = self.argument_list(false) {
                value
            } else {
                break;
            };
            command_elements.push(element);
        }
        self.add(
            self.range(&command_elements),
            Node::DynamicKeywordStatement { command_elements },
        )
    }
}
