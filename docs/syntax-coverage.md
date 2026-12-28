# Syntax compatibility

Run `make oracle-audit` with cargo-nextest and the
[shared PowerShell pin](../tests/powershell-oracle/fixtures/VERSION).
The audit checks the coverage baseline and validates the JSON against the
[report schema](../tests/powershell-oracle/ast/syntax-coverage.schema.json).
Each successful run prints its own `target/syntax-coverage/<run-id>/` directory
containing `matrix.json` and `matrix.md`. After the oracle checks pass, CI adds
that run’s Markdown table to the job summary and uploads both files as the
`syntax-coverage` artifact.

Each feature ID is a public concrete AST class. The row links to the
grammar issue responsible for that syntax. Read the columns independently.

- **Modeled** — Rust `NodeKind::ALL` matches the [inventory](../tests/powershell-oracle/ast/inventory.json). The JSON row points to the matching entry.
- **Traversed** — Rust rebuilds a tree from the PowerShell trace and verifies kinds, parent identities, visitor order and searches with and without nested blocks.
- **Parsed** — A Rust projection from valid source matches the reference projection.
- **Recovered** — A Rust projection from malformed source matches the reference, including surviving children, diagnostics and incomplete-input flags.

`verified` means at least one case passed that check. `constructed-only`
means the visitor reached the kind only in trees built with PowerShell
constructors. `unsupported` means the reference has a source case but no
Rust parse has matched that category yet. `untested` means the audit has no
case of that kind for that column. A mismatch fails the audit.

`pwsh_ast::parse(source)` returns a source-backed tree and diagnostics.
It parses expressions, assignments, commands, pipelines and pipeline
chains, functions, filters, parameter declarations and named blocks.
Control flow includes labeled loops, switch clauses, jumps, traps and
exception handlers. Recursive grammar transitions are limited to 64 levels. Flat
binary, postfix and pipeline chains do not consume this budget.

For the `interpolation*`, `incomplete-interpolation`, `expr-*`, `pipeline-*`, `block-*`, `flow-*`, `comment-only`,
`arithmetic`, `precision`, `argument`,
`leading-pipe` and `recovery` fixtures the audit compares Rust trees
with PowerShell, including child roles, scalar values,
UTF-16 positions and diagnostics. Only a complete match counts toward
`parsed` or `recovered`. Replaying visitor traces alone verifies traversal.
The fixtures cover literal script requirements and selected recovery
paths. Full diagnostic parity remains in progress.

## Reproducing a case

The JSON evidence arrays list distinct trace names. A class repeated in
one tree counts once. `valid` and `malformed` refer to the whole source
according to PowerShell's diagnostic list. A node in a malformed script
can itself be well formed.

- `fixture-*` comes from [AST inputs](../tests/powershell-oracle/ast/inputs).
- `audit-*` comes from [audit-inputs.ps1](../tests/powershell-oracle/audit-inputs.ps1).
  The suffix identifies a token fixture, numbered example or seed prefix.
- `visitor-*` and constructor cases come from
  [audit-traversal.ps1](../tests/powershell-oracle/audit-traversal.ps1).

The `decl-*` fixtures and incomplete module and namespace cases also compare
source projections. See [declaration parsing](declarations.md) for the boundary
between source evidence and constructed keyword examples.

## Reviewing the baseline before #24

The [baseline](../tests/powershell-oracle/ast/syntax-baseline.json) records
the issue number and minimum distinct case counts per feature and origin.
The optional `parsed` and `recovered` floors default to zero. CI never
rewrites the baseline. Counts measure breadth, so replacing one case with
another can preserve a count. Review the evidence IDs as well.

1. Run the audit before and after the change. Compare the JSON evidence,
   especially cases that switched from valid to malformed. For a pin
   update also follow the [oracle review](oracles.md#reference-updates-and-upstream-drift).
2. Investigate any missing class, lost coverage or mismatch. Reduce a
   discrepancy to an input and add a regression fixture. A failing
   comparison cannot be waived by reducing a floor.
3. Record the implementation issue for each new feature. Raise the relevant
   floors as coverage grows. Explain any intentional decrease with the
   affected case IDs and a linked issue in the PR. Before closing #24,
   review every constructed-only, unsupported and untested entry.
4. Run `cargo test --locked -p pwsh-ast --lib audit::coverage` for the
   offline negative controls, then rerun `make oracle-audit`.
