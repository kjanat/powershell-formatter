[CmdletBinding()]
param([string] $Cargo = 'cargo')

Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
$root = [IO.Directory]::CreateTempSubdirectory('pwsh-oracle-').FullName
try {
    $env:PWSH_AUDIT_DIR = $root
    [void][IO.Directory]::CreateDirectory("$root/inputs")
    [void][IO.Directory]::CreateDirectory("$root/fixtures")
    $cases = & "$PSScriptRoot/audit-inputs.ps1"
    foreach ($case in $cases) {
        $path = "$root/inputs/$($case.Name).ps1"
        [IO.File]::WriteAllText($path, $case.Source)
        & "$PSScriptRoot/dump-ast.ps1" -Path $path -OutPath "$root/fixtures/$($case.Name).json"
    }

    Write-Host "Checking $($cases.Count) parser inputs"
    & $Cargo nextest run --locked --run-ignored ignored-only --no-tests fail -p pwsh-ast --test oracle extended_oracle_audit
    if ($LASTEXITCODE -ne 0) { throw 'Extended oracle audit failed' }

    & "$PSScriptRoot/audit-traversal.ps1" -Root $root
    $trees = Get-ChildItem "$root/trees" -Filter *.json -File
    Write-Host "Checking $($trees.Count) PowerShell visitor and search traces"
    & $Cargo nextest run --locked --run-ignored ignored-only --no-tests fail -p pwsh-ast --lib traversal_oracle_audit
    if ($LASTEXITCODE -ne 0) { throw 'Traversal oracle audit failed' }
} finally {
    [IO.Directory]::Delete($root, $true)
}
