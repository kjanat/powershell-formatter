//! Synchronous, heap-backed grammar continuations.
//!
//! Rust lowers each async production into a state machine. Calls to
//! `nested` yield a child. A budget violation aborts the worklist.
//! The driver polls one production at a time and
//! stores suspended parents in a flat vector. A parent never polls or owns
//! its child, so cancelling a deep parse also uses constant native stack.
//! No async runtime, background thread, or unsafe stack switching is involved.
use super::NodeId;
use super::ParseLimitError;
use super::ParseResource;
use super::Parser;
use super::Span;
use std::cell::Cell;
use std::future::poll_fn;
use std::pin::Pin;
use std::task::Context;
use std::task::Poll;
use std::task::Waker;

// The active task owns the cursor, arena and diagnostics. Pass the whole
// parser back when a nested production completes, without cloning its state.
type Task<'a> = Pin<Box<dyn Future<Output = (Parser<'a>, NodeId)> + 'a>>;

#[derive(Default)]
pub(super) struct Driver<'a> {
    child: Cell<Option<Task<'a>>>,
    result: Cell<Option<(Parser<'a>, NodeId)>>,
    failure: Cell<Option<ParseLimitError>>,
    // A budget abort skips the normal unwind which restores string offsets.
    pub(super) origins: std::cell::RefCell<Vec<(usize, super::interpolation::Subexpression)>>,
}

impl<'a> Driver<'a> {
    pub(super) fn run(&self, p: Parser<'a>) -> Result<(Parser<'a>, NodeId), ParseLimitError> {
        let mut stack = vec![p.task(async |p| p.script(None).await)];
        let mut cx = Context::from_waker(Waker::noop());
        loop {
            let state = stack
                .last_mut()
                .expect("active production")
                .as_mut()
                .poll(&mut cx);
            if let Some(error) = self.failure.take() {
                return Err(error);
            }
            match state {
                Poll::Pending => stack.push(self.child.take().expect("nested production")),
                Poll::Ready(result) => {
                    stack.pop();
                    if stack.is_empty() {
                        return Ok(result);
                    }
                    self.result.set(Some(result));
                }
            }
        }
    }
}

impl<'a> Parser<'a> {
    fn task(mut self, parse: impl AsyncFnOnce(&mut Self) -> NodeId + 'a) -> Task<'a> {
        Box::pin(async move {
            let id = parse(&mut self).await;
            (self, id)
        })
    }

    pub(super) async fn abort<T>(&self, resource: ParseResource, limit: usize, span: Span) -> T {
        self.limit(resource, limit, span);
        std::future::pending().await
    }

    pub(super) fn limit(&self, resource: ParseResource, limit: usize, span: Span) {
        let driver = self.driver.upgrade().expect("active parser");
        if driver.failure.get().is_none() {
            let map = |at| {
                driver
                    .origins
                    .borrow()
                    .iter()
                    .rev()
                    .fold(at, |at, (base, scan)| base + scan.offset(at))
            };
            let span = Span::new(map(span.start), map(span.end));
            driver.failure.set(Some(ParseLimitError {
                resource,
                limit,
                span,
            }));
        }
    }

    pub(super) fn nested(
        &mut self,
        parse: impl AsyncFnOnce(&mut Self) -> NodeId + 'a,
    ) -> impl Future<Output = NodeId> + '_ {
        if let Some(limit) = self.limits.grammar_depth
            && self.depth >= limit
        {
            let at = self.input.position();
            self.limit(ParseResource::GrammarDepth, limit, Span::new(at, at));
        } else {
            let parked = Parser::new("", self.strings, self.driver.clone(), self.limits);
            let mut child = std::mem::replace(self, parked);
            child.depth += 1;
            self.driver
                .upgrade()
                .expect("active parser")
                .child
                .set(Some(child.task(parse)));
        }
        poll_fn(move |_| {
            let Some((mut parser, id)) =
                self.driver.upgrade().expect("active parser").result.take()
            else {
                return Poll::Pending;
            };
            parser.depth -= 1;
            *self = parser;
            Poll::Ready(id)
        })
    }
}
