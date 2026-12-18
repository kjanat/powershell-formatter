# A private line-oriented worker. Inputs are JSON strings, never commands.
Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
$path = Join-Path $env:PWSH_AUDIT_DIR "reference-$PID.ps1"
while ($null -ne ($line = [Console]::ReadLine())) {
    $source = ConvertFrom-Json -InputObject $line -DateKind String
    [IO.File]::WriteAllText($path, $source)
    $tree = & "$PSScriptRoot/dump-ast.ps1" -Path $path
    $stream = & "$PSScriptRoot/dump-tokens.ps1" -Path $path -IncludeOffsets
    [Console]::WriteLine($tree)
    [Console]::WriteLine($stream)
}
