:outer foreach ($i in 1..3) {
    try { if ($i -eq 2) { continue outer }; $i }
    catch [Exception] { throw }
    finally { $last = $i }
}
for (
    $i = 0;
    $i -lt 4;
    $i++
) { while ($true) { break } }
for (;;) { exit 1 }
do { $i-- } until ($i -eq 0)
do {} while ($false)
:count for ($n = 0
    $n -lt 3
    $n++) { continue count }
