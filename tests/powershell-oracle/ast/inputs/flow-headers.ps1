switch -r ($x) { '^a' {} }
switch -f x -re { a {} }
switch -File
 'example.txt' { default {} }
switch -w -c ($x) { a* {} }
do {} while ($false) Write-Output done
$x = do {} until ($true) Write-Output done
try {} catch [A]
, [B] {}
switch -file a -file b { default {} }
