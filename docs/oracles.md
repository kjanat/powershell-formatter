# Oracles: PowerShell and PSScriptAnalyzer as ground truth

Neither PowerShell nor PSScriptAnalyzer is a runtime dependency of anything
this repository ships. Both are **development/CI oracles**: pinned versions
generate deterministic fixtures that ordinary `cargo nextest run` consumes without
PowerShell installed.

## Upgrading PowerShell

[mise.toml](../mise.toml) reads the [PowerShell version](../tests/powershell-oracle/fixtures/VERSION)
tracked by Renovate. Change that one pin for a PowerShell upgrade. The official
Linux x64 release includes its own .NET runtime. Each generator checks the
loaded runtime against the version in that release's `pwsh.runtimeconfig.json`.
A .NET patch shipped with PowerShell therefore follows the shell upgrade.

Use Linux x64 with Python 3.11+, curl, dpkg-deb, Node.js and Rust.
Review the AST inventory as described below and the [execution manifest
and runner](../tests/execution/README.md) first. The last command
**executes the reviewed examples**.

```sh
mise install powershell node
cargo fetch --locked
mise exec -- make refresh-powershell
```

Review the diff and run `make rust-test`. The refresh rebuilds runtime tables,
managed test images, parser fixtures (including Linux recovery), tokens, the parser-only
corpus oracle and the separate execution recording. A changed API or behavior may require a Rust change
or an explicit compatibility decision. PSScriptAnalyzer has its own pin.

### Reproducing runtime data

Run `mise exec -- make runtime-oracles` to rebuild only the runtime data.
CI runs the same target and rejects a dirty checkout. Neither runs the
execution examples. The [launcher](../tests/powershell-oracle/environment.py)
caches Debian packages by SHA-256, verifies their checksums and package
versions, then extracts them in a temporary directory. It sets .NET's ICU
search path and version, the culture, time zone and zone database for the
generator processes. No system installation is needed. The generators verify
the loaded ICU libraries before writing anything.

The [provenance manifest](../tests/powershell-oracle/runtime-provenance.json)
records the observed environment and hashes of generator inputs and outputs.
The [generator](../tests/powershell-oracle/generate-runtime.ps1) stages casing,
culture and calendar tables, member signatures, conversion ranks, reflection
data and managed images before publishing changes. `make check-runtime-oracles`
checks the manifest and tests rejection of stale inputs, outputs and pins.
For a byte comparison without writing the checkout, use
`mise exec -- python3 tests/powershell-oracle/environment.py pwsh -NoProfile -File tests/powershell-oracle/generate-runtime.ps1 -Reproduce`.

To change ICU or tzdata, update its package version, Debian Snapshot URL and
SHA-256 together in `mise.toml`. Review that diff separately from the shell
upgrade when possible. An unavailable ICU build fails generation.

### Host behavior

`make check-icu` runs the same [fixed probes](../tests/powershell-oracle/icu-probes.ps1)
in separate processes with each ICU build in `mise.toml`. It first compares
PowerShell output to the [baseline](../tests/powershell-oracle/icu-baseline.json)
and [comparison](../tests/powershell-oracle/icu-comparison.json) recordings.
The Rust tests check the loaded ICU version and execute the recorded
expressions. They exercise the literal and constructor comparers, keys
inserted before index promotion, updates, deletion and Canadian English
short dates. Run `make refresh-icu` to update just these recordings.
The full PowerShell refresh includes both. The comparison profile cannot
publish the baseline runtime tables or execution recording.

The [host probes](../tests/powershell-oracle/check-host.ps1) run separately on
Linux, macOS and Windows with the system's globalization and zone data.
PowerShell and Rust run the same [fixed script](../tests/powershell-oracle/host-cases.ps1)
and compare their output records directly. This covers both culture names,
the historical Brussels offset, summer and winter offsets, short dates,
key replacement, indexed removal and Turkish comparison. Both engines
also check the upper calendar bound. Windows repeats the comparison in a
fresh process using NLS. Host results never rewrite the baseline. See [examples of version-dependent behavior](powershell-quirks.md#host-variation-in-name-matching).

## Execution oracle

The [execution runner](../tests/execution/README.md) **executes** only the
reviewed programs in its own manifest. It records typed output, stream order
and termination for the CLR-free engine. Run it manually after reviewing the
code. Ordinary Rust tests compare native results with the checked-in recording.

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
The tokenizer and AST generators require the same [PowerShell version](../tests/powershell-oracle/fixtures/VERSION).
Run these commands from the repository root using the pinned shell for
the first command (also available as `make ast-oracle`). The Rust test
reads committed data offline and checks the inventory against
`pwsh_ast::NodeKind`, field names, diagnostics and UTF-16 coordinates.

```sh
pwsh -NoProfile -File tests/powershell-oracle/generate-ast.ps1
cargo test --offline --locked -p pwsh-ast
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
  Type names retain generic arguments and array ranks. An array records
  its outer rank, any intermediate arrays in `layers` from outside in,
  and the innermost `element`. Each layer retains both names, assembly,
  extent and rank. This keeps deeply nested arrays within the JSON
  serializer's depth range. Numbers carry a CLR type name and invariant
  text. Dynamic keywords retain their name.
- Offsets are zero-based UTF-16 code units with an exclusive end.
  The generator and reader consume one leading UTF-8 BOM before measuring
  offsets. Recovery can emit multiple `EndOfInput` tokens, even inside
  interpolation. These zero-width tokens can lie one or two units beyond
  the source. Incomplete-input diagnostics can point there too.
  Token kinds, flags and nested interpolation tokens are recorded exactly.
  Diagnostics retain the ID, extent and `incompleteInput` flag. Machine
  paths and localized messages are excluded.
- Regeneration inspects the installed parser's public properties and
  fails on inventory drift. For a deliberate upgrade, run
  `pwsh -NoProfile -File tests/powershell-oracle/generate-ast.ps1 -ShowInventory`
  with the proposed version. Review added, removed and changed properties,
  update the inventory, dumper and Rust mapping together, then change
  `fixtures/VERSION` and regenerate. Review the fixture diff before committing.

### Live parser audit

Run `make oracle-audit` with the pinned PowerShell and cargo-nextest.
The oracle CI job and `mise run oracles` include this step. It parses every
token input, 87 targeted examples and 478 successive prefixes of 16 scripts.
The Rust fixture reader checks the generated trees, tokens, diagnostics and
UTF-16 positions. Temporary files are removed even on failure. To reproduce
a failing case, look up its name in the output of
`pwsh -NoProfile -File tests/powershell-oracle/audit-inputs.ps1`.

The same command records `AstVisitor2` and both `FindAll` search modes
for the extended inputs, checked-in AST fixtures and 13 targeted scripts.
Four public constructors add traversal cases, including both host-dependent kinds.
The test requires all 63 kinds. It rebuilds the trees from child roles and
compares visitor order, search callbacks and the first match by node identity.
Spans and scalar values are placeholders in this traversal test.
Regular workspace tests stay offline.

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

## Reference updates and upstream drift

Renovate proposes stable PowerShell releases against the shared version file.
Mise reads this file locally and in CI. The `powershell-oracles` job regenerates
the token, AST and PSScriptAnalyzer fixtures, runs differential tests and
fails on changes to tracked fixtures. Review any drift before merging.
For example, parsing `[Foo()]` reports `UnexpectedAttribute` in both 7.5.2
and 7.7.1. Only 7.7.1 preserves the attribute in `ErrorExpressionAst.NestedAst`.

To refresh locally, install the pinned analyzer once and run the oracle tests.

```sh
mise exec -- pwsh -NoProfile -Command 'Install-Module PSScriptAnalyzer -RequiredVersion (Get-Content tests/pssa-parity/expected/VERSION -Raw).Trim() -Scope CurrentUser -Force'
mise run oracles
git diff -- tests/powershell-oracle tests/pssa-parity
```

[PowerShell parser drift](../.github/workflows/powershell-upstream.yml) runs
Mondays at 05:17 UTC and on manual dispatch. PRs run the pinned probe in
`make oracle-audit` against the committed AST fixtures. Only the scheduled
or manually dispatched workflow selects moving targets.

Each run resolves PowerShell's `master` once. Read-only jobs run independently.

- `sources` fails on a diff in `Parser.cs`, `ast.cs` or `tokenizer.cs` from
  the pinned tag to that revision. A source change may have no observable effect.
- `behavior (stable)` installs the latest stable PowerShell with mise. The
  action reports its version and install path, leaving the pin on `PATH`.
  The job resolves the release tag to a commit and probes that installation.
- `behavior (upstream)` builds the same revision used by `sources`, with the
  SDK from PowerShell's `global.json` and public NuGet packages.

Both behavior jobs parse the AST fixtures, extended audit inputs and seeded
programs in separate PowerShell processes. The probes compare public fields,
typed literals, tokens, diagnostics, visitor order and both search modes.
They never evaluate a sample or refresh a fixture. Setup, build and probe
failures are reported separately from completed comparisons.

Download `parser-stable` or `parser-upstream` for checkout and source revisions,
the build SDK version when applicable, and `behavior.json`. The JSON records
runtime versions, parser assembly hashes, seed, inventory differences and
the first differing field per case and category. For each changed category,
it also gives the first original input and a bounded reduction. Review the
reduced input and add a focused fixture for a confirmed change.

To compare a local candidate with the pinned `pwsh` on `PATH`, set both
paths explicitly. Set `PWSH_CASE_SEED` to replay another seed.

```sh
PWSH_CANDIDATE=/absolute/path/to/pwsh PWSH_DRIFT_REPORT="$PWD/behavior.json" \
  cargo test --locked -p pwsh-formatter --test differential -- --ignored --exact upstream::parser_behavior
```

## Positions

PowerShell extents are 1-based lines with 1-based **UTF-16 code unit**
columns (.NET string indices). `LineIndex` reproduces exactly that; the
Unicode fixtures (astral emoji, CJK, combining accents) pin the behavior.

## Runtime contract

Run `pwsh -NoProfile -File tests/powershell-oracle/surface.ps1` to compare
the public AST properties, generic arguments, declaring classes, language
enums and parser resource keys with `ast/surface.txt`. A field's role and
collection type describe its shape. `Unknown` means that the runtime
publishes no nullability annotation. Resource keys include helper messages.
`ast/diagnostics.txt` separately records observed ID and incomplete-input
pairs from the extended corpus. The traversal audit checks order independently.

For a pin change, review `surface.ps1 -Refresh` and
`audit.ps1 -RefreshDiagnostics` alongside the inventory and fixture diffs.
Normal CI never updates these two snapshots.

## Reproducing the reference

Run `pwsh -NoProfile -File tests/powershell-oracle/reproduce.ps1`.
Two fresh processes regenerate the AST and token fixtures in separate
temporary directories under en-US and tr-TR. Each compares file names and
SHA-256 hashes against the checkout. CI runs this on Linux, macOS and Windows.
Use the normal generation commands to review an intentional change first.
The offline tests reject missing nullable fields and incorrect coordinates
and preserve integer digits above JavaScript's safe integer range.

## Executable invariants

- **Lossless scanner and coordinates** — `pwsh-formatter/tests/properties.rs`
  reconstructs bounded arbitrary UTF-8 input from contiguous spans and checks every
  character boundary against UTF-16. CRLF has no separate editor position between
  its two code units.
- **Deterministic formatting** — The same tests compare complete results including
  diagnostics, preserve declined input and require a stable second pass on success.
- **Tree integrity** — `pwsh-ast/src/audit.rs` compares parents and ordered
  identities against live traces. `pwsh-ast/tests/tree.rs` exercises rollback,
  skipping, early exit and deep traversal and drop on a small stack.
- **Syntax and recovery** — `pwsh-formatter/tests/differential.rs` compares
  PowerShell projections before and after default formatting on valid and incomplete
  inputs. It removes source extents and error positions while retaining child order,
  scalar fields, error IDs and incomplete-input flags.

Run `make rust-check` for offline properties and `make oracle-audit` for
live comparisons. These bounded tests give evidence for exercised cases.
Full Rust grammar equivalence remains part of #24.

## Mutation tests

Run `node tests/mutations.mjs` from the repository root with Node and
the [CI version of cargo-mutants](../.github/workflows/ci.yml) on `PATH`.
Cargo-mutants tests an unchanged copy first, then changes one production
rule at a time and reruns offline tests. The [baseline](../tests/mutations.mjs)
targets lexical precedence (`1..5` vs. decimals), command mode, UTF-16
offsets, diagnostic recovery, shared type and string values, interpolation
completeness, omitted children and traversal order. The two identical
`LineIndex::offset` entries cover different comparisons in the same method.
Both the CRLF checkpoint and the final UTF-16 scalar boundary must be caught.

Inspect `target/mutants.out/outcomes.json` or download CI’s `mutations`
artifact for results, diffs and test logs. A caught (killed) mutation
compiled and failed a test. A missed (surviving) mutation passed.
Unviable mutations failed to build. Timeouts are inconclusive.

Every baseline entry must be caught exactly once. When a mutation survives,
add a regression test and rerun the check. If a change is behaviorally
equivalent, document why beside its replacement in a reviewed baseline
change. Keep the original behavior covered. Add new entries using the
description after the source location in
`cargo mutants --list -p pwsh-parser -p pwsh-ast`.

## Replaying a differential failure

The fixed CI budget is 96 programs with seed 771. The generator expands
expressions to depths 1–3 inside assignments, commands, pipelines, conditionals
and arrays. It also emits incomplete input and verifies the reference parser
reports errors on those cases. The checker compares normalized token categories,
text and UTF-16 boundaries before checking formatting and recovery. No generated
program is executed.

Run `PWSH_CASE_SEED=771 make oracle-audit` from Bash to reproduce that run.
A failure prints its seed, case index, original source, mismatch and a reduced
source. Reduction tries up to 128 deletions at Unicode scalar boundaries and
keeps only candidates in the same failure class. This bounds work without
guaranteeing a globally minimal example. The live negative control introduces
a token category mismatch and requires reduction to `42`.

Recheck the reduced input, save its exact bytes under
`tests/powershell-oracle/inputs/` for scanner failures or `ast/inputs/` for
structure and diagnostic failures, then run `make oracles`. Inspect the JSON
diff and add a focused assertion for the behavior. Run `make oracle-test`
and `make oracle-audit` before committing the input, expectation and test.
