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
    & $Cargo nextest run --locked --run-ignored ignored-only --no-tests fail -p pwsh-parser --test ast_oracle extended_oracle_audit
    if ($LASTEXITCODE -ne 0) { throw 'Extended oracle audit failed' }
} finally {
    [IO.Directory]::Delete($root, $true)
}
