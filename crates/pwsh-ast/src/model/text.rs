//! Shared text for nested types and string substitutions.
use crate::Span;
use std::fmt;
use std::sync::Arc;
use std::sync::OnceLock;

/// Immutable view of a type or expandable string. Parsed values share their
/// backing text, including across clones of the enclosing syntax tree.
#[derive(Clone, Default)]
pub struct AstText {
    text: Arc<str>,
    range: Span,
    deferred: Option<Arc<Deferred>>,
}

struct Deferred {
    plan: Plan,
    value: OnceLock<String>,
}
enum Plan {
    Interpolated {
        literals: String,
        expansions: Vec<(usize, Span, usize)>,
    },
    Qualified {
        insertions: Arc<[Insertion]>,
        root: usize,
    },
}

pub(crate) struct Insertion {
    pub at: usize,
    pub assembly: Option<Arc<str>>,
    pub children: Vec<usize>,
}

impl AstText {
    pub(crate) fn slice(text: &Arc<str>, range: Span) -> Self {
        Self {
            text: Arc::clone(text),
            range,
            deferred: None,
        }
    }

    pub(super) fn shares_text(&self, other: &Self) -> bool {
        Arc::ptr_eq(&self.text, &other.text)
    }

    pub(crate) fn qualified(&self, insertions: &Arc<[Insertion]>, root: usize) -> Self {
        Self {
            deferred: Some(Arc::new(Deferred {
                plan: Plan::Qualified {
                    insertions: Arc::clone(insertions),
                    root,
                },
                value: OnceLock::new(),
            })),
            ..self.clone()
        }
    }

    pub(crate) fn interpolated(
        text: &Arc<str>,
        range: Span,
        literals: String,
        expansions: Vec<(usize, Span, usize)>,
    ) -> Self {
        Self {
            deferred: Some(Arc::new(Deferred {
                plan: Plan::Interpolated {
                    literals,
                    expansions,
                },
                value: OnceLock::new(),
            })),
            ..Self::slice(text, range)
        }
    }

    /// Borrow the shared slice or materialize the decoded text once.
    pub fn as_str(&self) -> &str {
        let Some(q) = &self.deferred else {
            return self.range.text(&self.text);
        };
        q.value.get_or_init(|| match &q.plan {
            Plan::Interpolated {
                literals,
                expansions,
            } => {
                let mut start = 0;
                let mut result = String::with_capacity(self.range.len());
                for &(offset, span, layers) in expansions {
                    result.push_str(&literals[start..offset]);
                    let text = span.text(&self.text);
                    let mut at = 0;
                    if layers > 0 {
                        for (skip, layer) in pwsh_parser::quote_deletions(text) {
                            if layer <= layers {
                                result.push_str(&text[at..skip.start]);
                                at = skip.end;
                            }
                        }
                    }
                    result.push_str(&text[at..]);
                    start = offset;
                }
                result.push_str(&literals[start..]);
                result
            }
            Plan::Qualified { insertions, root } => {
                let mut start = self.range.start;
                let mut result = String::new();
                let mut pending = vec![(*root, false)];
                while let Some((index, done)) = pending.pop() {
                    let part = &insertions[index];
                    if !done && !part.children.is_empty() {
                        pending.push((index, true));
                        pending.extend(part.children.iter().rev().map(|&i| (i, false)));
                    } else if let Some(assembly) = &part.assembly {
                        result.push_str(&self.text[start..part.at]);
                        result.push(',');
                        result.push_str(assembly);
                        start = part.at;
                    }
                }
                result.push_str(&self.text[start..self.range.end]);
                result
            }
        })
    }
}

impl std::ops::Deref for AstText {
    type Target = str;
    fn deref(&self) -> &str {
        self.as_str()
    }
}
impl AsRef<str> for AstText {
    fn as_ref(&self) -> &str {
        self.as_str()
    }
}
impl From<String> for AstText {
    fn from(value: String) -> Self {
        Self {
            range: Span::new(0, value.len()),
            text: value.into(),
            deferred: None,
        }
    }
}
impl From<&str> for AstText {
    fn from(value: &str) -> Self {
        Self {
            range: Span::new(0, value.len()),
            text: value.into(),
            deferred: None,
        }
    }
}
impl<T: AsRef<str>> PartialEq<T> for AstText {
    fn eq(&self, other: &T) -> bool {
        self.as_str() == other.as_ref()
    }
}
impl Eq for AstText {}
impl PartialEq<AstText> for &str {
    fn eq(&self, other: &AstText) -> bool {
        *self == other.as_str()
    }
}
impl fmt::Display for AstText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(self.as_str())
    }
}
impl fmt::Debug for AstText {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        self.as_str().fmt(f)
    }
}
