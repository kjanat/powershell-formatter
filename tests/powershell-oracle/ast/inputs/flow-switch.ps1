switch -File 'example.txt' { default {} }
:loop switch -Wildcard -CaseSensitive ($x) { a* { break loop } }
switch -Exact ($y) { 42 {} }
