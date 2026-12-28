"Result: $($x * 2) for ${env:USER}"
'$($x * 2)'
"escaped: `$x `"`n`u{1F600} ``"
"🙂 $$ $? $^ $_ $env:PATH $using:user $x.y $x[0] ${a`}b} $foo$bar"
“smart “”$x”” and $(Get-Item "path $name")”
"before $(Write-Output `"a $x b`" | Out-String) after"
"before $(Write-Output ""a $x b"" -Verbose) after"
"nested $(Write-Output "$($x * 2)" `$foo) $()"
