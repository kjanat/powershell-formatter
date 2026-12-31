use super::K;
use super::Mode;
use super::Parser;
use super::Span;
use crate::AstText;
use crate::Insertion;
use crate::TypeComponents;
use crate::TypeName;
use std::sync::Arc;

// Nodes are appended after their children. Parse failure drops a flat
// vector, and success can build the public component tree in a single pass.
struct Part {
    extent: Span,
    spelling: Span,
    assembly: Option<Arc<str>>,
    base: Option<usize>,
    rank: Option<usize>,
    arguments: Vec<usize>,
    height: usize,
}

#[derive(Default)]
struct Spelling {
    text: String,
    parts: Vec<Part>,
}

impl Spelling {
    fn push(&mut self, part: Part) -> usize {
        let id = self.parts.len();
        self.parts.push(part);
        id
    }

    fn qualify(&mut self, mut id: usize, assembly: Arc<str>, end: usize) {
        // Only a simple type includes the qualifier in its extent.
        if self.parts[id].base.is_none() {
            self.parts[id].extent.end = end;
        }
        // Each suffix inherits the same qualifier. Generic arguments do not.
        loop {
            self.parts[id].assembly = Some(assembly.clone());
            let Some(base) = self.parts[id].base else {
                break;
            };
            id = base;
        }
    }

    fn finish(self) -> TypeName {
        let text = Arc::<str>::from(self.text);
        let mut insertions = Vec::new();
        let mut qualifiers = Vec::with_capacity(self.parts.len());
        for part in &self.parts {
            // Only generic arguments contribute nested qualifiers. Arrays
            // use the unqualified spelling, even with a generic element.
            let children = part
                .arguments
                .iter()
                .filter_map(|&id| qualifiers[id])
                .collect::<Vec<_>>();
            qualifiers.push((part.assembly.is_some() || !children.is_empty()).then(|| {
                let index = insertions.len();
                insertions.push(Insertion {
                    at: part.spelling.end,
                    assembly: part.assembly.clone(),
                    children,
                });
                index
            }));
        }
        let insertions = Arc::from(insertions);
        let mut nodes: Vec<Option<TypeName>> = Vec::with_capacity(self.parts.len());
        for (part, qualifier) in self.parts.into_iter().zip(qualifiers) {
            let name = AstText::slice(&text, part.spelling);
            let full_name = match qualifier {
                Some(index) => name.qualified(&insertions, index),
                None => name.clone(),
            };
            let components = part.base.map(|base| {
                Box::new(TypeComponents {
                    base: nodes[base].take().unwrap(),
                    arguments: part
                        .arguments
                        .into_iter()
                        .map(|id| nodes[id].take().unwrap())
                        .collect(),
                })
            });
            nodes.push(Some(TypeName {
                extent: part.extent,
                name,
                full_name,
                assembly_name: part.assembly,
                is_generic: components.is_some() && part.rank.is_none(),
                array_rank: part.rank,
                components,
            }));
        }
        nodes.pop().unwrap().unwrap()
    }
}

struct Arguments {
    base: usize,
    items: Vec<usize>,
    bracketed: bool,
    tallest: usize,
}

impl Parser<'_> {
    // Several unterminated wrappers may end at the same offset. Keep
    // the innermost diagnostic and its continuation flag once.
    fn missing_type_close(&mut self, at: usize, incomplete: bool) {
        let id = "EndSquareBracketExpectedAtEndOfAttribute";
        let span = Span::new(at, at);
        if self
            .errors
            .last()
            .is_some_and(|e| e.id == id && e.span == span)
        {
            return;
        }
        if incomplete {
            self.missing(id, at);
        } else {
            self.error(id, span);
        }
    }

    pub(super) async fn bracket_type(&mut self) -> (Span, TypeName) {
        let open = self.input.advance().unwrap().span;
        self.newlines();
        let name = self.type_name(true).await.unwrap_or_else(|| {
            let extent = self.missing("MissingTypename", open.end);
            TypeName {
                extent,
                name: AstText::default(),
                full_name: AstText::default(),
                assembly_name: None,
                is_generic: false,
                array_rank: None,
                components: None,
            }
        });
        self.newlines_before(K::RBracket);
        let end = if let Some(close) = self.take(K::RBracket) {
            close.span
        } else {
            // The error follows the last consumed token. The expression
            // itself ends at the retained type, excluding dropped suffixes.
            if !name.name.is_empty() {
                let at = if self.kind().is_none() {
                    self.input.end_offset()
                } else {
                    self.input.position()
                };
                self.missing_type_close(at, false);
            }
            name.extent
        };
        (open.join(&end), name)
    }

    // A bracket following a member may be a normal index. Don't commit
    // tokens or diagnostics until both the type list and the call are clear.
    pub(super) async fn method_types(&mut self) -> Option<Vec<TypeName>> {
        if self.kind() != Some(K::LBracket) {
            return None;
        }
        self.input.checkpoint();
        self.input.set_mode(Mode::ExprOperand);
        self.input.advance();
        let errors = self.errors.len();
        if let Some(args) = self.type_list().await
            && self.kind() == Some(K::LParen)
            && self.input.leading_trivia().is_empty()
        {
            self.input.commit();
            return Some(args);
        }
        self.errors.truncate(errors);
        self.input.rewind();
        None
    }

    async fn type_list(&mut self) -> Option<Vec<TypeName>> {
        let mut args = Vec::new();
        loop {
            self.newlines();
            let bracketed = self.take(K::LBracket).is_some();
            args.push(self.type_name(bracketed).await?);
            if bracketed {
                self.take(K::RBracket)?;
            }
            self.newlines();
            if self.take(K::Comma).is_none() {
                break;
            }
        }
        self.take(K::RBracket)?;
        Some(args)
    }

    async fn type_budget(&self, depth: usize, span: Span) {
        if let Some(limit) = self.limits.type_depth
            && depth > limit
        {
            self.abort::<()>(crate::ParseResource::TypeDepth, limit, span)
                .await;
        }
    }

    async fn type_leaf(&mut self, spelling: &mut Spelling, depth: usize) -> Option<usize> {
        self.input.set_mode(Mode::ExprOperand);
        let first = self.take(K::Identifier)?;
        self.type_budget(depth + 1, first.span).await;
        let start = spelling.text.len();
        spelling.text.push_str(first.text(self.source));
        Some(spelling.push(Part {
            extent: first.span,
            spelling: Span::new(start, spelling.text.len()),
            assembly: None,
            base: None,
            rank: None,
            arguments: Vec::new(),
            height: 1,
        }))
    }

    // PowerShell skips a repeated argument list and retains the preceding
    // type. Balance nested brackets after the offending token.
    fn skip_repeated_arguments(&mut self, span: Span) -> Option<()> {
        self.error("UnexpectedToken", span);
        let mut nested = 0usize;
        while let Some(token) = self.input.peek() {
            match token.kind {
                K::Semicolon | K::Newline | K::RParen | K::RCurly => break,
                K::RBracket if nested == 0 => break,
                K::RBracket => nested -= 1,
                K::LBracket if token.span != span => nested += 1,
                _ => {}
            }
            self.input.advance();
        }
        self.take(K::RBracket)?;
        Some(())
    }

    // Assembly tokens are literal text, including '$' and '@'. A space
    // separates a following operand unless it adjoins a property separator.
    fn assembly_spec(&mut self) -> Option<(Arc<str>, usize)> {
        let mut spec = String::new();
        let mut after_separator = true;
        while let Some(token) = self.input.peek() {
            if matches!(
                token.kind,
                K::RBracket | K::Semicolon | K::Newline | K::RParen | K::RCurly
            ) {
                break;
            }
            let text = token.text(self.source);
            let separator = matches!(text, "," | "=");
            if !separator && !after_separator && !self.input.leading_trivia().is_empty() {
                break;
            }
            spec.push_str(if text == "," { ", " } else { text });
            after_separator = separator;
            self.input.advance();
        }
        let position = self.input.position();
        let end = self
            .input
            .leading_trivia()
            .iter()
            .take_while(|t| t.text(self.source).trim().is_empty())
            .last()
            .map_or(position, |t| t.span.end);
        (!spec.is_empty()).then(|| (spec.into(), end))
    }

    pub(super) async fn type_name(&mut self, assembly: bool) -> Option<TypeName> {
        let mut spelling = Spelling::default();
        let mut parents = Vec::<Arguments>::new();
        let mut current = self.type_leaf(&mut spelling, 0).await?;
        let mut invalid_rank_on = None;
        loop {
            if let Some(open) = self.take(K::LBracket) {
                self.newlines();
                let base = &spelling.parts[current];
                if matches!(self.kind(), Some(K::RBracket | K::Comma)) {
                    // A suffix wraps the tallest path already parsed. Include
                    // each unfinished generic ancestor in the host budget.
                    let height = base.height + 1;
                    self.type_budget(parents.len() + height, open.span).await;
                    let mut rank = 1;
                    let mut commas = None;
                    while let Some(comma) = self.take(K::Comma) {
                        commas.get_or_insert(comma.span).end = comma.span.end;
                        rank += 1;
                    }
                    let close = self.take(K::RBracket);
                    // The CLR limits the rank of each array separately.
                    // An invalid suffix leaves the preceding element intact.
                    if rank > 32 {
                        self.error("ArrayHasTooManyDimensions", commas.unwrap());
                        invalid_rank_on = Some(current);
                        continue;
                    }
                    let end = if let Some(close) = close {
                        close.span.end
                    } else {
                        // A comma commits to a rectangular array. Keep
                        // its rank even when the closing delimiter is lost.
                        let at = commas?.end;
                        self.missing_type_close(at, false);
                        self.input
                            .peek()
                            .map_or(self.input.end_offset(), |t| t.span.end)
                    };
                    spelling.text.push('[');
                    spelling.text.extend(std::iter::repeat_n(',', rank - 1));
                    spelling.text.push(']');
                    current = spelling.push(Part {
                        extent: Span::new(base.extent.start, end),
                        spelling: Span::new(base.spelling.start, spelling.text.len()),
                        assembly: None,
                        base: Some(current),
                        rank: Some(rank),
                        arguments: vec![],
                        height,
                    });
                } else if self.kind().is_none() {
                    // Keep the preceding type and report the absent outer
                    // bracket at its own position.
                    if base.base.is_none() {
                        self.missing("MissingTypename", open.span.end);
                    }
                } else if base.base.is_some() {
                    let span = self.input.peek()?.span;
                    self.skip_repeated_arguments(span)?;
                } else {
                    spelling.text.push('[');
                    parents.push(Arguments {
                        base: current,
                        items: Vec::new(),
                        bracketed: self.take(K::LBracket).is_some(),
                        tallest: 1,
                    });
                    current = self.type_leaf(&mut spelling, parents.len()).await?;
                }
                continue;
            }

            let allow_assembly = parents.last().map_or(assembly, |p| p.bracketed);
            if allow_assembly && let Some(comma) = self.take(K::Comma) {
                if let Some((spec, end)) = self.assembly_spec() {
                    // An assembly after a rejected suffix still qualifies the
                    // element, but the invalid suffix stays outside its extent.
                    let extent_end = if invalid_rank_on == Some(current) {
                        spelling.parts[current].extent.end
                    } else {
                        end
                    };
                    spelling.qualify(current, spec, extent_end);
                } else {
                    let at = comma.span.end;
                    self.error("MissingAssemblyNameSpecification", Span::new(at, at));
                }
            }
            let Some(parent) = parents.last_mut() else {
                return Some(spelling.finish());
            };
            if parent.bracketed {
                self.take(K::RBracket)?;
            }
            parent.items.push(current);
            parent.tallest = parent.tallest.max(spelling.parts[current].height);
            self.newlines();
            if self.take(K::Comma).is_some() {
                spelling.text.push(',');
                self.newlines();
                parent.bracketed = self.take(K::LBracket).is_some();
                current = self.type_leaf(&mut spelling, parents.len()).await?;
                continue;
            }
            let end = if let Some(close) = self.take(K::RBracket) {
                close.span.end
            } else if self.kind().is_none() {
                self.missing_type_close(self.input.end_offset(), true);
                spelling.parts[current].extent.end
            } else {
                return None;
            };
            spelling.text.push(']');
            let parent = parents.pop().unwrap();
            let base = &spelling.parts[parent.base];
            current = spelling.push(Part {
                extent: Span::new(base.extent.start, end),
                spelling: Span::new(base.spelling.start, spelling.text.len()),
                assembly: None,
                base: Some(parent.base),
                rank: None,
                arguments: parent.items,
                height: parent.tallest + 1,
            });
        }
    }
}
