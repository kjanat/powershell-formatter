# PowerShell quirks

[Tracker #95](https://github.com/kjanat/powershell-formatter/issues/95) follows
the [formatter's upstream log](pssa-quirks.md). These observations reproduce
on PowerShell **7.7.1**. The notes distinguish binding rules from possible upstream bugs.
Confirmation on the development branch is still pending.

Run the following with `pwsh -NoProfile`. It only parses text.

```powershell
foreach ($source in @(
    '#requires -RunAsAdministrator -Version 7'
    '#requires -Version 7 -RunAsAdministrator'
    '"$(1 + )"'
    '"hello $(1 + )"'
    'class A { [void] M() {clean{1}} }'
  )) {
  $errors = $null
  $ast = [System.Management.Automation.Language.Parser]::ParseInput(
    $source, [ref]$null, [ref]$errors)
  $source
  $ast.ScriptRequirements | Select-Object IsElevationRequired, RequiredPSVersion
  $errors | Select-Object ErrorId, IncompleteInput,
  @{n = 'Start'; e = { $_.Extent.StartOffset } }, @{n = 'End'; e = { $_.Extent.EndOffset } }
}
```

## 1. Elevation consumes the following parameter

With the switch first, the reference parser emits `ParameterCannotHaveArgument`
and `ScriptRequiresInvalidFormat`. It sets elevation and loses the version.
With the version first, both requirements survive and no diagnostics appear.

**We accept both orders.** A switch takes no argument. Consuming the following
parameter can silently discard a version constraint. Explicit arguments to
the switch still receive a diagnostic.

[Switch first](../tests/powershell-oracle/ast/fixtures/recovery-elevation.json)
· [Version first](../tests/powershell-oracle/ast/fixtures/elevation-reversed.json)

## 2. A string prefix changes whether input is incomplete

The two strings above lack the same operand before the closing parenthesis.
PowerShell reports `ExpectedValueExpression` in both cases. Adding `hello `
changes `IncompleteInput` from false to true. A consumer using the flag to
prompt for another line could wait for input that cannot repair the expression.

**We report false in both closed substitutions.** The missing operand remains
a syntax error. We use the local token boundary, so prepending text cannot
change the result. Unclosed substitutions can still require further input.

[Paired examples](../tests/powershell-oracle/ast/fixtures/recovery-substitution-offset.json)
· [Additional recovery diagnostics](../tests/powershell-oracle/ast/fixtures/interpolation-recovery.json)

## 3. A forbidden clean block points to line zero

The class example reports `NamedBlockNotAllowedInMethod`. PowerShell gives
the error an empty extent with line and column zero, although the named
block in the same tree spans offsets 22 through 30.

**We keep the diagnostic and highlight `clean{1}`.** Editors can use that
range to locate the invalid block.

[Class example](../tests/powershell-oracle/ast/fixtures/recovery-clean-block.json)

## 4. Casting decimal text loses precision

Run this separate, fixed conversion example with `pwsh -NoProfile`.

```powershell
foreach ($text in '1.1', '1.1000', '1.1E-2') {
  ([decimal]$text).ToString([cultureinfo]::InvariantCulture)
}
```

| Input    | PowerShell 7.7.1                 | Native   |
| -------- | -------------------------------- | -------- |
| `1.1`    | `1.1000000000000000888178419700` | `1.1`    |
| `1.1000` | `1.1000000000000000888178419700` | `1.1000` |
| `1.1E-2` | `0.0109999999999999993616217608` | `0.011`  |

The first two strings collapse to the same value as the floating-point
expression `[decimal]1.1`. Both source strings fit exactly into a decimal.
**We parse base-ten text directly**, preserving its scale and rounding once
if necessary. An existing floating-point value still converts from its
binary representation. The [native regression](../crates/pwsh-engine/tests/data.rs)
checks both paths. This example earns no execution matrix credit.

PowerShell 7.7.1 on .NET 11.0.1 also preserves the binary expansion when
calling `ToDecimal($null)` on an existing floating-point number.
`(1.1).ToDecimal($null).ToString()` returns `1.1000000000000000888178419700`.
`([single]1.1).ToDecimal($null).ToString()` returns `1.10000002384185791015625`.
[Method tests](../crates/pwsh-engine/tests/scalar_methods.rs) exercise direct
and bound calls separately from the string conversion above.

## 5. Reflected methods and buffer arguments

On Linux, PowerShell 7.7.1 advertises the `IBinaryInteger` overloads for
`WriteBigEndian`. Passing a byte array fails even when the buffer is large
enough. The direct `TryWriteBigEndian` call writes four bytes. Capturing that
method and calling it through `Invoke` loses the array-to-span conversion.

```powershell
$n = 12
$bytes = [byte[]]::new(4)
$count = 0
$n.WriteBigEndian.OverloadDefinitions
$n.WriteBigEndian($bytes)                      # MethodCountCouldNotFindBest
$n.TryWriteBigEndian($bytes, [ref]$count)      # True, count 4, bytes 0 0 0 12
$n.TryWriteBigEndian.Invoke($bytes, [ref]$count) # MethodArgumentConversionInvalidCastArgument
```

These are observed binding rules. We preserve the errors and check that
failed binding leaves both destinations untouched. The [buffer tests](../crates/pwsh-engine/tests/invocation.rs)
also exercise character buffers and short destinations.

## 6. Bound character references

On Linux, `'a'.GetPinnableReference()` reports
`System.InvalidOperationException` because the return type is `Char&`.
With `'a'.GetPinnableReference.Invoke()` the observed character varied and
could differ from the first character. We have no reliable expected value
for that result in PowerShell 7.7.1.

**We copy the first UTF-16 code unit for a bound call.** The empty string
yields its zero terminator. This keeps the result valid after the receiver
is collected. The [regression](../crates/pwsh-engine/tests/invocation.rs)
also checks a supplementary character whose first unit is a high surrogate.
Direct calls retain the reference-return diagnostic. This deliberate
difference earns no exact parity credit.

## 7. Null arguments to string equality

PowerShell chooses a different conversion when the comparison mode is
supplied. On PowerShell 7.7.1 the following calls return `False`, `True`,
`True`, `False` and `False`, respectively.

```powershell
$mode = [StringComparison]::Ordinal
$n = [System.Management.Automation.Language.NullString]::Value
''.Equals($null)
''.Equals($null, $mode)
''.Equals.Invoke($null, $mode)
''.Equals($n, $mode)
''.Equals.Invoke($n, $mode)
```

The two-argument overload takes a string. Binding ordinary `$null` to that
parameter supplies an empty string. The explicit `NullString.Value` marker
passes a CLR null string. This is a PowerShell binding distinction. The
[regression](../crates/pwsh-engine/tests/string_methods.rs) covers both call
paths and verifies that invalid comparison modes still raise a binding error.

## 8. An offset before the first calendar day wraps forward

On a UTC host, run the following in PowerShell 7.7.1.

```powershell
'0001-01-01T00:00:00+00:01'.ToDateTime($null).ToString('O')
'9999-12-31T23:59:59-00:01'.ToDateTime($null).ToString('O')
```

The first conversion returns `0001-01-01T23:59:00.0000000+00:00`.
The actual instant falls one minute before the minimum representable date.
The second conversion throws `FormatException` for exceeding the maximum.

**We reject both out-of-range dates.** Wrapping would silently move the
first instant forward by a day. Valid zoned timestamps keep the local kind
after conversion. [Date regressions](../crates/pwsh-engine/tests/scalar_methods.rs)
cover the boundary and round-trip formats.

## Maintaining the parser record

Keep the raw SDK output unchanged. Record the exact upstream and native
values by JSON pointer in [differences.json](../tests/powershell-oracle/ast/differences.json).
Offline tests check each upstream value, apply the reviewed expectation to
the test copy and compare the entire projected tree and diagnostics.
Intentional differences earn no exact source-parity credit. Use
`pwsh -NoProfile -File tests/powershell-oracle/reproduce.ps1` to check the
pinned fixtures and `cargo test -p pwsh-ast --lib expression_fixtures_match_powershell`
to check the native behavior. On a version bump, review each changed result
and update the tracker with upstream links and the decision.

## Host variation in name matching

On Linux, PowerShell 7.7.1 with ICU 72 keeps `ƛ` and `Ƛ` distinct. With
ICU 76 the same binary treats them as equal under ordinal case-insensitive
comparison. This is a Unicode data change. It can affect variables,
functions, dictionary keys and named attribute arguments.

We use the ICU 72 mappings for deterministic results across compiler and
host upgrades. [The generator](../crates/pwsh-ast/generate-ordinal.ps1)
checks the reference version and regenerates both the identifier table
and invariant lowercase table. The [identifier regression](../crates/pwsh-engine/tests/ordinal.rs)
exercises the two names together.
