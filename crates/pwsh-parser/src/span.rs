//! Byte spans and line/column translation.

use core::fmt;

/// A half-open byte range `[start, end)` into UTF-8 source text.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default, PartialOrd, Ord)]
pub struct Span {
    /// Inclusive start byte offset.
    pub start: usize,
    /// Exclusive end byte offset.
    pub end: usize,
}

impl Span {
    #[must_use]
    pub const fn new(start: usize, end: usize) -> Self {
        debug_assert!(start <= end, "inverted span");
        Self { start, end }
    }

    #[must_use]
    pub const fn len(&self) -> usize {
        self.end - self.start
    }

    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.start == self.end
    }

    /// Slice `source` with this span. Panics only if the span is out of
    /// bounds or splits a UTF-8 sequence, which would be a lexer bug.
    #[must_use]
    pub fn text<'a>(&self, source: &'a str) -> &'a str {
        &source[self.start..self.end]
    }

    #[must_use]
    pub const fn contains(&self, offset: usize) -> bool {
        self.start <= offset && offset < self.end
    }

    /// True when the two spans share at least one byte, or when an empty
    /// span (a caret position) sits inside the other — its start boundary
    /// included — or coincides with another empty span.
    #[must_use]
    pub const fn overlaps(&self, other: &Span) -> bool {
        match (self.is_empty(), other.is_empty()) {
            (true, true) => self.start == other.start,
            (true, false) => other.contains(self.start),
            (false, true) => self.contains(other.start),
            (false, false) => self.start < other.end && other.start < self.end,
        }
    }

    #[must_use]
    pub fn join(&self, other: &Span) -> Span {
        Span::new(self.start.min(other.start), self.end.max(other.end))
    }
}

impl fmt::Display for Span {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{}..{}", self.start, self.end)
    }
}

/// A 1-based line/column position.
///
/// `column` counts UTF-16 code units, matching the semantics of PowerShell's
/// `IScriptExtent` (which exposes .NET string indices). This was verified
/// differentially against `pwsh` 7.5: a `🎉` (astral) character advances the
/// reported column by two, and `é` by one.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash)]
pub struct Position {
    pub line: u32,
    pub column: u32,
}

// A position lookup only counts UTF-16 units within one short block,
// including when many diagnostics share a single, very long source line.
const BLOCK: usize = 128;

/// Precomputed line starts and sparse UTF-16 positions. Construction is
/// linear in source bytes. Looking up a position takes bounded work.
#[derive(Debug, Clone)]
pub struct LineIndex {
    /// Byte offset of the first byte of each line. Always starts with 0.
    line_starts: Vec<usize>,
    /// Zero-based line and UTF-16 column at each BLOCK-byte boundary,
    /// rounded down to the start of a UTF-8 scalar.
    checkpoints: Vec<(usize, usize)>,
}

impl LineIndex {
    /// Build the index. Line breaks are LF, CRLF, or CR (matching the
    /// tokenizer's newline handling).
    #[must_use]
    pub fn new(source: &str) -> Self {
        let bytes = source.as_bytes();
        let mut line_starts = vec![0];
        let mut checkpoints = Vec::with_capacity(source.len() / BLOCK + 1);
        let mut column = 0;
        let mut next = 0;
        for (i, c) in source.char_indices() {
            if i + c.len_utf8() > next {
                checkpoints.push((line_starts.len() - 1, column));
                next += BLOCK;
            }
            if c == '\n' || (c == '\r' && bytes.get(i + 1) != Some(&b'\n')) {
                line_starts.push(i + 1);
                column = 0;
            } else {
                column += c.len_utf16();
            }
        }
        Self {
            line_starts,
            checkpoints,
        }
    }

    /// Number of lines (at least 1, even for empty input).
    #[must_use]
    pub fn line_count(&self) -> usize {
        self.line_starts.len()
    }

    /// Byte offset at which `line` (0-based) starts. Out-of-range lines clamp
    /// to the last line start.
    #[must_use]
    pub fn line_start(&self, line: usize) -> usize {
        let idx = line.min(self.line_starts.len() - 1);
        self.line_starts[idx]
    }

    /// 0-based line containing the byte `offset`.
    #[must_use]
    pub fn line_of(&self, offset: usize) -> usize {
        match self.line_starts.binary_search(&offset) {
            Ok(line) => line,
            Err(next) => next - 1,
        }
    }

    /// Translate a byte offset into a 1-based line and 1-based UTF-16 column.
    ///
    /// `offset` must lie on a character boundary of `source`.
    #[must_use]
    pub fn position(&self, source: &str, offset: usize) -> Position {
        let offset = offset.min(source.len());
        let block = offset.saturating_sub(1) / BLOCK;
        let (mut line, mut column) = self.checkpoints.get(block).copied().unwrap_or_default();
        let mut start = source.floor_char_boundary(block * BLOCK);
        while let Some(&next) = self.line_starts.get(line + 1)
            && next <= offset
        {
            start = next;
            line += 1;
            column = 0;
        }
        column += source[start..offset]
            .chars()
            .map(char::len_utf16)
            .sum::<usize>();
        Position {
            line: u32::try_from(line + 1).unwrap_or(u32::MAX),
            column: u32::try_from(column + 1).unwrap_or(u32::MAX),
        }
    }

    /// Translate a 1-based line and 1-based UTF-16 column into a byte offset.
    /// Positions past the end of a line clamp to the line end; lines past the
    /// end of the file clamp to the source end.
    #[must_use]
    pub fn offset(&self, source: &str, position: Position) -> usize {
        if position.line == 0 {
            return 0;
        }
        let line = position.line as usize - 1;
        if line >= self.line_starts.len() {
            return source.len();
        }
        let start = self.line_starts[line];
        let end = self
            .line_starts
            .get(line + 1)
            .copied()
            .unwrap_or(source.len());
        let mut remaining = position.column.saturating_sub(1) as usize;
        let block = self
            .checkpoints
            .partition_point(|&p| p <= (line, remaining));
        let mut offset = start;
        if let Some(i) = block.checked_sub(1)
            && self.checkpoints[i].0 == line
        {
            remaining -= self.checkpoints[i].1;
            offset = source.floor_char_boundary(i * BLOCK);
            // A checkpoint can land between the halves of CRLF.
            if offset > start && source.as_bytes()[offset - 1] == b'\r' {
                return offset - 1;
            }
        }
        for ch in source[offset..end].chars() {
            if remaining == 0 || ch == '\n' || ch == '\r' {
                break;
            }
            let units = ch.len_utf16();
            if units > remaining {
                break;
            }
            remaining -= units;
            offset += ch.len_utf8();
        }
        offset
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn line_index_handles_mixed_newlines() {
        let src = "a\nb\r\nc\rd";
        let idx = LineIndex::new(src);
        assert_eq!(idx.line_count(), 4);
        assert_eq!(idx.line_of(0), 0);
        assert_eq!(idx.line_of(2), 1);
        assert_eq!(idx.line_of(5), 2);
        assert_eq!(idx.line_of(7), 3);
    }

    #[test]
    fn position_counts_utf16_units() {
        let src = "é🎉x";
        let idx = LineIndex::new(src);
        // é = 2 bytes, 1 utf16 unit; 🎉 = 4 bytes, 2 utf16 units.
        assert_eq!(idx.position(src, 0), Position { line: 1, column: 1 });
        assert_eq!(idx.position(src, 2), Position { line: 1, column: 2 });
        assert_eq!(idx.position(src, 6), Position { line: 1, column: 4 });
    }

    #[test]
    fn offset_round_trips() {
        let src = "ab\ncé🎉\nxyz";
        let idx = LineIndex::new(src);
        for (i, _) in src.char_indices() {
            let pos = idx.position(src, i);
            assert_eq!(idx.offset(src, pos), i, "offset {i}");
        }
    }

    #[test]
    fn offset_clamps() {
        let src = "ab\ncd";
        let idx = LineIndex::new(src);
        assert_eq!(
            idx.offset(
                src,
                Position {
                    line: 1,
                    column: 99
                }
            ),
            2
        );
        assert_eq!(idx.offset(src, Position { line: 9, column: 1 }), 5);
    }

    #[test]
    fn offset_clamps_inside_surrogates_and_crlf() {
        let src = "🎉\r\n";
        let index = LineIndex::new(src);
        assert_eq!(index.offset(src, Position { line: 1, column: 2 }), 0);
        assert_eq!(index.offset(src, index.position(src, 5)), 4);
        assert_eq!(index.offset(src, index.position(src, 6)), 6);
    }

    #[test]
    fn span_excludes_end() {
        let span = Span::new(0, 1);
        assert!(span.contains(0));
        assert!(!span.contains(1));
    }

    #[test]
    fn span_overlap() {
        assert!(Span::new(0, 4).overlaps(&Span::new(3, 8)));
        assert!(!Span::new(0, 4).overlaps(&Span::new(4, 8)));
        assert!(Span::new(2, 2).overlaps(&Span::new(0, 4)));
        assert!(Span::new(0, 4).overlaps(&Span::new(2, 2)));
    }
}
