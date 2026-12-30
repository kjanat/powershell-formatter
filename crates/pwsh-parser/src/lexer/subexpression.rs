//! PowerShell finds interpolated subexpressions by counting all parentheses,
//! even in quotes. The delimiter match is therefore independent of the
//! parsing mode and of the containing string's own escape rules.

use super::is_double_quote;
use crate::Span;

/// The portion of an expandable token beginning with `$(`. All ranges use
/// absolute UTF-8 byte offsets, including when queried from a nested cursor.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Subexpression<'a> {
    /// Through the matching `)` or the supplied end if it is missing.
    pub span: Span,
    pub complete: bool,
    /// First character of each doubled or backtick-escaped double quote.
    /// Remove these spans to decode an ordinary expandable string. In a
    /// here-string keep both characters of each pair.
    pub quote_escapes: &'a [Span],
}

#[derive(Default)]
pub(crate) struct Subexpressions {
    // Sorted by opening offset, with end zero for an unmatched opener.
    pairs: Vec<(usize, usize)>,
    escapes: Vec<Span>,
}

impl Subexpressions {
    pub fn new(source: &str) -> Self {
        let mut index = Self::default();
        let mut active = Vec::new();
        let mut depth = 0usize;
        let mut chars = source.char_indices().peekable();
        while let Some((at, c)) = chars.next() {
            match c {
                '(' => {
                    depth += 1;
                    if at > 0 && source.as_bytes()[at - 1] == b'$' {
                        active.push((depth, index.pairs.len()));
                        index.pairs.push((at - 1, 0));
                    }
                }
                ')' => {
                    if let Some((_, i)) = active.pop_if(|entry| entry.0 == depth) {
                        index.pairs[i].1 = at + 1;
                    }
                    depth = depth.saturating_sub(1);
                }
                // Greedy quote pairs cannot straddle the start of a
                // subexpression, whose first two characters are always `$(`.
                c if (c == '`' || is_double_quote(c))
                    && chars.next_if(|&(_, q)| is_double_quote(q)).is_some() =>
                {
                    index.escapes.push(Span::new(at, at + c.len_utf8()));
                }
                _ => {}
            }
        }
        index
    }

    pub fn get(&self, remaining: Span) -> Option<Subexpression<'_>> {
        let start = remaining.start;
        let i = self
            .pairs
            .binary_search_by_key(&start, |&(at, _)| at)
            .ok()?;
        let close = self.pairs[i].1;
        let complete = close != 0 && close <= remaining.end;
        let end = if complete { close } else { remaining.end };
        let first = self.escapes.partition_point(|s| s.start < start);
        // Keep only complete pairs. At the end of the first scalar
        // there must be room for a second scalar before the boundary.
        let last = self.escapes.partition_point(|s| s.end < end);
        Some(Subexpression {
            span: Span::new(start, end),
            complete,
            quote_escapes: &self.escapes[first..last],
        })
    }
}

/// Compute every layer of PowerShell subexpression quote decoding.
///
/// Each layer greedily replaces a backtick or double quote followed by a
/// double quote with the second character. Returns the original UTF-8 byte
/// span of each removed character and its one-based deletion layer, in
/// source order. The total work is linear even when each layer removes
/// just one backtick from the same run.
#[must_use]
pub fn quote_deletions(text: &str) -> Vec<(Span, usize)> {
    // Each quote can consume its nearest surviving predecessor, provided
    // they are in the same contiguous run of backticks and double quotes.
    const NONE: usize = usize::MAX;
    let mut result = Vec::new();
    let mut previous = Vec::new();
    let mut quotes = Vec::new();
    let mut last = NONE;
    for (at, c) in text.char_indices() {
        let quote = is_double_quote(c);
        if !quote && c != '`' {
            last = NONE;
            continue;
        }
        let i = result.len();
        if quote && last != NONE {
            quotes.push(i);
        }
        previous.push(last);
        result.push((Span::new(at, at + c.len_utf8()), 0));
        last = i;
    }

    // Visit potential second characters from left to right. Each deletion
    // can block only the immediately following quote in this layer. A
    // deleted candidate is discarded on its next visit, so all iterations
    // together visit at most a constant number of entries per deletion.
    let mut layer = 0;
    while !quotes.is_empty() {
        layer += 1;
        let mut consumed = NONE;
        quotes.retain(|&i| {
            if result[i].1 != 0 {
                return false;
            }
            let left = previous[i];
            if left == consumed {
                return true;
            }
            result[left].1 = layer;
            previous[i] = previous[left];
            consumed = i;
            previous[i] != NONE
        });
    }
    result.retain(|&(_, layer)| layer != 0);
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    // Deliberately perform literal, repeated left-to-right decoding as an
    // independent reference for short inputs.
    fn repeated(text: &str) -> Vec<(Span, usize)> {
        let mut removed = Vec::new();
        let mut remaining: Vec<_> = text.char_indices().collect();
        for layer in 1.. {
            let mut input = remaining.into_iter().peekable();
            remaining = Vec::new();
            let before = removed.len();
            while let Some((at, c)) = input.next() {
                if (c == '`' || is_double_quote(c))
                    && let Some(second) = input.next_if(|&(_, q)| is_double_quote(q))
                {
                    removed.push((Span::new(at, at + c.len_utf8()), layer));
                    remaining.push(second);
                } else {
                    remaining.push((at, c));
                }
            }
            if removed.len() == before {
                break;
            }
        }
        removed.sort_unstable_by_key(|&(span, _)| span.start);
        removed
    }

    #[test]
    fn every_short_quote_run_matches_repeated_greedy_decoding() {
        let alphabet = ['`', '"', '“', '”', '„', 'x', '🎉'];
        for len in 0..=6 {
            for mut n in 0..alphabet.len().pow(len) {
                let mut text = String::new();
                for _ in 0..len {
                    text.push(alphabet[n % alphabet.len()]);
                    n /= alphabet.len();
                }
                assert_eq!(quote_deletions(&text), repeated(&text), "{text:?}");
            }
        }
    }

    #[test]
    fn long_backtick_runs_consume_one_layer_per_character() {
        let depth = 32_768;
        let text = "`".repeat(depth) + "”";
        let removed = quote_deletions(&text);
        assert_eq!(removed.len(), depth);
        for (i, &(span, layer)) in removed.iter().enumerate() {
            assert_eq!(span, Span::new(i, i + 1));
            assert_eq!(layer, depth - i);
        }
    }
}
