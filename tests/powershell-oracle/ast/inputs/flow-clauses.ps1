trap [Exception] { continue }
switch -Regex ($x) {
    '^a' { return 1 }
    default { throw 'oops' }
}
if (Get-Item x) {}
elseif ($y) {}
else {}
try {}
catch [ArgumentException], [InvalidOperationException] {}
catch {}
finally {}
