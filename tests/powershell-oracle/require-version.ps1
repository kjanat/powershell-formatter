# Check the loaded libraries in every process, including standalone generators.
param([switch] $Provenance, [switch] $HostOnly, [switch] $Comparison)
$ErrorActionPreference = 'Stop'
$pin = [IO.File]::ReadAllText("$PSScriptRoot/fixtures/VERSION").Trim()
$actual = $PSVersionTable.PSVersion.ToString()
if ($actual -cne $pin) {
	throw "Expected PowerShell $pin from tests/powershell-oracle/fixtures/VERSION, found $actual. Run mise install powershell."
}
if ($HostOnly) { return $pin }
if ($env:ORACLE_DOTNET -cne 'bundled' -or !$IsLinux -or !$env:ORACLE_ICU) {
	throw 'Use make runtime-oracles to load the generation environment from mise.toml.'
}
$profileName = if ($Comparison) { 'comparison' } else { 'baseline' }
if ($env:ORACLE_PROFILE -cne $profileName) { throw "Expected the $profileName generation profile" }
$config = Get-Content -LiteralPath "$PSHOME/pwsh.runtimeconfig.json" -Raw | ConvertFrom-Json
$framework = $config.runtimeOptions.includedFrameworks | Where-Object name -ceq 'Microsoft.NETCore.App'
$dotnet = [Environment]::Version.ToString()
$culture = [cultureinfo]::CurrentCulture.Name
$zone = [TimeZoneInfo]::Local.Id
$modules = [Diagnostics.Process]::GetCurrentProcess().Modules.FileName
if ($dotnet -cne $framework.version -or $modules -cnotcontains "$PSHOME/libcoreclr.so") {
	throw "Expected PowerShell's bundled .NET $($framework.version), loaded $dotnet"
}
$icu = $env:ORACLE_ICU.Split('-')[0]
foreach ($lib in 'libicudata', 'libicuuc', 'libicui18n') {
	if ($modules -cnotcontains "$env:LD_LIBRARY_PATH/$lib.so.$icu") {
		throw "Expected the pinned $lib.so.$icu in $env:LD_LIBRARY_PATH"
	}
}
if ($culture -cne $env:ORACLE_CULTURE -or [cultureinfo]::CurrentUICulture.Name -cne $culture) {
	throw "Expected culture and UI culture $env:ORACLE_CULTURE, found $culture and $([cultureinfo]::CurrentUICulture.Name)"
}
$tzdata = $env:ORACLE_TZDATA.Split('-')[0]
if ($zone -cne $env:ORACLE_ZONE -or !(Test-Path -LiteralPath "$env:TZDIR/$zone") -or
	(Get-Content -LiteralPath "$env:TZDIR/tzdata.zi" -TotalCount 1) -cne "# version $tzdata") {
	throw "Expected $env:ORACLE_ZONE with tzdata $tzdata, found $zone in $env:TZDIR"
}
if (!$Provenance) { return $pin }
[ordered]@{
	powershell    = $pin
	dotnet        = $dotnet
	runtime       = [Runtime.InteropServices.RuntimeInformation]::RuntimeIdentifier
	icu           = $icu
	icuPackage    = $env:ORACLE_ICU
	icuSha256     = $env:ORACLE_ICU_SHA256
	culture       = $culture
	timeZone      = $zone
	tzdata        = $tzdata
	tzdataPackage = $env:ORACLE_TZDATA
	tzdataSha256  = $env:ORACLE_TZDATA_SHA256
}
