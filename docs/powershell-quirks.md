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

### Nested quote escapes shift the error location

Try the same parser probe with the following single-quoted input.

```powershell
$source = '"$( "$( ``"x``"; 1 + )")"'
$source.IndexOf('+') + 1
```

The position immediately after the plus sign is 20. PowerShell 7.7.1
reports `ExpectedValueExpression` at 18 and sets `IncompleteInput` to true.
The nested expression's end also moves from 22 to 20. The two missing
positions correspond to backticks removed during the outer scan. Rust maps
the inner spans back to the original source and reports the missing operand
at 20 with `IncompleteInput` false. This is an observed discrepancy.

[Raw SDK result](../tests/powershell-oracle/ast/fixtures/recovery-escaped-offset.json)
· [Reviewed location differences](../tests/powershell-oracle/ast/differences.json)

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

Grouped text in arithmetic can take the same detour. PowerShell evaluates
`1d + '1,4.5e-2'` as `1.1449999999999999900079927784`. The native
[operator test](../crates/pwsh-engine/tests/compiled.rs) keeps the exact
base-ten result `1.145`.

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

## 8. The first calendar day depends on the local offset

On a UTC host, run the following in PowerShell 7.7.1.

```powershell
'0001-01-01T00:00:00+00:01'.ToDateTime($null).ToString('O')
'9999-12-31T23:59:59-00:01'.ToDateTime($null).ToString('O')
```

The first instant is one minute before midnight at the beginning of year 1
in UTC. The **local** result depends on the historical offset in effect for
that year. These are the observed first results on three PowerShell hosts.

| Host                  | Local offset at year 1 | PowerShell result                   |
| --------------------- | ---------------------- | ----------------------------------- |
| UTC                   | +00:00                 | `0001-01-01T23:59:00.0000000+00:00` |
| Reported Windows host | +01:00                 | `0001-01-01T00:59:00.0000000+01:00` |
| Reported Linux host   | +00:18                 | `0001-01-01T00:17:00.0000000+00:18` |

The Windows and Linux results both represent the original instant. The UTC
result silently advances it by a day. The second conversion throws
`FormatException` on all three hosts.

**We check the range after applying the local offset.** A UTC
session rejects both examples with `FormatException`. A host can supply
[time-zone rules](../crates/pwsh-runtime/README.md) to reproduce either
valid result. The offset depends on the configured zone and its historical
data, so an operating system name alone cannot determine it.
[Date regressions](../crates/pwsh-engine/tests/calendar.rs) cover all
three offsets and a repeated hour at the end of daylight saving time.

## 9. Assigning a boxed dictionary entry through a reference

PowerShell 7.7.1 prints `1` and then `9` when this runs in a fresh session
with `pwsh -NoProfile -File`. The two assignments differ only in scope.

```powershell
$x = 0
$e = ([ordered]@{A = 1 }).Keys.SyncRoot.Item(0)
$r = [ref]$x
$r.Value = $e
$e.set_Value(9)
$x.Value
function Test-Local {
  $x = 0
  $e = ([ordered]@{A = 1 }).Keys.SyncRoot.Item(0)
  $r = [ref]$x
  $r.Value = $e
  $e.set_Value(9)
  $x.Value
}
Test-Local
```

The session variable receives a copy. The function slot retains the box,
even before the function returns. Calling `$r.set_Value($e)` gives the same
results. This is observable aliasing behavior. We match it for both call
forms and keep the distinction when a reference escapes the function.
[Regression tests](../crates/pwsh-engine/tests/collection_methods.rs)
cover both forms and an escaped local.

## Jagged array depth

**Intentional divergence.** Rust accepts `[int` followed by 201 `[]` suffixes
and a closing `]`. PowerShell 7.7.1 reports `ScriptTooComplicated` over the
entire expression. A host that needs a depth budget can set
[`ParseLimits::type_depth`](../crates/pwsh-runtime/README.md#parsing-and-binding).
It counts the leaf and each wrapper along a path. The default has no cap.

[PowerShell's semantic check](https://github.com/PowerShell/PowerShell/blob/v7.7.1/src/System.Management.Automation/engine/parser/SemanticChecks.cs#L345-L369)
walks the outer array layers of type expressions and constraints. A terminal
generic counts as one more layer. The check stops before its arguments.
For example, 200 suffixes pass on `int` and fail on `List[int]`.

Run this probe in a profile-free session. It parses text, constructs CLR
types directly and allocates one outer slot at each boundary.

```powershell
$type = [int]
foreach ($n in 1..256) {
  $type = $type.MakeArrayType()
  if ($n -notin 200, 201, 256) { continue }
  $source = '[int' + ('[]' * $n) + ']'
  $errors = $null
  $null = [System.Management.Automation.Language.Parser]::ParseInput(
    $source, [ref]$null, [ref]$errors)
  $array = [array]::CreateInstance($type.GetElementType(), 1)
  [pscustomobject]@{
    Layers      = $n
    Diagnostics = ($errors | ForEach-Object ErrorId) -join ', '
    ExactType   = $array.GetType() -eq $type
    Rank        = $array.Rank
  }
}
```

On .NET 11.0.1 all three allocations have the requested type and rank one.
Only the 201- and 256-layer scripts produce a diagnostic. The CLR restricts
**each individual array** to 32 dimensions. Rust reports
`ArrayHasTooManyDimensions` for rank 33 and keeps the surrounding type.

A related recovery difference concerns an unfinished suffix such as
`[int[,`. Both parsers recover `int[,]` and report a missing bracket at
offset 6. The SDK ends the recovered type at 7, one position past the
source. Rust ends it at 6 so that slicing by its extent remains valid.

[Raw SDK depth result](../tests/powershell-oracle/ast/fixtures/jagged-depth.json)
· [Rank recovery](../tests/powershell-oracle/ast/fixtures/recovery-array-rank.json)
· [Native boundary tests](../crates/pwsh-ast/tests/type_paths.rs)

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

The difference can overwrite a value. With the same Linux PowerShell 7.7.1
binary and .NET 11.0.1, changing only the loaded ICU build gave the following
results.

```powershell
$map = @{}
$map[[string][char]0x1c89] = 1
$map[[string][char]0x1c8a] = 2
$map.Count
[datetime]::new(2026, 3, 4).ToString('d', [cultureinfo]'en-CA')
```

| ICU  | Key count | Canadian English short date |
| ---- | --------- | --------------------------- |
| 72.1 | 2         | `3/4/2026`                  |
| 76.1 | 1         | `2026-03-04`                |

The second assignment overwrites the first value on ICU 76.1. The
parameterless `[hashtable]::new()` keeps both keys on both builds. The
[ICU tests](../crates/pwsh-engine/tests/icu.rs) also check promotion from
linear lookup to an index, reads through both spellings and deletion.

Standalone parsing keeps the [pinned mappings](oracles.md#reproducing-runtime-data).
The Linux execution engine passes its loaded ICU mapping into the parser so
that duplicate-name checks agree with evaluation. The [identifier regression](../crates/pwsh-engine/tests/ordinal.rs)
exercises variable, function and dictionary lookup together.

## Linux locale modifiers at startup

With `LANG=de_DE.UTF-8@collation=phonebook` and both `LC_ALL` and
`LC_MESSAGES` unset, the Linux x64 shell aborted before executing the
command. The bundled .NET 11.0.1 runtime reported recursive resource
lookup for `Argument_CultureNotSupported` during culture initialization.
This is an observed startup failure. Its upstream cause is unconfirmed.

The Rust session keeps the base culture `de-DE` for an unrecognized
key-value modifier. Simple POSIX variants such as `sr_RS@latin` retain
their variant as `sr-RS-LATIN`. The [locale tests](../crates/pwsh-engine/tests/icu.rs)
exercise both paths in separate processes.

## Historical offsets across the date line

With `TZ=Pacific/Kiritimati`, PowerShell on Linux converts January 2 at
midnight UTC in year 1 to `0001-01-02T13:31:00.0000000+13:31`. In 1905
it uses `-10:40`. The earlier zone record has an offset of −10:29:20.
The difference from today's +14:00 includes both a day and seconds.
When .NET projects a sub-minute difference to hours and minutes it drops
the whole day too. Whole-minute differences retain the day. The Rust
host follows this conversion for compatibility with local dates.

## Unsigned negation can lose precision

The [operator-types case](../tests/execution/manifest.json) exercises the result
type as well as the value. Run this example with `pwsh -NoProfile`.

```powershell
$u = 9007199254740993ul
(-$u).GetType().FullName
(-$u).ToString('R')
$exact = - ([decimal]$u)
$exact
```

PowerShell returns `System.Double` and `-9007199254740992`. Negating a
nonzero unsigned integer underflows its original type, just as subtracting
it from zero does. The promoted double cannot represent every integer above
2⁵³. Negating unsigned zero keeps its unsigned type.

**We treat the silent change in magnitude as a correctness bug.** This is
our assessment, pending upstream confirmation. The engine keeps `Double`
when it can represent the integer result exactly. Otherwise it promotes to
`Decimal`, yielding `-9007199254740993` here. PowerShell gives the same
exact value with the explicit cast above. If neither type can represent an
integer result exactly, the engine reports overflow.

The [reviewed difference](../tests/execution/differences.json) pins both
values. The [matrix](../tests/execution/matrix.json) counts the discrepancy
as partial compatibility.

## Array method signatures containing function pointers

PowerShell 7.7.1 can construct this array and reflect the full CLR type
of its `Get` method. Reading the PowerShell overload display returns
`$null`. Calling the getter explicitly reports `ExtendedTypeSystemException`
with a null reference message. Indexing the missing display gives `NullArray`.

```powershell
$list = ([ordered]@{}).Keys.SyncRoot
$p = [int].MakeFunctionPointerType(@([string]), $true).MakeArrayType()
$d = [Action[int]].GetGenericTypeDefinition().MakeGenericType($p)
$a = $list.ToArray($d)
$a.Get.GetType().FullName
$a.Get.OverloadDefinitions -eq $null
$a.Get.get_OverloadDefinitions()
$a.Set.OverloadDefinitions[0]
```

The null reference message looks like an upstream display bug. We preserve
the CLR signature, property result and error IDs. Our explicit getter and
`ToString()` diagnostics identify the function pointer array that PowerShell
cannot spell in its overload display. The [regression](../crates/pwsh-engine/tests/closed_array_methods.rs)
also checks that `Address` retains its assembly-qualified signature.
