# Development only. Run with PowerShell 7.7.1 and DOTNET_ICU_VERSION_OVERRIDE=72.
# Native formatting reads the generated data without starting a CLR or loading ICU.
$ErrorActionPreference = 'Stop'
# DisplayName is localized according to the host's UI language.
[cultureinfo]::CurrentUICulture = [cultureinfo]::GetCultureInfo('en-US')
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
$counts = @{ S = 0; F = 0; D = 0; M = 0; W = 0; Y = 0; L = 0 }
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
# Store each calendar's exact sequence of year layouts. In particular,
# neither Persian nor UmAlQura leap years follow the Gregorian cycle.
$calendars = [Collections.Generic.HashSet[string]]::new()
function Add-Calendar($calendar) {
	$kind = $calendar.GetType().Name
	if (!$calendars.Add($kind)) { return }
	$first = $calendar.GetYear($calendar.MinSupportedDateTime)
	$last = $calendar.GetYear($calendar.MaxSupportedDateTime)
	# A constructor without an explicit era uses CurrentEra. The Japanese
	# calendar's minimum is in an earlier era. Hebrew starts partway
	# through its first supported year, so compute the full year origin.
	$minDate = $calendar.MinSupportedDateTime
	if ($calendar.Eras.Length -gt 1) {
		$minDate = $calendar.ToDateTime($first, 1, 1, 0, 0, 0, 0)
	}
	$minimum = $minDate.Ticks / [TimeSpan]::TicksPerDay
	$start = $minimum + 1 - $calendar.GetDayOfMonth($minDate)
	for ($m = 1; $m -lt $calendar.GetMonth($minDate); $m++) {
		$start -= $calendar.GetDaysInMonth($first, $m)
	}
	$layouts = [Text.StringBuilder]::new()
	for ($year = $first; $year -le $last; $year++) {
		$months = if ($year -eq $last) { $calendar.GetMonth($calendar.MaxSupportedDateTime) } else { $calendar.GetMonthsInYear($year) }
		$lengths = [int[]]::new([Math]::Max(12, $months))
		for ($month = 1; $month -le $months; $month++) {
			$lengths[$month - 1] = if ($year -eq $last -and $month -eq $months) {
				$calendar.GetDayOfMonth($calendar.MaxSupportedDateTime)
			}
			else {
				$calendar.GetDaysInMonth($year, $month)
			}
		}
		$index = Add-Profile Y $lengths
		if ($index -gt 255) { throw 'Too many calendar layouts' }
		[void]$layouts.Append($index.ToString('x2'))
	}
	$sequence = Add-Profile L @($layouts.ToString())
	$rows.Add("K`t$kind`t$first`t$start`t$sequence`t$minimum")
}
function Add-DateProfiles($d) {
	Add-Calendar $d.Calendar
	Add-Profile D @(
		$d.ShortDatePattern, $d.LongDatePattern, $d.ShortTimePattern, $d.LongTimePattern,
		$d.DateSeparator, $d.TimeSeparator, $d.AMDesignator, $d.PMDesignator,
		$d.MonthDayPattern, $d.YearMonthPattern,
		$d.Calendar.GetType().Name, $d.Calendar.TwoDigitYearMax, $d.GetEraName(1)
	)
	Add-Profile M $d.MonthNames[0..11]
	Add-Profile M $d.AbbreviatedMonthNames[0..11]
	Add-Profile M $d.MonthGenitiveNames[0..11]
	Add-Profile M $d.AbbreviatedMonthGenitiveNames[0..11]
	Add-Profile W $d.DayNames
	Add-Profile W $d.AbbreviatedDayNames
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
	)
	if ($fields.Count -ne 25) { throw "Missing field for $name" }
	$indices = @(
		Add-Profile S $fields[0..6]
		Add-Profile F $fields[7..12]
		Add-Profile F $fields[13..18]
		Add-Profile F $fields[19..24]
		Add-DateProfiles $d
	)
	# Universal full dates use the provider's Gregorian calendar.
	if ($d.Calendar -isnot [Globalization.GregorianCalendar]) {
		$gregorian = $d.Clone()
		$gregorian.Calendar = [Globalization.GregorianCalendar]::new()
		$alternate = $indices[0..3] + @(Add-DateProfiles $gregorian)
		$rows.Add("G`t$name`t" + ($alternate -join "`t"))
	}
	$rows.Add("C`t$name`t" + ($indices -join "`t"))
}
# DateTime constructors can take a nondefault calendar explicitly.
foreach ($name in $names) {
	foreach ($calendar in [cultureinfo]::GetCultureInfo($name).OptionalCalendars) {
		Add-Calendar $calendar
	}
}
$path = Join-Path $PSScriptRoot 'src/members/scalars/format/cultures.tsv'
[IO.File]::WriteAllText($path, ($rows -join "`n") + "`n", [Text.UTF8Encoding]::new($false))

# CultureInfo properties and alternative date patterns are not needed by
# ordinary numeric formatting. Keep this table independently lazy.
$metadata = [Collections.Generic.List[string]]::new()
foreach ($name in $names) {
	$culture = [cultureinfo]::GetCultureInfo($name)
	$d = $culture.DateTimeFormat
	$fields = @(
		$name, $culture.Name, $culture.DisplayName, $culture.EnglishName, $culture.NativeName,
		$culture.IetfLanguageTag, $culture.TwoLetterISOLanguageName, $culture.ThreeLetterISOLanguageName,
		$culture.ThreeLetterWindowsLanguageName, $culture.LCID, $culture.KeyboardLayoutId,
		[int]$culture.CultureTypes, $culture.Parent.Name, $culture.GetConsoleFallbackUICulture().Name,
		$culture.Calendar.GetType().Name, (($culture.OptionalCalendars | ForEach-Object { $_.GetType().Name }) -join '|')
		foreach ($kind in 'd', 'D', 't', 'T', 'm', 'y') {
			$patterns = $d.GetAllDateTimePatterns([char]$kind)
			if ($patterns -match '\|') { throw "Invalid date pattern for $name" }
			$patterns -join '|'
		}
	)
	if ($fields.Count -ne 22 -or $fields -match '[\t\n\r]') { throw "Invalid metadata for $name" }
	$metadata.Add($fields -join "`t")
}
$path = Join-Path $PSScriptRoot 'src/members/calendar/cultures.tsv'
[IO.File]::WriteAllText($path, ($metadata -join "`n") + "`n", [Text.UTF8Encoding]::new($false))

# ICU also recognizes regions in custom culture names absent from GetCultures.
# Use an unregistered language so the text in parentheses is just the region.
$regions = [Collections.Generic.List[string]]::new()
foreach ($number in 0..999) {
	$code = $number.ToString('D3', [cultureinfo]::InvariantCulture)
	$label = [cultureinfo]::GetCultureInfo("zz-$code").EnglishName
	if ($label -match '^zz \((.*)\)$' -and $Matches[1] -cne $code) {
		$regions.Add("$code`t$($Matches[1])")
	}
}
foreach ($a in 65..90) {
	foreach ($b in 65..90) {
		$code = [string][char]$a + [char]$b
		$label = [cultureinfo]::GetCultureInfo("zz-$code").EnglishName
		if ($label -match '^zz \((.*)\)$' -and $Matches[1] -cne $code) {
			$regions.Add("$code`t$($Matches[1])")
		}
	}
}
$path = Join-Path $PSScriptRoot 'src/members/calendar/regions.tsv'
[IO.File]::WriteAllText($path, ($regions -join "`n") + "`n", [Text.UTF8Encoding]::new($false))

# Localized script labels for custom regional cultures. Include ISO 15924
# special codes and script codes implicit in common language names.
$scripts = [Collections.Generic.SortedSet[string]]::new([StringComparer]::Ordinal)
foreach ($code in 'Zzzz', 'Zyyy', 'Zinh', 'Jpan', 'Kore', 'Grek', 'Hebr', 'Thai', 'Hani', 'Armn', 'Geor', 'Ethi', 'Tibt', 'Hang') {
	[void]$scripts.Add($code)
}
foreach ($culture in $cultures) {
	if ($culture.Name -cmatch '^[a-z]+-([A-Z][a-z]{3})(?:-|$)') {
		[void]$scripts.Add($Matches[1])
	}
}
$labels = foreach ($code in $scripts) {
	$label = [cultureinfo]::GetCultureInfo("zz-$code").EnglishName
	if ($label -match '^zz \((.*)\)$') {
		"$code`t$($Matches[1])"
	}
}
$path = Join-Path $PSScriptRoot 'src/members/calendar/scripts.tsv'
[IO.File]::WriteAllText($path, ($labels -join "`n") + "`n", [Text.UTF8Encoding]::new($false))
