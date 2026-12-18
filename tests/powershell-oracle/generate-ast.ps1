using namespace System.Management.Automation.Language

# Review the public surface independently of which nodes the examples visit.
[CmdletBinding()]
param([switch]$ShowInventory)

Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
$root = Join-Path $PSScriptRoot ast

function Format-Type([type]$Type) {
    if (!$Type.IsGenericType) { return $Type.Name }
    $arguments = foreach ($arg in $Type.GenericTypeArguments) { Format-Type $arg }
    return $Type.Name.Split([char]96)[0] + '<' + ($arguments -join ', ') + '>'
}

$classes = @{}
foreach ($class in [Ast].Assembly.GetExportedTypes()) {
    if ($class.IsSubclassOf([Ast]) -and !$class.IsAbstract) {
        $classes[$class.Name] = $class
    }
}
$inventory = [ordered]@{}
foreach ($name in [string[]]$classes.Keys | Sort-Object -Culture en-US) {
    $fields = [ordered]@{}
    foreach ($property in $classes[$name].GetProperties('Public,Instance') | Sort-Object Name -Culture en-US) {
        if ($property.Name -in 'Parent', 'Extent', 'StaticType') { continue }
        # The same constraint is exposed twice. Type is the more precise view.
        if ($name -eq 'ConvertExpressionAst' -and $property.Name -eq 'Attribute') { continue }
        # StringConstantExpressionAst hides ConstantExpressionAst.Value with a string property.
        if ($name -eq 'StringConstantExpressionAst' -and $property.Name -eq 'Value' -and
            $property.DeclaringType.Name -eq 'ConstantExpressionAst') { continue }
        $fields.Add($property.Name, (Format-Type $property.PropertyType))
    }
    $inventory.Add($name, $fields)
}

$json = ($inventory | ConvertTo-Json -Depth 5).Replace("`r`n", "`n")
if ($ShowInventory) { return $json }
& "$PSScriptRoot/surface.ps1"
if ($json -cne [IO.File]::ReadAllText("$root/inventory.json").TrimEnd()) {
    throw 'AST inventory changed. Review -ShowInventory and update the projection and Rust mapping.'
}
[void][IO.Directory]::CreateDirectory("$root/fixtures")
Get-ChildItem "$root/inputs" -Filter *.ps1 -File | ForEach-Object {
    & "$PSScriptRoot/dump-ast.ps1" -Path $_.FullName -OutPath "$root/fixtures/$($_.BaseName).json"
}
