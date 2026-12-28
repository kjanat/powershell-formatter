param([Parameter(Mandatory)]$x)
trap { continue }
foreach ($i in 1..2) {
    try { while ($x) { break } }
    catch { throw }
}
switch ($x) { default { [int]$x ? [string] : [int] } }
$x = 1 +
