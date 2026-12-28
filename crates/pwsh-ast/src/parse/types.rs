use super::{K, Mode, Parser, Span};
use crate::TypeName;

impl Parser<'_> {
    pub(super) fn bracket_type(&mut self) -> (Span, TypeName) {
        let open = self.input.advance().unwrap().span;
        self.newlines();
        let name = self.type_name(0, true).unwrap_or_else(|| {
            let extent = self.missing("MissingTypename", open.end);
            TypeName {
                extent,
                name: String::new(),
                full_name: String::new(),
                assembly_name: None,
                is_generic: false,
                array_rank: None,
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
        if let Some(args) = self.type_list(0)
            && self.kind() == Some(K::LParen)
            && self.input.leading_trivia().is_empty()
        {
            self.input.commit();
            return Some(args);
        }
        self.input.rewind();
        None
    }

    fn type_list(&mut self, depth: usize) -> Option<Vec<TypeName>> {
        let mut args = Vec::new();
        loop {
            self.newlines();
            let bracketed = self.take(K::LBracket).is_some();
            args.push(self.type_name(depth, bracketed)?);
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

    pub(super) fn type_name(&mut self, depth: usize, assembly: bool) -> Option<TypeName> {
        if depth >= super::MAX_DEPTH {
            return None;
        }
        self.input.set_mode(Mode::ExprOperand);
        let first = self.take(K::Identifier)?;
        let mut name = first.text(self.source).to_string();
        let mut is_generic = false;
        let mut array_rank = None;
        while self.take(K::LBracket).is_some() {
            self.newlines();
            name.push('[');
            if matches!(self.kind(), Some(K::RBracket | K::Comma)) {
                let mut rank = 1;
                while self.take(K::Comma).is_some() {
                    name.push(',');
                    rank += 1;
                }
                self.take(K::RBracket)?;
                is_generic = false;
                array_rank = Some(rank);
            } else {
                let args = self.type_list(depth + 1)?;
                for (i, arg) in args.iter().enumerate() {
                    if i > 0 {
                        name.push(',')
                    }
                    name.push_str(&arg.full_name);
                }
                is_generic = true;
                array_rank = None;
            }
            name.push(']');
        }
        let assembly_name = if assembly && self.take(K::Comma).is_some() {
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
        let full_name = match &assembly_name {
            Some(a) => format!("{name},{a}"),
            None => name.clone(),
        };
        Some(TypeName {
            extent: Span::new(first.span.start, self.input.position()),
            name,
            full_name,
            assembly_name,
            is_generic,
            array_rank,
        })
    }
}
