# Execution oracle

The reference program in `function-output` emits three Int32 records in order, 2, 4 and 6.
The function emits 1 before returning, the pipeline enumerates 2 and 3, and the final
expression after the return never runs.

Run the Rust checks from the repository root with cached dependencies.

```sh
cargo test --locked --offline -p pwsh-runtime -p pwsh-engine
```

These tests check the recorded sources, inputs, version, typed results and feature
matrix offline. The comparator reports the first differing field, for example
`scalars.records[0].value.type` when an Int32 becomes an Int64. Regenerating results with PowerShell
requires the separate opt-in step below.

## Verify or refresh

**Review the manifest and runner before invoking them.** Each example executes
with your account's permissions. Process isolation is no security sandbox.
Keep parser, formatter, fuzz and downloaded corpus inputs out of this manifest.
Use only deterministic, self-contained inline examples with explicit string
pipeline inputs (`[]` for none).

Use the PowerShell version pinned in [VERSION](../powershell-oracle/fixtures/VERSION).
The first command compares the recording with `oracle.json`. The second replaces
it after every worker succeeds and the offline Rust reader validates the staged
candidate. Refresh needs Cargo with cached workspace dependencies. The candidate
lives beside the recording so the final rename is atomic. Failed validation
leaves the previous file intact.

The recording includes FNV-1a fingerprints of the manifest, supervisor,
publisher, capture host, environment launcher, version check and runner.
Refresh requires the [baseline environment](../../docs/oracles.md#reproducing-runtime-data).
Offline tests compare the producer bytes, version pin and environment against
the runtime provenance manifest. A host replay compares the resulting cases
without publishing data. Run a trusted refresh after
reviewing changes to those inputs.

```sh
pwsh -NoLogo -NoProfile -NonInteractive -File tests/execution/dump-execution.ps1
python3 tests/powershell-oracle/environment.py pwsh -NoLogo -NoProfile -NonInteractive -File tests/execution/dump-execution.ps1 -Refresh
```

Each case gets a fresh profile-free, noninteractive process, a temporary working
directory and home, and the culture and timeout in [manifest.json](manifest.json).
One deadline covers process startup, compilation of the single-use capture
host, worker exit and both redirected pipes. Cleanup has a separate two-second
budget. A dedicated supervisor enters a private POSIX session on Unix or
a kill-on-close Job Object on Windows before starting the worker. Failure to
establish containment stops the run. The supervisor owns the group or job
until the pipes drain, even when the worker exits first. Closing the parent
control pipe signals cancellation. Normal completion also terminates remaining
group or job members, including children with their own redirected streams.
The Unix mechanism covers descendants that remain in the process group.
A cleanup failure is attached to the original exception.

The existing PowerShell oracle CI jobs run the fixed lifecycle probes on Linux,
macOS and Windows with `-LifecycleOnly`. They never execute the example manifest.
Run the full tests, including staged publication, with the refresh prerequisites.

```sh
pwsh -NoLogo -NoProfile -NonInteractive -File tests/execution/check-runner.ps1
```

The host captures objects as they reach each stream. An empty record list differs
from one null record. Arrays store their element type, lengths and lower bounds for each dimension,
with items in row-major order. The number of lengths gives the rank.
Numbers carry their type and invariant text to preserve integer widths. Ordinary
hashtable keys sort ordinally and ordered dictionaries retain insertion order.
Termination records distinguish completion, uncaught errors and explicit exits.
A continued error keeps its ID, message and position and permits successful
completion. Progress includes current operation and seconds remaining as well
as activity, parent, status, percentage and record kind.

When adding a case, link its ID in [matrix.json](matrix.json), refresh, inspect
the diff and rerun the Rust checks. Track language features, built-ins and host
capabilities separately. A row is `supported` when all linked cases match native
results, `partial` when some match and `unsupported` when none match.
A match requires the entire ordered record sequence and termination to agree.
The harness reports the first difference for each mismatching case and counts
unimplemented cases separately. Partial rows list the exact matching IDs in
`matched`, so regressions cannot hide behind an unchanged count. Each stream
built-in has a dedicated fixture. The separate host cases check interleaving,
progress activity IDs, parent relationships, updates and completion.

## Native execution

The [engine](../../crates/pwsh-engine/src/lib.rs) executes each manifest source
with its declared input. The test harness projects each event while the frame
is live, before another statement can mutate its values. A native error can
never supply an expected record. The matrix reports fixture coverage, so a
matching row makes no claim about unrelated scripts or command parameters.

[Reviewed differences](differences.json) pin both sides of an intentional
divergence at specific JSON paths. The offline test verifies the original
recording and compares the complete native result with only those fields
changed. The matrix still counts the original mismatch. See
[unsigned negation](../../docs/powershell-quirks.md#unsigned-negation-can-lose-precision).

Use `pwsh_engine::execute` for success, diagnostic and progress events.
Returning `ControlFlow::Break(())` cancels suspended producers as well as the
current consumer. Ranges stream one item at a time. Collection budgets are
opt-in. To limit materialized ranges, command assignments and typed arrays,
set `ExecutionLimits::collection_items` through `Session::set_execution_limits`.
CLR array size limits still apply. Input to a process block consists of
strings in host order.

A bound member captures its receiver. A host may keep the returned
`Retained` and pass it to `pwsh_engine::invoke_bound` with arguments from
the same session. Its result distinguishes a void call from an explicit
null. The session traces receiver edges, including cycles through dictionary
entries. The [member tests](../../crates/pwsh-engine/tests/members.rs)
exercise mutation after the producing frame exits and after collection.

The [catalog generator](../../crates/pwsh-engine/generate-members.ps1) reads
public member names, signatures and type metadata from the pinned PowerShell.
Use `make runtime-oracles` for all runtime artifacts or follow the
[PowerShell upgrade procedure](../../docs/oracles.md#upgrading-powershell)
for a pin change. Native calls dispatch to Rust handlers.

The [catalog test](../../crates/pwsh-engine/src/members/coverage.rs) probes
every generated signature directly and through `PSMethod.Invoke`. It checks
each receiver's total against the original PowerShell overload definitions,
including inherited interface signatures. Several
signatures can select the same implementation. Each probe must return normally
or produce a specific expected exception. A missing handler fails the test.
Separate integration tests check values, mutations, aliasing and diagnostics.

Direct calls can lend a typed array to a span parameter. For example,
`(12).TryWriteBigEndian($bytes, [ref]$count)` writes into a sufficiently
large byte array. A bound call passes arguments through `Object[]` and
loses that conversion. See [PowerShell quirks](../../docs/powershell-quirks.md)
for reflected methods that PowerShell cannot invoke and the policy for
by-reference returns.

The [culture generator](../../crates/pwsh-engine/generate-cultures.ps1)
records numeric symbols, grouping, patterns and localized calendar names.
Use `make runtime-oracles` to reproduce the recorded environment.
Calendar arithmetic is Gregorian. On Linux, string comparisons use the loaded
ICU build for linguistic ordering and ordinal case mappings. The fallback
uses ICU4X and the pinned case tables. String hashes
are seeded per process, so compare hash equality within one session.

## Operator results

The separate [operand recording](operands.jsonl) covers 18 binary operators on
every ordered pair of 21 literal expressions, plus four unary operators on
each expression. Run `cargo test --locked --offline -p pwsh-engine --test operands`
to compare all 8,022 results. Each cell records the ordered stream of typed
values, no output as an empty list, or the PowerShell error ID and message.
The header identifies the pinned environment, producer and expression order.
Each binary row fixes the operator and left operand. Unary rows follow.

Review the literals in [dump-operands.ps1](dump-operands.ps1) and the
[independent Rust inventory](operand_cases.rs) together. The script runs only
these small pure expressions in a profile-free pinned process. It accepts no
source files, script arguments or corpus inputs. The Rust test builds expressions
from the inventory and never executes text from a recording.

Use `make check-operands` to replay PowerShell and `make refresh-operands` to
replace the recording after Rust validates the staged file. The full
`make refresh-powershell` also refreshes this recording. Review changes in
behavior against the offline tests before accepting a new baseline.
