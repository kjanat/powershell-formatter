$x = Get-Process
    | Where-Object CPU
    | Sort-Object CPU
$y += Get-Item |
    # right stage
    Select-Object Name
1..5 | ForEach-Object { $_ * 2 }
'😀'
# continue
| foreach { $_ }
a && b | c || d &
a & b
$x = 1 && Get-X || Get-Y
$a = $b ??= if ($c) { Get-Item } else { 3 }
$y = cmd
# fallback
    || retry
