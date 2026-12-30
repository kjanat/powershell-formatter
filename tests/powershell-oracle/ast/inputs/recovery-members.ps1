param([Parameter(Mandatory,mandatory=$true)]$x)
[ordered]$x
[ordered]@{}
class A { [void] M() {begin{1}process{2}end{3}} }
enum E { A=1; B=A }
