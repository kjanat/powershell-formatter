# Oracles: PowerShell and PSScriptAnalyzer as ground truth

Neither PowerShell nor PSScriptAnalyzer is a runtime dependency of anything
this repository ships. Both are **development/CI oracles**: pinned versions
generate deterministic fixtures that ordinary `cargo nextest run` consumes without
PowerShell installed.

## tests/powershell-oracle — the tokenizer oracle

`dump-tokens.ps1` parses an input with
`[System.Management.Automation.Language.Parser]::ParseInput` and emits a
normalized `(category, text)` token stream as JSON. The Rust side
([`crates/pwsh-parser/tests/oracle.rs`](../crates/pwsh-parser/tests/oracle.rs)) applies the same normalization
to our lexer's output and requires the sequences to match exactly — which
pins token boundaries and classifications simultaneously without comparing
offsets across UTF-8/UTF-16 conventions.

Normalization deliberately blurs distinctions the formatter does not need:
`Identifier`/`Generic` (and keyword-used-as-command-name) collapse to
`word`; all operators collapse to `op`; newline/continuation trivia is
skipped; `--%` maps to `word` (PowerShell lexes it as a Generic token).

- Regenerate: `pwsh -NoProfile -File tests/powershell-oracle/generate.ps1`
- Pinned version: [`tests/powershell-oracle/fixtures/VERSION`](../tests/powershell-oracle/fixtures/VERSION)
- Inputs: hand-written coverage files (strings, numbers, commands, syntax,
  edge cases, ternaries, CRLF) plus upstream PowerShell parser test files
  (MIT; provenance in the file names).

When our lexer and pwsh disagree, **pwsh wins**; behavior gets fixed and
usually a targeted probe becomes a new fixture.

## tests/powershell-oracle/ast — syntax trees and diagnostics

[`dump-ast.ps1`](../tests/powershell-oracle/dump-ast.ps1) reads a source
file as text and calls `Parser.ParseInput` without executing the script.
The AST has its own [PowerShell pin](../tests/powershell-oracle/ast/VERSION)
so refreshing tokenizer fixtures cannot silently update the tree contract.
Run these commands from the repository root using PowerShell 7.5.2 for
the first command (also available as `make ast-oracle`). The Rust test
reads committed data offline and checks the inventory, field names, diagnostics and UTF-16 coordinates.

```sh
pwsh -NoProfile -File tests/powershell-oracle/generate-ast.ps1
cargo test -p pwsh-parser --test ast_oracle
git diff -- tests/powershell-oracle/ast
```

Each `ast/inputs/<name>.ps1` has a corresponding `ast/fixtures/<name>.json`
with the original source, AST, tokens and errors. The samples exercise both
successful parsing and recovery. The [inventory](../tests/powershell-oracle/ast/inventory.json)
covers all 63 public concrete AST classes, including kinds absent from the samples.

- Each node stores its class name, extent and fields keyed by PowerShell
  property name. Child collections retain source order. Null and empty
  collections stay distinct. Tuple members use `Item1` and `Item2`.
- The projection omits cyclic `Parent` links and inferred `StaticType`.
  It keeps `ConvertExpressionAst.Type` for the shared `Attribute` child
  and the string specialization of `StringConstantExpressionAst.Value`.
  Type names retain generic arguments and array ranks. Numbers carry a
  CLR type name and invariant text. Dynamic keywords retain their name.
- Offsets are zero-based UTF-16 code units with an exclusive end.
  The synthetic `EndOfInput` token can lie one unit beyond the source.
  Token kinds, flags and nested interpolation tokens are recorded exactly.
  Diagnostics retain the ID, extent and `incompleteInput` flag. Machine
  paths and localized messages are excluded.
- Regeneration inspects the installed parser's public properties and
  fails on inventory drift. For a deliberate upgrade, run
  `pwsh -NoProfile -File tests/powershell-oracle/generate-ast.ps1 -ShowInventory`
  with the proposed version. Review added, removed and changed properties,
  update the inventory, dumper and Rust mapping together, then change
  `ast/VERSION` and regenerate. Review the fixture diff before committing.

## tests/pssa-parity — the Invoke-Formatter oracle

`generate.ps1` runs real `Invoke-Formatter` over every input under a matrix
of settings profiles (the four presets plus one-line-block expansion,
tabs + `NoIndentation`, per-rule-only profiles, redundant-pipe collapse)
and stores the results under `expected/`. `generate-catalog.ps1` dumps
canonical command/parameter casing for the commands the fixtures use from
the *same* pwsh session, so our catalog-driven command casing is tested
against PSSA's runspace-driven casing.

[`crates/pwsh-formatter/tests/pssa_parity.rs`](../crates/pwsh-formatter/tests/pssa_parity.rs) maps each profile to
`FormatOptions`, formats each input, and requires byte equality — plus that
formatting the oracle's own output is a no-op (idempotence against the
oracle, not against ourselves).

Expected outputs are never generated with our formatter.

- Regenerate: `pwsh -NoProfile -File tests/pssa-parity/generate.ps1`
- Pinned version: [`tests/pssa-parity/expected/VERSION`](../tests/pssa-parity/expected/VERSION) (PSScriptAnalyzer)

## CI

The `powershell-oracles` job regenerates token and formatting fixtures with the runner's
PowerShell + freshly installed PSScriptAnalyzer and re-runs the
differential tests — so drift between the pinned fixtures and current
upstream is detected (reported by a `git diff --stat`, failing the
differential tests if behavior actually changed).

## Positions

PowerShell extents are 1-based lines with 1-based **UTF-16 code unit**
columns (.NET string indices). `LineIndex` reproduces exactly that; the
Unicode fixtures (astral emoji, CJK, combining accents) pin the behavior.
