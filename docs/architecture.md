# Architecture

```text
   pwsh-parser ◀── pwsh-ast
           ▲
           │
  pwsh-formatter
    ▲      ▲       ▲
    │      │       │
psfmt   dprint   JS/WASM
       plugin    package
```

## pwsh-parser

A **lossless, formatter-oriented** scanner plus shallow structural parser.
Every input byte belongs to exactly one token; concatenating token texts
reproduces the source. Spans are UTF-8 byte offsets; `LineIndex` translates
them to the 1-based line / UTF-16-column positions PowerShell extents use
(verified differentially — an astral emoji advances a pwsh column by two).

[Kani checks](kani.md) cover span arithmetic, UTF-8 boundaries, UTF-16
positions and small AST arenas.

The scanner is mode-driven, approximating the decisions PowerShell's
parser-driven tokenizer makes: command-name position, command-argument
position, expression positions, hash-key position, signature bodies
(class/enum), `using` directives, and member-name scanning. The devious
parts — generic-token rescan fallbacks, number-termination rules per mode,
`ForceStartNewToken` character classes, here-string column-0 footers, naive
`$( )` paren counting inside strings, `--%` verbatim arguments, signed
numbers, ternary interactions with variable name characters — were encoded
from PowerShell's own `tokenizer.cs`/`CharTraits.cs` semantics and are
pinned by differential fixtures in [`tests/powershell-oracle`](../tests/powershell-oracle) (see
[oracles.md](oracles.md)).

The structural pass never re-lexes. In one linear walk it produces a shallow
tree of delimiter groups (script block / hashtable / paren / subexpression /
array / bracket), a symmetric open↔close match table, statement boundaries,
and statement classification. There is deliberately no execution-grade AST:
the formatter needs nesting and boundaries, not semantics.

## pwsh-ast

See [declaration parsing and host context](declarations.md) for classes, enums,
imports, data sections and opt-in configuration syntax.

The typed tree is a separate consumer of `pwsh-parser`. It reuses the
lossless token stream (including trivia), byte spans and UTF-16 line index.
The formatter continues to call the existing `parse` and `tokenize` APIs.
Neither crate depends on an evaluator. The AST grammar uses the scanner's
cursor to choose the lexical mode at each expression boundary.

For an interpolated string or command argument, `Ast::text` returns the
original token. `ExpandableStringExpression.value` holds the decoded text
with each substitution still spelled as written. Its `literal_segments`
are UTF-8 ranges in that value. Interleave those slices with
`nested_expressions` in order, including empty slices between adjacent
variables. For example, `"$a$b!"` has three literal slices, two empty
and a final `!`. Single-quoted strings and escaped dollars have no
executable children.

A bounded scanner parses each `$()` using the statement grammar. If
nested quotes need decoding, a byte-offset map restores child, operator
and diagnostic spans to the original script. Only the outer token appears
in `Ast::tokens`. For a missing closing parenthesis at synthetic EOF,
`ParseError::synthetic_eof` records PowerShell’s extra UTF-16 position
while the byte span remains safe to slice.

The [node model](../crates/pwsh-ast/src/model.rs) maps each of the 63
concrete PowerShell 7.7.1 AST classes to one `Node` variant. Child fields
hold tree-local IDs. Shared supporting representations include the following.

- `FunctionMember.definition` points to a `FunctionDefinition`. The definition
  owns the parameters and body, preserving the parent chain of class methods.
- `MemberAttributes` stores the common method and property bits. Only
  properties use `LITERAL`. Boolean accessors such as `IsHidden` derive
  from these bits. The sole foreach flag is `parallel`.
- `TypeName` records the source span and full name, including any generic
  arguments and array suffixes. The model flattens the upstream type-name
  hierarchy and performs no CLR type resolution.
- `ConvertExpression.type_constraint` represents both the reference
  `Type` and its inherited alias `Attribute`, so visitors see it once.
  A `Clause` pairs a condition with a body for both if and switch.
- `SyntaxToken` records the reference token kind name and extent for
  operators. `Constant` carries a type name and invariant value as text.
  The source span retains the literal spelling.

Call `pwsh_ast::parse(source)` to parse [scripts and functions](syntax-coverage.md)
and inspect diagnostics, or construct trees bottom-up with `Builder`.
Editors can traverse surviving children of `ErrorExpression` and
`ErrorStatement`. Execution clients should reject a parse when
`ParseResult::is_valid()` returns false. It checks diagnostics and recovery
nodes across nested scripts. The formatter's structural `is_incomplete`
flag can be false for invalid input such as `$x = 1 +`.
Host-specific type, symbol and command resolution remain separate checks.

An assignment owns its whole right-hand statement. A pipeline keeps
expression and command stages in source order with redirections on each
stage. Chains group left to right and carry the background flag on the
outermost node. Command names remain unresolved.
Functions, anonymous blocks and the root script share parameter and
named block parsing. A bare filter body gets an implicit process block.
Other bare bodies get an implicit end block. Statement lists keep traps
separate from ordinary statements. Literal `#requires` metadata comes from
comment tokens without loading any modules or assemblies.

The builder checks span boundaries and single-parent topology. Grammar
productions are responsible for the kinds allowed in each child role.
`children` exposes every structural edge. `visit` follows PowerShell 7.7.1
`AstVisitor2` order, skipping data command allowlists and foreach throttle
limits. `find` tests the start node as PowerShell's `Ast.Find` does and
searches through base-constructor calls without matching the call itself.
`Nested::Skip` stops at function definitions, traps and script block
expressions. It skips their children, including function parameters and
trap type constraints.

A flat arena and explicit worklist keep traversal and destruction off the
call stack. The builder accepts type metadata deeper than the parser's
64-name limit. Destruction detaches both base types and generic arguments
on a heap worklist, including when a builder rejects an insertion.
Cloning and debug formatting also walk type metadata iteratively. Debug
output keeps type names compact even in pretty mode so indentation cannot
grow quadratically with depth.

The [commands example](../crates/pwsh-ast/examples/commands.rs)
parses a function, prints each command and its enclosing function, and
uses `Nested::Enter` to reach `Get-Date` inside a string substitution.
The example also reports a later missing operand at line 5, UTF-16 column
15. The source includes an emoji so a byte column would be incorrect.
It runs with cached Cargo dependencies and requires no PowerShell or .NET.

```sh
cargo run --offline --locked -p pwsh-ast --example commands
cargo test -p pwsh-ast
cargo build -p pwsh-ast --target wasm32-unknown-unknown
```

## pwsh-formatter

**Parse once, format once.** The engine splits the token stream into
significant tokens and the *gaps* (trivia runs) between them. Formatting
rules never edit text; they update per-gap layout state:

```text
source
  ↓ one lexical/structural analysis
lossless tokens + structure
  ↓ phases update gap decisions (Join{n spaces} / Break / indent level)
     and token respellings (casing)
one layout state
  ↓ one render
formatted source
```

Phases run in PSScriptAnalyzer's rule order — close brace, open brace,
whitespace, width-aware reflow, indentation, alignment, casing — each
reading the layout state left by its predecessors. That reproduces
`Invoke-Formatter`'s parse→fix fixpoint without reparsing *within a pass*;
the verification steps below may re-scan the rendered output afterwards,
and in rare cases trigger one more whole-file pass.

Comments and blank lines live inside gaps and are preserved by the renderer;
strings, here-strings, and `--%` arguments are opaque single tokens and are
never touched. A post-format verification re-scans the output and returns
the input unchanged if any protected content would differ (this can only
trigger on structurally odd input where moving tokens across lines flips
mode-dependent lexing).

Idempotence is enforced, not assumed: PowerShell token classes depend on
layout (`=` after a command name is an argument; at statement start it is
an operator), so a layout change can hand a re-format a different token
stream. When whole-file formatting changes the text, the engine verifies
the result is a fixpoint, stepping once more if reclassification moved it;
input that never stabilizes (not observed outside adversarial fuzzing) is
returned unchanged with a diagnostic. Already-formatted input pays for no
extra pass. Range formatting is exempt — the range names coordinates in
the original text, so only one pass is meaningful.

Range formatting falls out of the model: each gap decision and respelling
has an original span, and rendering applies only those inside the requested
range, emitting original bytes elsewhere.

Malformed input policy: unbalanced delimiters or unterminated strings mark
the parse incomplete and the input is returned byte-identical, with
diagnostics.

## Adapters

- [`cli/psfmt`](../cli/psfmt) — argument parsing, file I/O (atomic `--write`), exit codes.
- [`crates/dprint-plugin-pwsh`](../crates/dprint-plugin-pwsh) — dprint Wasm ABI + config resolution.
  Known config keys are derived from `FormatOptions`' own serde surface, so
  the plugin cannot drift from the core.
- [`crates/pwsh-formatter-wasm`](../crates/pwsh-formatter-wasm) + [`packages/formatter`](../packages/formatter) — wasm-bindgen
  boundary and the npm package (browser + Node entries).

Adapters contain no formatting policy.

## Safety

Workspace Rust lints forbid unsafe code. The private [pwsh-icu](../crates/pwsh-icu/src/lib.rs)
crate uses its own lints for the C ABI boundary. It requires a safety comment
for each unsafe block. The execution engine uses the Unix library search
path for versioned ICU libraries, an absolute system path on Apple platforms
and System32 on Windows. It retains ICU for the life of the process.
The same crate wraps Core Foundation locale discovery and the Windows
locale, time zone and National Language Support APIs. The formatter
has no dependency on this crate.

Formatting never executes
code, touches the network, or reads the filesystem (the CLI reads exactly
the files it is told to). Command/parameter casing data is injected via
`CommandCatalog`; no runspace, ever.
