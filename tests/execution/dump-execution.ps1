# Opt-in only. Never accept source code or a file path from the caller.
[CmdletBinding()]
param([switch] $Refresh)

Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
$WarningPreference = 'Stop'
$pin = [IO.File]::ReadAllText("$PSScriptRoot/../powershell-oracle/fixtures/VERSION").Trim()
if ($PSVersionTable.PSVersion.ToString() -cne $pin) { throw "Execution fixtures require PowerShell $pin" }
$tools = "$PSScriptRoot/../powershell-oracle"
$baseline = (Get-Content "$tools/runtime-provenance.json" -Raw | ConvertFrom-Json -AsHashtable).environment
if ($Refresh) {
	$baseline = & "$tools/require-version.ps1" -Provenance
}
Add-Type -Path "$PSScriptRoot/Worker.cs"
$provenance = [ordered]@{}
foreach ($file in 'dump-execution.ps1', 'Worker.cs', 'Publish.ps1', 'Capture.cs', 'manifest.json') {
	$provenance[$file] = [Worker]::Fingerprint("$PSScriptRoot/$file")
}
$provenance.environment = $baseline
foreach ($file in 'environment.py', 'require-version.ps1') {
	$provenance[$file] = [Worker]::Fingerprint("$tools/$file")
}
$manifest = [IO.File]::ReadAllText("$PSScriptRoot/manifest.json") | ConvertFrom-Json -AsHashtable -DateKind String
if ($manifest.culture -cne 'en-US' -or $manifest.cases -isnot [Collections.IDictionary] -or !$manifest.cases.Count) {
	throw 'Invalid execution manifest'
}
$timeout = $manifest.timeoutMs
if ($timeout -isnot [long] -or $timeout -lt 1 -or $timeout -gt 60000) { throw 'Invalid timeoutMs' }

# Only the fixed worker is passed as a command. The source and pipeline
# inputs are data from the dedicated manifest, never command-line text.
$worker = {
	$ErrorActionPreference = 'Stop'
	$WarningPreference = 'Stop'
	Set-StrictMode -Version 3
	[Console]::OutputEncoding = [Text.UTF8Encoding]::new($false)
	$culture = [cultureinfo]::GetCultureInfo($env:ORACLE_CULTURE)
	[cultureinfo]::CurrentCulture = $culture
	[cultureinfo]::CurrentUICulture = $culture
	$env:PSModulePath = "$PSHOME/Modules"
	Add-Type -Path $env:ORACLE_CAPTURE
	$example = $env:ORACLE_EXAMPLE | ConvertFrom-Json -AsHashtable -DateKind String
	$result = [Capture]::new().Run($example.source, [string[]]$example.input)
	[Console]::WriteLine((ConvertTo-Json -InputObject $result -Compress -Depth 100))
}

function Invoke-Example($Name, $Example) {
	$info = [Diagnostics.ProcessStartInfo]::new([Environment]::ProcessPath)
	foreach ($arg in '-NoLogo', '-NoProfile', '-NonInteractive', '-Command', $worker.ToString()) {
		$info.ArgumentList.Add($arg)
	}
	$info.UseShellExecute = $false
	$info.RedirectStandardOutput = $true
	$info.RedirectStandardError = $true
	$info.StandardOutputEncoding = [Text.Encoding]::UTF8
	# No inherited module search path or user configuration in the worker.
	$info.Environment.Clear()
	foreach ($key in 'SystemRoot', 'WINDIR', 'TEMP', 'TMP', 'TMPDIR') {
		$value = [Environment]::GetEnvironmentVariable($key)
		if ($value) { $info.Environment[$key] = $value }
	}
	# The opt-in baseline launcher extracts private ICU and time-zone data.
	if ($Refresh) {
		foreach ($key in 'LD_LIBRARY_PATH', 'DOTNET_ICU_VERSION_OVERRIDE', 'TZDIR', 'TZ', 'LC_ALL', 'LANG') {
			$info.Environment[$key] = [Environment]::GetEnvironmentVariable($key)
		}
	}
	$info.Environment['ORACLE_CAPTURE'] = "$PSScriptRoot/Capture.cs"
	$info.Environment['ORACLE_CULTURE'] = $manifest.culture
	$info.Environment['ORACLE_EXAMPLE'] = ConvertTo-Json -InputObject $Example -Compress
	$result = [Worker]::Run($info, $Name, $timeout, "$PSScriptRoot/Worker.cs") |
		ConvertFrom-Json -AsHashtable -DateKind String
	if ($result.records -isnot [array] -or !$result.termination.kind) { throw "$Name missing result" }
	return $result
}

$cases = [ordered]@{}
foreach ($entry in $manifest.cases.GetEnumerator()) {
	$example = $entry.Value
	if ($entry.Key -cnotmatch '^[a-z][a-z0-9-]*$' -or $example.source -isnot [string] -or !$example.source.Length -or
		$example.input -isnot [array] -or @($example.input.Where({ $_ -isnot [string] })).Count) {
		throw "Invalid execution case $($entry.Key)"
	}
	$cases[$entry.Key] = [ordered]@{
		source = $example.source
		input  = $example.input
		result = Invoke-Example $entry.Key $example
	}
}
$snapshot = [ordered]@{ version = $pin; provenance = $provenance; culture = $manifest.culture; cases = $cases }
$json = (ConvertTo-Json -InputObject $snapshot -Depth 100).Replace("`r`n", "`n") + "`n"
$path = "$PSScriptRoot/oracle.json"
if ($Refresh) {
	. "$PSScriptRoot/Publish.ps1"
	Publish-Recording $path $json
}
elseif (![string]::Equals([IO.File]::ReadAllText($path), $json, [StringComparison]::Ordinal)) {
	throw 'Execution snapshot differs. Review the manifest and pin before refreshing.'
}
Write-Host "PowerShell $pin verified $($cases.Count) execution cases"
