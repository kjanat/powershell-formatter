# This fixed program runs in both PowerShell and the Rust engine.
[cultureinfo]::CurrentCulture.Name
[cultureinfo]::CurrentUICulture.Name
'0001-01-01T00:00:00+00:01'.ToDateTime($null).ToString('O')
'2026-01-01T00:00:00Z'.ToDateTime($null).ToString('O')
'2026-07-01T00:00:00Z'.ToDateTime($null).ToString('O')
$date = [datetime]::new(2026, 3, 4)
$date.ToString('d')
$userCulture = [cultureinfo]::CurrentCulture
$standard = [cultureinfo]::new($userCulture.Name, $false)
$userCulture.DateTimeFormat.ShortDatePattern
$standard.DateTimeFormat.ShortDatePattern
$date.ToString('d', $standard)
$date.ToString('d', $standard.DateTimeFormat)
$date.GetDateTimeFormats([char]'d', $userCulture)
$date.GetDateTimeFormats([char]'d', $standard)
$culture = [cultureinfo]'en-CA'
$culture.DateTimeFormat.ShortDatePattern
$culture.DateTimeFormat.DateSeparator
$date.ToString('d', $culture)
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
$map = [hashtable]::new()
$map[$a] = 1
$map[$b] = 2
$map.Count
$tr = [cultureinfo]'tr-TR'
$cmp = [StringComparer]::Create($tr, $true)
'i'.ToUpper($tr)
'I'.ToLower($tr)
'i'.ToUpperInvariant()
$cmp.Compare('İ', 'i')
$cmp.GetHashCode('İ').Equals($cmp.GetHashCode('i'))
$words = [hashtable]::new($cmp)
$words['İ'] = 1
$words[1] = 1; $words[2] = 2; $words[3] = 3; $words[4] = 4
$words[5] = 5; $words[6] = 6; $words[7] = 7; $words[8] = 8
$words['i'] = 2
$words.Count
$words['İ']
$words['i']
$words.ContainsKey('I')
