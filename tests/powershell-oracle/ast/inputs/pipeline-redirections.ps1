1 3>> $log.Path 2>&1 > out.txt | Out-Null
echo 6> info 5> debug 4> verbose *> $null
foo 2>&1 | bar >> 'log.txt' -Quiet
$ok = 3 > $file
cmd *>&1
2>&1
2>log
