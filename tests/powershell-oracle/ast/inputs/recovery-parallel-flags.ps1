foreach -Parallel ($x in 1..3) { $x }
:outer foreach -p -ThrottleLimit 5 ($x in 1..3) { $x }
foreach -ThrottleLimit $limit ($x in 1..3) { $x }
foreach -Other ($x in 1..3) { $x }
switch -Parallel (1) { 1 {1} }
