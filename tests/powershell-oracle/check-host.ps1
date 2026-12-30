# Probe the host's own globalization and zone rules without refreshing data.
Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
$pin = & "$PSScriptRoot/require-version.ps1" -HostOnly
$original = $env:TZ
try {
	if (!$IsWindows) { $env:TZ = 'Europe/Brussels' }
	[TimeZoneInfo]::ClearCachedData()
	$zone = [TimeZoneInfo]::Local
	$expectedZone = if ($IsWindows) { 'Romance Standard Time' } else { 'Europe/Brussels' }
	if ($zone.Id -cne $expectedZone) { throw "Expected $expectedZone; found $($zone.Id)" }

	# Windows uses its standard offset before the first applicable rule.
	# Unix tzdb versions can differ in their reconstructed local mean time.
	$offset = $zone.GetUtcOffset([datetime]::MinValue)
	if ($offset.TotalMinutes -le 0 -or ($IsWindows -and $offset.TotalMinutes -ne 60)) {
		throw "Unexpected year-one Brussels offset $offset"
	}
	$wall = [datetime]::MinValue.Add($offset).AddMinutes(-1)
	$expected = $wall.ToString('O') + '+' + $offset.ToString('hh\:mm')
	$actual = '0001-01-01T00:00:00+00:01'.ToDateTime($null).ToString('O')
	if ($actual -cne $expected) { throw "Expected $expected, got $actual" }
	try {
		[void]'9999-12-31T23:59:59-00:01'.ToDateTime($null)
		throw 'Accepted a conversion beyond the upper calendar bound'
	}
	catch {
		if ($_.Exception.GetBaseException() -isnot [FormatException]) { throw }
	}
	$tr = [cultureinfo]::GetCultureInfo('tr-TR')
	if ('i'.ToUpper($tr) -cne 'İ' -or 'i'.ToUpperInvariant() -cne 'I') {
		throw 'Host culture and invariant casing differ from the expected Turkish I mappings'
	}
	# Report changes in Unicode data and regional defaults independently of the baseline.
	$keys = @{}
	$keys[[string][char]0x1c89] = 1
	$keys[[string][char]0x1c8a] = 2
	$date = [datetime]::new(2026, 3, 4).ToString('d', [cultureinfo]'en-CA')
	$result = "$([Runtime.InteropServices.RuntimeInformation]::RuntimeIdentifier) PowerShell $pin .NET $([Environment]::Version) $($zone.Id) $actual / upper bound FormatException / en-CA $date / U+1C89 and U+1C8A keys $($keys.Count)"
	Write-Host $result
	if ($env:GITHUB_STEP_SUMMARY) { Add-Content -LiteralPath $env:GITHUB_STEP_SUMMARY -Value $result }
}
finally {
	$env:TZ = $original
	[TimeZoneInfo]::ClearCachedData()
}
