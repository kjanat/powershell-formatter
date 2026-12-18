using namespace System.Management.Automation.Language
using namespace System.Reflection

# Compare the raw runtime surface independently of the curated JSON projection.
[CmdletBinding()]
param([switch] $Refresh)
Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
$assembly = [Ast].Assembly
$context = [NullabilityInfoContext]::new()

function Format-PropertyType([NullabilityInfo] $Info) {
    $type = $Info.Type
    $name = $type.FullName.Split([char]96)[0]
    if ($type.IsGenericType) {
        $argsText = foreach ($arg in $Info.GenericTypeArguments) { Format-PropertyType $arg }
        $name += '<' + ($argsText -join ',') + '>'
    }
    "$name/$($Info.ReadState)"
}

function Get-Role([type] $Owner, [PropertyInfo] $Property) {
    if ($Property.Name -eq 'Parent') { return 'omit-cycle' }
    if ($Property.Name -eq 'StaticType') { return 'omit-inferred' }
    if ($Property.Name -eq 'Extent') { return 'extent' }
    if ($Owner -eq [ConvertExpressionAst] -and $Property.Name -eq 'Attribute') { return 'alias-Type' }
    if ($Owner -eq [StringConstantExpressionAst] -and $Property.Name -eq 'Value' -and
        $Property.DeclaringType -eq [ConstantExpressionAst]) { return 'hidden-Value' }
    $type = $Property.PropertyType
    if ([Ast].IsAssignableFrom($type)) { return 'child' }
    if ($type.IsGenericType -and $type.FullName -match 'Language\.\w*Ast,') { return 'children' }
    return 'metadata'
}

$lines = foreach ($type in $assembly.GetExportedTypes()) {
    if ($type.IsSubclassOf([Ast]) -and !$type.IsAbstract) {
        foreach ($prop in $type.GetProperties('Public,Instance')) {
            $role = Get-Role $type $prop
            $shape = Format-PropertyType $context.Create($prop)
            "field $($type.Name).$($prop.Name) $role $shape declared-by=$($prop.DeclaringType.Name)"
        }
    }
    if ($type.IsEnum -and $type.Namespace -eq [Ast].Namespace) {
        $flags = $type.IsDefined([FlagsAttribute], $false)
        "enum $($type.Name) $($type.GetEnumUnderlyingType().Name) flags=$flags"
        foreach ($field in $type.GetFields('Public,Static')) {
            "value $($type.Name).$($field.Name) $($field.GetRawConstantValue())"
        }
    }
}
# Resource keys include helpers and messages. Actual ErrorId values are
# recorded separately by dump-ast.ps1 and may differ from resource keys.
$resources = $assembly.GetType('ParserStrings', $true)
foreach ($prop in $resources.GetProperties('Static,Public,NonPublic')) {
    if ($prop.PropertyType -eq [string]) { $lines += "resource $($prop.Name)" }
}
[Array]::Sort($lines, [StringComparer]::Ordinal)
$path = "$PSScriptRoot/ast/surface.txt"
$text = ($lines -join "`n") + "`n"
if ($Refresh) {
    [IO.File]::WriteAllText($path, $text)
} elseif (![string]::Equals([IO.File]::ReadAllText($path), $text, [StringComparison]::Ordinal)) {
    Compare-Object ([IO.File]::ReadAllLines($path)) $lines -CaseSensitive | Out-Host
    throw 'PowerShell surface changed. Review surface.ps1 -Refresh and the Rust mapping.'
}
