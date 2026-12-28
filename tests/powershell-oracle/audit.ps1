[CmdletBinding()]
param([string] $Cargo = 'cargo', [switch] $RefreshDiagnostics)

Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
$run = [Guid]::NewGuid().ToString('N')
$target = [IO.Path]::GetFullPath("$PSScriptRoot/../../target")
$root = [IO.Directory]::CreateDirectory("$target/pwsh-oracle-$run").FullName
try {
    $env:PWSH_AUDIT_DIR = $root
    [void][IO.Directory]::CreateDirectory("$root/inputs")
    [void][IO.Directory]::CreateDirectory("$root/fixtures")
    & "$PSScriptRoot/surface.ps1"
    $diagnostics = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
    $cases = & "$PSScriptRoot/audit-inputs.ps1"
    foreach ($case in $cases) {
        $path = "$root/inputs/$($case.Name).ps1"
        [IO.File]::WriteAllText($path, $case.Source)
        $output = "$root/fixtures/$($case.Name).json"
        & "$PSScriptRoot/dump-ast.ps1" -Path $path -OutPath $output
        $fixture = [IO.File]::ReadAllText($output) | ConvertFrom-Json -AsHashtable -Depth 128
        foreach ($errorRecord in $fixture.errors) {
            [void]$diagnostics.Add("$($errorRecord.id) incomplete=$($errorRecord.incompleteInput)")
        }
    }
    $keys = [string[]]$diagnostics
    [Array]::Sort($keys, [StringComparer]::Ordinal)
    $snapshot = "$PSScriptRoot/ast/diagnostics.txt"
    $text = ($keys -join "`n") + "`n"
    if ($RefreshDiagnostics) {
        [IO.File]::WriteAllText($snapshot, $text)
    } elseif (![string]::Equals([IO.File]::ReadAllText($snapshot), $text, [StringComparison]::Ordinal)) {
        Compare-Object ([IO.File]::ReadAllLines($snapshot)) $keys -CaseSensitive | Out-Host
        throw 'Observed diagnostic IDs changed. Review audit.ps1 -RefreshDiagnostics.'
    }

    Write-Host "Checking $($cases.Count) parser inputs"
    & $Cargo nextest run --locked --run-ignored ignored-only --no-tests fail -p pwsh-ast --test oracle extended_oracle_audit
    if ($LASTEXITCODE -ne 0) { throw 'Extended oracle audit failed' }

    & "$PSScriptRoot/audit-traversal.ps1" -Root $root
    $trees = Get-ChildItem "$root/trees" -Filter *.json -File
    Write-Host "Checking $($trees.Count) PowerShell visitor and search traces"
    & $Cargo nextest run --locked --run-ignored ignored-only --no-tests fail -p pwsh-ast --lib traversal_oracle_audit
    if ($LASTEXITCODE -ne 0) { throw 'Traversal oracle audit failed' }
    if (!(Test-Json -LiteralPath "$root/report/matrix.json" -SchemaFile "$PSScriptRoot/ast/syntax-coverage.schema.json")) {
        throw 'Invalid syntax coverage report'
    }

    & $Cargo nextest run --locked --run-ignored ignored-only --no-tests fail -p pwsh-formatter --test differential
    if ($LASTEXITCODE -ne 0) { throw 'Formatter differential audit failed' }

    # Publish the validated pair together with one rename on the same filesystem.
    [void][IO.Directory]::CreateDirectory("$target/syntax-coverage")
    $report = "$target/syntax-coverage/$run"
    [IO.Directory]::Move("$root/report", $report)
    Write-Host "Syntax coverage: $report"
    if ($env:GITHUB_ENV) { "SYNTAX_COVERAGE=$report" >> $env:GITHUB_ENV }
} finally {
    [IO.Directory]::Delete($root, $true)
}
