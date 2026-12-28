@"
Here "" $name $(Get-Item "a $x")!
🙂 `$x ${env:HOME} $(Write-Output ""foo"" `"test`")
"@
@'
'$($x * 2)' $name
'@
