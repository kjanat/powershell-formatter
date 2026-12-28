& $cmd -Verbose:$false @params 2>&1 >> out.txt
. ./test.ps1 -Names:alpha,beta -Flag -Value 1,2
& ($name) $arr[0] $o.Method(2) -p: $x.Length
foo | bar = 1
echo -1 +2 2+2 -eq 5
foo --help -- -Name
native --% -n "%USER%|xyz" $ignored ; 2>&1 | Out-String
cmd -- -- -p:$false
cmd --%x hello
cmd > --% x y $z
cmd -p:--% x y $z
cmd --%|next
cmd --% hello "a && b" && next
& @x a
cmd $x::Method()
& -- -x
& --% -Foo $bar
