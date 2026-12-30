# Only the fixed probes below ever run. The JSON files are output data.
param([switch] $Comparison, [switch] $Refresh)
Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
$environment = & "$PSScriptRoot/require-version.ps1" -Provenance -Comparison:$Comparison
$cases = [ordered]@{
	literal     = {
		$map = @{}
		$map[[string][char]0x1c89] = 1
		$map[[string][char]0x1c8a] = 2
		$map.Count
		$map[[string][char]0x1c89]
		$map[[string][char]0x1c8a]
	}
	indexed     = {
		$a = [string][char]0x1c89
		$b = [string][char]0x1c8a
		$map = @{}
		$map[$a] = 1
		$map[1] = 1; $map[2] = 2; $map[3] = 3; $map[4] = 4
		$map[5] = 5; $map[6] = 6; $map[7] = 7; $map[8] = 8
		$map[$b] = 2
		$map.Count
		$map[$a]
		$map[$b]
		$map.Remove($b)
		$map.ContainsKey($a)
	}
	ordered     = {
		$a = [string][char]0x1c89
		$b = [string][char]0x1c8a
		$map = [ordered]@{}
		$map[$a] = 1
		$map[$b] = 2
		$map.Count
		$map[$a]
		$map[$b]
	}
	constructor = {
		$a = [string][char]0x1c89
		$b = [string][char]0x1c8a
		$map = [hashtable]::new()
		$map[$a] = 1
		$map[$b] = 2
		$map.Count
		$map[$a]
		$map[$b]
	}
	date        = {
		$culture = [cultureinfo]'en-CA'
		$culture.DateTimeFormat.ShortDatePattern
		$culture.DateTimeFormat.DateSeparator
		$date = [datetime]::new(2026, 3, 4)
		$date.ToString('d', $culture)
		$date.ToString('yyyy/MM/dd', $culture)
		$date.GetDateTimeFormats([char]'d', $culture)
	}
	alternates  = {
		$date = [datetime]::new(2026, 3, 4)
		$date.GetDateTimeFormats([char]'d', [cultureinfo]'en-NZ')
		$date.GetDateTimeFormats([char]'d', [cultureinfo]'en-IN')
	}
}
$recording = [ordered]@{ environment = $environment; cases = [ordered]@{} }
foreach ($case in $cases.GetEnumerator()) {
	$recording.cases[$case.Key] = [ordered]@{
		source = $case.Value.ToString().Trim().Replace("`r`n", "`n")
		output = @(& $case.Value)
	}
}
$json = ($recording | ConvertTo-Json -Depth 6).Replace("`r`n", "`n") + "`n"
$path = "$PSScriptRoot/icu-$env:ORACLE_PROFILE.json"
if ($Refresh) { [IO.File]::WriteAllText($path, $json) }
elseif (![string]::Equals([IO.File]::ReadAllText($path), $json, [StringComparison]::Ordinal)) { throw "Review ICU probe drift in $path" }
Write-Host "PowerShell $($environment.powershell), ICU $($environment.icu), $($cases.Count) probes"
