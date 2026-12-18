# Regenerates all oracle fixtures from inputs/ using the local pwsh.
# Run: pwsh -NoProfile -File generate.ps1
Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
$root = $PSScriptRoot
$inputs = Join-Path $root 'inputs'
$fixtures = Join-Path $root 'fixtures'
New-Item -ItemType Directory -Force -Path $fixtures | Out-Null

$pin = [IO.File]::ReadAllText("$root/fixtures/VERSION").Trim()
if ($PSVersionTable.PSVersion.ToString() -ne $pin) {
    throw "Token fixtures require PowerShell $pin. See docs/oracles.md for version changes."
}

Get-ChildItem $inputs -Filter *.ps1 | ForEach-Object {
	$out = Join-Path $fixtures ($_.BaseName + '.json')
	& (Join-Path $root 'dump-tokens.ps1') -Path $_.FullName -OutPath $out
	Write-Host "wrote $out"
}
