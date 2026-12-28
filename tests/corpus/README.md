# Real-world PowerShell corpus

The compatibility check compares 17 verbatim upstream files from seven projects with the [shared PowerShell pin](../powershell-oracle/fixtures/VERSION).
It measures normalized token kinds, UTF-16 spans and whether the structural parser reports an error.
Full AST and diagnostic parity belong to [#24](https://github.com/kjanat/powershell-formatter/issues/24).

## Run offline

Use the repository's Node and Rust toolchains with the locked Cargo dependencies already cached (`cargo fetch --locked` on a connected machine).
The check uses Node built-ins and runs the local Rust example with `cargo --offline`. It requires no npm install, pwsh, .NET or upstream checkout.

```sh
node --test tests/corpus/check.test.mjs
node tests/corpus/check.mjs
```

The driver checks exact file sets and SHA-256 hashes before parsing. It decodes UTF-8 and removes an initial BOM after verification, matching PowerShell's file reader.
The [Rust backend](../../crates/pwsh-parser/examples/corpus.rs) checks lossless coverage and converts byte offsets to UTF-16 code units.
Both sides use the [existing token oracle](../powershell-oracle/dump-tokens.ps1) categories.
Each [oracle entry](oracle.json) records diagnostic IDs, token count and a SHA-256 digest of the ordered JSON triples `[category, start, end]`.
Matching spans over verified source bytes also fixes the source text of each token.

The table counts files per project and per primary syntax feature. A feature labels the reason for selecting a file. A mismatch can occur anywhere in that file.
The independent totals exclude the five local [reductions](reductions/).
The formatter's [separate invariants](../../crates/pwsh-formatter/tests/corpus.rs) still include `files/pathological.ps1` (locally authored), oracle inputs and PSScriptAnalyzer parity cases.

## Regression cases

CI compares every normalized token and UTF-16 span against the pinned PowerShell projection. Any difference fails.

- [class.ps1](reductions/class.ps1) and [adjacent.ps1](reductions/adjacent.ps1) cover inheritance colons with and without a preceding space.
- [alias.ps1](reductions/alias.ps1) uses `Foreach` as a command after a pipe.
- [truncated.ps1](reductions/truncated.ps1) is intentionally invalid. Both parsers must diagnose it.
- [unresolved.ps1](reductions/unresolved.ps1) needs an external base type. PowerShell reports `TypeNotFound` and the structural parser performs no type resolution.

Inspect a mismatch with `pwsh -NoProfile -File tests/powershell-oracle/dump-tokens.ps1 -Path <verified-file> -IncludeOffsets`.
Reduce a copy by deleting unrelated statements while retaining the difference and diagnostic status. Link the reproducer to its source through `reductions` in the manifest.

## Provenance and selection

[manifest.json](manifest.json) is the inventory. Each source inherits its GitHub repository, full commit ID and license from the enclosing project.
Paths and SHA-256 digests cover the exact upstream bytes, including notices. Local reductions are edits for this repository with a source link and their own checksum.

| Upstream project                    | Attribution and terms                                                       |
| ----------------------------------- | --------------------------------------------------------------------------- |
| PowerShell/PowerShell               | [MIT](licenses/PowerShell.txt)                                              |
| PowerShell/PSScriptAnalyzer         | [MIT](licenses/PSScriptAnalyzer.txt)                                        |
| pester/Pester                       | [Pester notice](licenses/Pester.txt), [Apache-2.0](licenses/Apache-2.0.txt) |
| PowerShell/PSReadLine               | [BSD-2-Clause](licenses/PSReadLine.txt)                                     |
| PowerShell/PowerShellEditorServices | [MIT](licenses/PowerShellEditorServices.txt)                                |
| PowerShell/DSC                      | [MIT](licenses/DSC.txt)                                                     |
| Azure/azure-powershell              | [Apache-2.0 and accompanying notices](licenses/azure-powershell.txt)        |

Selection favors small, independently reviewable scripts, modules and data files with clear redistribution terms.
Exclude generated clients, third-party bundles, ambiguous licensing, binary or non-UTF-8 data, secrets and inputs requiring module, assembly or DSC resource discovery during parsing.
Review every source before updating its hash. A conservative directive check provides an additional guard.
Build scripts, module files and test functions here are data only. The runner never dot-sources or executes a sample, loads a sample module, runs Pester or builds an upstream project.

## Reproduce or refresh

From the repository root, use the following commands independently.

```sh
# Optional network check of exact upstream bytes. Restore missing files only.
node tests/corpus/check.mjs --restore

# Pinned pwsh, local inputs only. CI replays without updating expectations.
node tests/corpus/check.mjs --replay

# After reviewing a pin or input change, regenerate only the reference projection.
node tests/corpus/check.mjs --refresh
node tests/corpus/check.mjs
git diff -- tests/corpus
```

Renovate reads each project revision from `manifest.json` and proposes updates to its default branch HEAD.
It tracks the PowerShell release in `fixtures/VERSION` separately. Both kinds of updates require review.

On PRs that change the manifest, Linux CI checks each sample and license against its pinned upstream URL after offline verification.
A revision-only change passes when upstream bytes still match. If they differ, inspect the new source and license, update the vendored files and SHA-256 digests together, and run `--refresh` followed by the offline comparison.
`--restore` refuses to overwrite a differing local file. A PowerShell pin change also requires a fresh projection.
Regeneration never rewrites source checksums.
