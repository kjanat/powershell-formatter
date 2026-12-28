function global:Scale {
    [CmdletBinding()]
    [OutputType([int])]
    param([Parameter(ValueFromPipeline)][int]$N, [int]$By = 2)
    dynamicparam {}
    begin {}
    process { $N * $By }
    end {}
    clean { $By = 0 }
}
filter Double([int]$x) { $x * 2 }
function Outer { function Inner {}; & { param([ValidateRange(1, 5)][int]$n) $n } }
