use super::K;
use super::Mode;
use super::Node;
use super::NodeId;
use super::Parser;
use super::Span;
use crate::OperatorKind;
use crate::RedirectionStream as Stream;

impl Parser<'_> {
    pub(super) async fn redirection(&mut self, redirections: &mut Vec<NodeId>) -> bool {
        let mode = self.input.mode();
        let Some(token) = self.take(K::Operator(OperatorKind::Redirection)) else {
            return false;
        };
        let mark = self.checkpoint();
        let text = token.text(self.source);
        let from_stream = match text.as_bytes()[0] {
            b'*' => Stream::All,
            b'2' => Stream::Error,
            b'3' => Stream::Warning,
            b'4' => Stream::Verbose,
            b'5' => Stream::Debug,
            b'6' => Stream::Information,
            _ => Stream::Output,
        };
        let location = if text.contains('&') {
            None
        } else {
            self.input.set_mode(Mode::CommandArgs);
            Some(self.redirect_target(token.span).await)
        };
        self.input.set_mode(mode);

        let (span, node) = if let Some(location) = location {
            if text == "<" {
                self.error("RedirectionNotSupported", token.span);
                self.rewind(mark);
                return true;
            }
            (
                token.span.join(&self.span(location)),
                Node::FileRedirection {
                    from_stream,
                    location,
                    append: text.ends_with(">>"),
                },
            )
        } else {
            // Even an unsupported merge recovers with Output as its destination.
            if from_stream == Stream::Output || !text.ends_with('1') {
                self.error("RedirectionNotSupported", token.span);
            }
            (
                token.span,
                Node::MergingRedirection {
                    from_stream,
                    to_stream: Stream::Output,
                },
            )
        };

        // PowerShell exposes one redirect per stream, in stream order.
        match redirections.binary_search_by_key(&(from_stream as u8), |&id| {
            match self.tree.node(id) {
                Node::FileRedirection { from_stream, .. }
                | Node::MergingRedirection { from_stream, .. } => *from_stream as u8,
                _ => unreachable!("redirection list"),
            }
        }) {
            Ok(_) => {
                self.error("StreamAlreadyRedirected", span);
                self.rewind(mark);
            }
            Err(i) => redirections.insert(i, self.add(span, node)),
        }
        true
    }

    async fn redirect_target(&mut self, operator: Span) -> NodeId {
        self.command_argument(false).await.unwrap_or_else(|| {
            // MissingFileSpecification is complete, even at EOF. Only the
            // diagnostic is empty. The error node covers the operator.
            self.error(
                "MissingFileSpecification",
                Span::new(operator.end, operator.end),
            );
            self.add(operator, Node::ErrorExpression { nested_ast: None })
        })
    }
}
