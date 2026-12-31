# pwsh-parser

`pwsh-parser` is the lossless, formatter-oriented PowerShell lexer and
structural parser used by `pwsh-formatter`.

It preserves the original source through byte-accurate spans and treats
strings, here-strings, and comments as protected content. The parser identifies
formatting-relevant structure without evaluating PowerShell or requiring a
PowerShell installation.

## Usage

```rust
use pwsh_parser::{parse, tokenize};

let source = "if($value){'yes'}";
let tokens = tokenize(source);
let structure = parse(source);

assert!(!tokens.tokens.is_empty());
assert!(!structure.root.children.is_empty());
```

## Host budgets

`parse` and `tokenize` have no configured limits. For untrusted or interactive
input, pass a `ParseLimits` value to `parse_with_limits` or
`tokenize_with_limits`. Each field defaults to `None`.

```rust
use pwsh_parser::{ParseLimits, parse_with_limits};

let limits = ParseLimits {
    input_bytes: Some(1_000_000),
    nesting_depth: Some(64),
    diagnostics: Some(10),
};
let result = parse_with_limits(&"(".repeat(20), limits);
assert!(result.is_incomplete);
assert!(result.diagnostics_truncated);
assert_eq!(result.diagnostics.len(), 10);
```

The byte budget counts UTF-8 bytes. Exceeding it returns a single opaque
token for the file. The depth budget counts open delimiter pairs, excluding
the root. The first excessive opener and the remaining input become one
opaque token. Concatenating the token texts still recovers the source.
The diagnostic budget covers lexical messages followed by unclosed openers
in innermost-first order. Check `is_incomplete` even if no messages are
retained. A zero diagnostic budget suppresses all messages.

## Parser-controlled scanning

Use `Cursor` when grammar context determines token boundaries. For example,
`2+2` starts with a number in expression mode and forms one command argument
after `Write-Output`. Changing mode discards pending lookahead and rescans
from the same byte offset.

```rust
use pwsh_parser::{Cursor, ScanMode, TokenKind};

let source = "2+2";
let mut cursor = Cursor::new(source);
assert_eq!(cursor.peek().unwrap().kind, TokenKind::Number);
cursor.set_mode(ScanMode::CommandArgs);
assert_eq!(cursor.advance().unwrap().text(source), "2+2");
```

`peek` and `advance` expose newlines. Use `leading_trivia` to inspect comments
and backtick continuations. A token's `operator(source)` gives its PowerShell
operator kind and `text(source)` preserves spelling. Pair each `checkpoint`
with `commit` or `rewind` in reverse order. Rewinding restores the delimiter
stack, modes, trivia and diagnostics. For interpolation, `nested(span)` creates
an independent scanner bounded by that span with absolute byte offsets and
UTF-16 positions. `subexpression(remaining)` finds the matching close of
an interpolated `$(...)` and the quote escapes inside it. Nested cursors
share the source indexes. `finish` returns the complete lossless token stream.

See the [project README](../../README.md) for the complete formatter project.
