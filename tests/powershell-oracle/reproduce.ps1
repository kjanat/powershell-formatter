# The worker runs in a fresh pwsh with its own culture and output directory.
[CmdletBinding()]
param([string] $Culture)

Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
if ($Culture) {
    [cultureinfo]::CurrentCulture = $Culture
    [cultureinfo]::CurrentUICulture = $Culture
    & "$PSScriptRoot/generate-ast.ps1"
    & "$PSScriptRoot/generate.ps1"
    return
}

function Assert-Fixtures([string] $Expected, [string] $Actual) {
    $left = @(Get-ChildItem $Expected -File -Force | ForEach-Object Name)
    $right = @(Get-ChildItem $Actual -File -Force | ForEach-Object Name)
    $diff = Compare-Object $left $right -CaseSensitive
    if ($diff) { throw "Fixture set changed in $Actual : $($diff.InputObject)" }
    foreach ($name in $left) {
        $a = Get-FileHash -LiteralPath (Join-Path $Expected $name)
        $b = Get-FileHash -LiteralPath (Join-Path $Actual $name)
        if ($a.Hash -ne $b.Hash) { throw "Byte mismatch in $Actual/$name" }
    }
}

$root = [IO.Directory]::CreateTempSubdirectory('oracle-replay-').FullName
try {
    foreach ($locale in 'en-US', 'tr-TR') {
        $dir = "$root/$locale"
        [void][IO.Directory]::CreateDirectory("$dir/ast")
        [void][IO.Directory]::CreateDirectory("$dir/fixtures")
        Copy-Item "$PSScriptRoot/*.ps1" $dir
        Copy-Item "$PSScriptRoot/fixtures/VERSION" "$dir/fixtures"
        Copy-Item "$PSScriptRoot/inputs" $dir -Recurse
        Copy-Item "$PSScriptRoot/ast/inputs" "$dir/ast" -Recurse
        Copy-Item "$PSScriptRoot/ast/inventory.json", "$PSScriptRoot/ast/surface.txt" "$dir/ast"
        & pwsh -NoProfile -File "$dir/reproduce.ps1" -Culture $locale
        if ($LASTEXITCODE) { throw "Regeneration failed under $locale" }
        foreach ($path in 'fixtures', 'ast/fixtures') {
            Assert-Fixtures "$PSScriptRoot/$path" "$dir/$path"
        }
    }
} finally {
    [IO.Directory]::Delete($root, $true)
}
