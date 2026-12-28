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

## Reviewing differences

The initial baseline has four mismatching upstream files and seven differing Rust tokens.

- Pester, PowerShellEditorServices and DSC expose a class inheritance colon classified as a word. For a colon adjacent to the class name, the scanner also merges two tokens. See [class.ps1](reductions/class.ps1) and [adjacent.ps1](reductions/adjacent.ps1).
- Azure PowerShell uses `Foreach` as a command after a pipe. Rust classifies it as a keyword. See [alias.ps1](reductions/alias.ps1).
- [truncated.ps1](reductions/truncated.ps1) is intentionally invalid. Both parsers must diagnose it. [unresolved.ps1](reductions/unresolved.ps1) needs an external base type. PowerShell reports `TypeNotFound` and the structural parser performs no type resolution. The report keeps those controls separate from valid inputs.

Each row in [known.json](known.json) contains one exact Rust token followed by its expected PowerShell token(s).
The check first verifies the Rust triple, substitutes only that row and compares the entire resulting stream to the oracle digest.
New differences and stale exceptions both fail. A fix should remove the corresponding rows for the upstream source and reductions.
For a new mismatch, inspect the normalized reference with `pwsh -NoProfile -File tests/powershell-oracle/dump-tokens.ps1 -Path <verified-file> -IncludeOffsets`.
Reduce a copy by deleting unrelated statements while retaining the difference and diagnostic status. Link the small reproducer to its source through `reductions` in the manifest, then review any exception with the reproducer.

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

For an upstream update, select a full commit, inspect its source and license files and compare their SHA-256 digests with `sha256sum` or `Get-FileHash`.
Replace the reviewed files and update the corresponding manifest fields together.
Run `--restore` to compare against the pinned raw URLs. It refuses to overwrite a differing local file.
The oracle records a digest of the shared version string, so changing the pin requires a fresh projection.
Regeneration never rewrites reviewed exceptions or source checksums.
