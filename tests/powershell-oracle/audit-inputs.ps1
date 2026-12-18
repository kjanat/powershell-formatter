# Emit parser inputs as data. Never evaluate these strings.
$examples = @(
    '😀'
    '[Foo()]'
    'begin {} end {}'
    "`u{feff}x"
    '# hi'
    "x`ry"
    "x`r`ny"
    'class C { C() {} }'
    'data -SupportedCommand ConvertFrom-StringData { ConvertFrom-StringData "x=y" }'
    'do { break } until ($false)'
    'do { break } while ($true)'
    ''
    '$x ='
    '"'
    'switch -file "x"'
    'class C { M($p) {} }'
    'function f('
    'using namespace System'
    'if'
    'dynamicparam {}'
    'class C'
    'return'
    'for'
    'data'
    'do'
    '@'
    '['
    '[['
    '&'
    'trap'
    '[foo]::'
    '"$(1'
    '@{'
    '@('
    '$('
    '`'
    '-'
    '1 +'
    '0x'
    '|'
    'while'
    '|&'
    '&&'
    'exit'
    'try {}'
    'if (1)'
    '${'
    '"'
    ''''
    "'`r`n"
    '#requires -Version 7.0'
    'function'
    "1`r`n`r`n"
    'class C { [int] M() { } }'
    '@{a=1;a=2}'
    'enum E {a;b}'
    'function test { [CmdletBinding()]param() process {} }'
    '[int[]]$x'
    '$x ??= $null'
    '1..3'
    '1 > x'
    '$x?'
    'switch'
    'switch -File'
    'foreach ($i in'
    'try { throw } catch [Exception] {}'
    '1 | % { "$_" }'
    '0xFFuy'
    '0b111'
    '[math]::Pow(2, 3)'
    '1,2 | & $x'
    '1 >foo 2>&1'
    'using namespace System.Text'
    'using'
    'foo --% x > a'
    'using namespace'
    'using module'
    'using module X'
    '"hi $(1 + 2)"'
    '1.2d,0xff,3.141592653589793'
    'class C { [Obsolete()][int] $x = 1 }'
    "#requires -Modules Test`n1"
    '@{abc = "v"}'
    'foreach -parallel -throttlelimit 2 ($x in $y) { $x }'
    'if ('
    '"😀$(1)"'
    'using module @{ ModuleName = "X"; ModuleVersion = "1" }'
)
$seeds = @(
    'if ($x) { "a $($x + 1)" } else { throw }'
    'using namespace System.Text'
    'using module @{ ModuleName = "X"; ModuleVersion = "1" }'
    'function f([int]$n) { return @(1..$n) }'
    'class C { [Obsolete()][int]$x = 1; C() {} }'
    'switch -Regex ($x) { "." { break } }'
    'foreach ($x in $(1)) { "😀" }'
    '0 | ForEach-Object { $_ }'
    'do { continue } until ($false)'
    'try { 1 } catch [Exception] { throw } finally {}'
    '"a $(1; $(2)) b"'
    'data -SupportedCommand Test { Test }'
    'param([string]$a="test")'
    '1 > x 2>&1'
    'a && b || c'
    "1`r`n`"😀`$(2)`""
)

foreach ($file in Get-ChildItem "$PSScriptRoot/inputs" -Filter *.ps1 -File) {
    [pscustomobject]@{ Name = "token-$($file.BaseName)"; Source = [IO.File]::ReadAllText($file.FullName) }
}
for ($i = 0; $i -lt $examples.Count; $i++) {
    [pscustomobject]@{ Name = "example-$i"; Source = $examples[$i] }
}
# Simulate a user typing each seed. Never split a UTF-16 surrogate pair.
for ($i = 0; $i -lt $seeds.Count; $i++) {
    $text = $seeds[$i]
    for ($end = 1; $end -le $text.Length; $end++) {
        if ([char]::IsHighSurrogate($text[$end - 1])) { continue }
        [pscustomobject]@{ Name = "prefix-$i-$end"; Source = $text.Substring(0, $end) }
    }
}
