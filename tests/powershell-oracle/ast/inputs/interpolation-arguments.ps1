Write-Output prefix$($a[0])-suffix
Write-Output $env:HOME/path pre"$foo"post' $bar' a'$ignored'c foo` bar a`$foo
Write-Output prefix$(Get-Item ""name"")x a"$b"'d'c
