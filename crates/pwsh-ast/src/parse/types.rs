use super::K;
use super::Mode;
use super::Parser;
use super::Span;
use crate::TypeName;

impl Parser<'_> {
    pub(super) fn bracket_type(&mut self) -> (Span, TypeName) {
        let open = self.input.advance().unwrap().span;
        self.newlines();
        let name = self.type_name(true).unwrap_or_else(|| {
            let extent = self.missing("MissingTypename", open.end);
            TypeName {
                extent,
                name: String::new(),
                full_name: String::new(),
                assembly_name: None,
                is_generic: false,
                array_rank: None,
                components: None,
            }
        });
        self.newlines_before(K::RBracket);
        let end = self.close(K::RBracket, "EndSquareBracketExpectedAtEndOfType");
        (open.join(&end), name)
    }

    // A bracket following a member may be a normal index. Don't commit
    // tokens or diagnostics until both the type list and the call are clear.
    pub(super) fn method_types(&mut self) -> Option<Vec<TypeName>> {
        if self.kind() != Some(K::LBracket) {
            return None;
        }
        self.input.checkpoint();
        self.input.set_mode(Mode::ExprOperand);
        self.input.advance();
        let errors = self.errors.len();
        if let Some((args, _)) = self.type_list(0)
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

    fn type_list(&mut self, depth: usize) -> Option<(Vec<TypeName>, usize)> {
        let mut tallest = 0;
        let mut args = Vec::new();
        loop {
            self.newlines();
            let bracketed = self.take(K::LBracket).is_some();
            let (arg, height) = self.type_with_height(depth, bracketed)?;
            tallest = tallest.max(height);
            args.push(arg);
            if bracketed {
                self.take(K::RBracket)?;
            }
            self.newlines();
            if self.take(K::Comma).is_none() {
                break;
            }
        }
        self.take(K::RBracket)?;
        Some((args, tallest))
    }

    pub(super) fn type_name(&mut self, assembly: bool) -> Option<TypeName> {
        self.type_with_height(0, assembly).map(|(ty, _)| ty)
    }

    // Depth counts enclosing generic arguments. Height counts the longest
    // path already built, including the leaf and each suffix wrapping it.
    fn type_with_height(&mut self, depth: usize, assembly: bool) -> Option<(TypeName, usize)> {
        if depth >= super::MAX_DEPTH {
            return None;
        }
        self.input.set_mode(Mode::ExprOperand);
        let first = self.take(K::Identifier)?;
        let mut name = first.text(self.source).to_string();
        let mut full_name = name.clone();
        let mut is_generic = false;
        let mut array_rank = None;
        let mut components = None;
        let mut height = 1;
        let mut type_end = self.input.position();
        while self.kind() == Some(K::LBracket) {
            if depth + height >= super::MAX_DEPTH {
                return None;
            }
            self.input.advance();
            self.newlines();
            // After the first suffix only array ranks are legal. PowerShell
            // skips a second argument list but retains the preceding type.
            if components.is_some()
                && let Some(next) = self.input.peek()
                && !matches!(next.kind, K::RBracket | K::Comma)
            {
                self.error("UnexpectedToken", next.span);
                // Balance brackets after the offending token so nested
                // generic arguments and array ranks stay inside this list.
                let mut nested = 0usize;
                while let Some(token) = self.input.peek() {
                    match token.kind {
                        K::Semicolon | K::Newline | K::RParen | K::RCurly => break,
                        K::RBracket if nested == 0 => break,
                        K::RBracket => nested -= 1,
                        K::LBracket if token.span != next.span => nested += 1,
                        _ => {}
                    }
                    self.input.advance();
                }
                self.take(K::RBracket)?;
                continue;
            }
            let base = TypeName {
                extent: Span::new(first.span.start, type_end),
                name: name.clone(),
                full_name,
                assembly_name: None,
                is_generic,
                array_rank,
                components,
            };
            let mut arguments = vec![];
            name.push('[');
            if matches!(self.kind(), Some(K::RBracket | K::Comma)) {
                let mut rank = 1;
                while self.take(K::Comma).is_some() {
                    name.push(',');
                    rank += 1;
                }
                self.take(K::RBracket)?;
                // Array names use the element's unqualified spelling.
                full_name = name.clone();
                is_generic = false;
                array_rank = Some(rank);
            } else {
                let (args, tallest) = self.type_list(depth + 1)?;
                height = height.max(tallest);
                arguments = args;
                full_name = name.clone();
                for (i, arg) in arguments.iter().enumerate() {
                    if i > 0 {
                        name.push(',');
                        full_name.push(',');
                    }
                    name.push_str(&arg.name);
                    full_name.push_str(&arg.full_name);
                }
                is_generic = true;
                array_rank = None;
            }
            type_end = self.input.position();
            height += 1;
            name.push(']');
            full_name.push(']');
            components = Some(Box::new(crate::TypeComponents { base, arguments }));
        }
        let assembly_name: Option<String> = if assembly && self.take(K::Comma).is_some() {
            let start = self.input.peek()?.span.start;
            while !matches!(
                self.kind(),
                None | Some(K::RBracket | K::Semicolon | K::Newline | K::RParen | K::RCurly)
            ) {
                self.input.advance();
            }
            let end = self.input.position();
            if end <= start {
                return None;
            }
            Some(self.source[start..end].into())
        } else {
            None
        };
        // A qualifier belongs to every base in the suffix chain.
        // Generic arguments retain their own assembly qualifications.
        if let Some(assembly) = &assembly_name {
            full_name.push(',');
            full_name.push_str(assembly);
            let mut next = components.as_deref_mut();
            while let Some(parts) = next {
                let base = &mut parts.base;
                base.assembly_name = Some(assembly.clone());
                base.full_name.push(',');
                base.full_name.push_str(assembly);
                next = base.components.as_deref_mut();
            }
        }
        // Only a simple type includes the qualifier in its extent.
        let end = if components.is_some() {
            type_end
        } else {
            self.input.position()
        };
        Some((
            TypeName {
                extent: Span::new(first.span.start, end),
                name,
                full_name,
                assembly_name,
                is_generic,
                array_rank,
                components,
            },
            height,
        ))
    }
}
