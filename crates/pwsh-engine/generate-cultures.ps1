# Development only. Run with PowerShell 7.7.1 and DOTNET_ICU_VERSION_OVERRIDE=72.
# Native formatting reads the generated data without starting a CLR or loading ICU.
$ErrorActionPreference = 'Stop'
if ($PSVersionTable.PSVersion.ToString() -ne '7.7.1') { throw 'Expected PowerShell 7.7.1' }
$cultures = [cultureinfo]::GetCultures([Globalization.CultureTypes]::AllCultures)
$modules = [Diagnostics.Process]::GetCurrentProcess().Modules.ModuleName
if (!($modules -like 'libicuuc.so.72*')) { throw 'Expected ICU 72' }

# GetCultures lists script-qualified names (such as zh-Hans-CN). Also ask
# the runtime about their conventional short language-region spellings.
$names = [Collections.Generic.SortedSet[string]]::new([StringComparer]::Ordinal)
foreach ($culture in $cultures) {
	$name = $culture.Name.ToLowerInvariant()
	[void]$names.Add($name)
	if ($name -match '^([a-z]+)-[a-z]{4}-([a-z]{2}|[0-9]{3})$') {
		[void]$names.Add($Matches[1] + '-' + $Matches[2])
	}
}
# Intern each family separately. Locales sharing the same numeric data
# often have distinct date patterns, and the reverse is also common.
$rows = [Collections.Generic.List[string]]::new()
$ids = [Collections.Generic.Dictionary[string, int]]::new([StringComparer]::Ordinal)
$counts = @{ S = 0; F = 0; D = 0; M = 0; W = 0 }
function Add-Profile([string] $kind, [object[]] $fields) {
	if ($fields -match '[\t\n\r]') { throw "Invalid field for $name" }
	$key = $kind + "`t" + ($fields -join "`t")
	if (!$ids.ContainsKey($key)) {
		$ids.Add($key, $counts[$kind])
		$counts[$kind]++
		$rows.Add($key)
	}
	$ids[$key]
}
foreach ($name in $names) {
	$c = [cultureinfo]::GetCultureInfo($name)
	$n = $c.NumberFormat
	$d = $c.DateTimeFormat
	$fields = @(
		$n.PositiveSign, $n.NegativeSign, $n.PositiveInfinitySymbol, $n.NegativeInfinitySymbol,
		$n.NaNSymbol, $n.PercentSymbol, $n.PerMilleSymbol
		foreach ($kind in 'Number', 'Currency', 'Percent') {
			foreach ($separator in "DecimalSeparator", "GroupSeparator") {
				$symbol = $n."$kind$separator"
				if ($symbol.Length -ne 1) { throw "New separator for $name" }
				$symbol
			}
			$sizes = $n."${kind}GroupSizes"
			if ($sizes.Length -gt 2) { throw "New grouping pattern for $name" }
			$sizes -join ','
			$n."${kind}DecimalDigits"
			# Capture the actual prefix and suffix, including directional marks.
			# A single digit has no grouping and leaves exactly one placeholder.
			$format = $kind.Substring(0, 1) + '0'
			$value = if ($kind -eq 'Percent') { 0.01d } else { 1d }
			foreach ($signed in $value, (-$value)) {
				$pattern = $signed.ToString($format, $n)
				if ($pattern.Split('1').Length -ne 2) { throw "Invalid pattern $pattern" }
				$pattern.Replace('1', '#')
			}
		}
		$d.ShortDatePattern, $d.LongDatePattern, $d.ShortTimePattern, $d.LongTimePattern,
		$d.DateSeparator, $d.TimeSeparator, $d.AMDesignator, $d.PMDesignator,
		$d.MonthDayPattern, $d.YearMonthPattern
	)
	if ($fields.Count -ne 35) { throw "Missing field for $name" }
	$indices = @(
		Add-Profile S $fields[0..6]
		Add-Profile F $fields[7..12]
		Add-Profile F $fields[13..18]
		Add-Profile F $fields[19..24]
		Add-Profile D $fields[25..34]
		# Months are indexed from January and weekdays from Sunday. Only
		# Gregorian month indices are consumed by the native DateTime adapter.
		Add-Profile M $d.MonthNames[0..11]
		Add-Profile M $d.AbbreviatedMonthNames[0..11]
		Add-Profile M $d.MonthGenitiveNames[0..11]
		Add-Profile M $d.AbbreviatedMonthGenitiveNames[0..11]
		Add-Profile W $d.DayNames
		Add-Profile W $d.AbbreviatedDayNames
	)
	$rows.Add("C`t$name`t" + ($indices -join "`t"))
}
$path = Join-Path $PSScriptRoot 'src/members/scalars/format/cultures.tsv'
[IO.File]::WriteAllText($path, ($rows -join "`n") + "`n", [Text.UTF8Encoding]::new($false))
