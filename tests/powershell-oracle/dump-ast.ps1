using namespace System.Management.Automation.Language

# Parse text only. Never invoke the input or resolve type names.
[CmdletBinding(DefaultParameterSetName = 'Fixture')]
param(
    [Parameter(Mandatory, ParameterSetName = 'Fixture')] [string] $Path,
    [Parameter(ParameterSetName = 'Fixture')] [string] $OutPath,
    [Parameter(Mandatory, ParameterSetName = 'Probe')] [switch] $Probe
)

Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
$WarningPreference = 'Stop' # ConvertTo-Json must never truncate a tree.
$pin = [IO.File]::ReadAllText("$PSScriptRoot/fixtures/VERSION").Trim()
if (!$Probe -and $PSVersionTable.PSVersion.ToString() -ne $pin) {
    throw "AST fixtures require PowerShell $pin. See docs/oracles.md for version changes."
}
if ($Probe) {
    . "$PSScriptRoot/visitor.ps1"
    $inventory = & "$PSScriptRoot/generate-ast.ps1" -ShowInventory | ConvertFrom-Json -AsHashtable
} else {
    $inventory = Get-Content "$PSScriptRoot/ast/inventory.json" -Raw | ConvertFrom-Json -AsHashtable
}

function Get-Extent($Extent) {
    return [ordered]@{
        start = $Extent.StartOffset
        end = $Extent.EndOffset
        startLine = $Extent.StartLineNumber
        startColumn = $Extent.StartColumnNumber
        endLine = $Extent.EndLineNumber
        endColumn = $Extent.EndColumnNumber
    }
}

function Get-Fields($Object, $Names) {
    $fields = [ordered]@{}
    foreach ($name in $Names) {
        $fields[$name] = Convert-Field $Object.$name
    }
    return $fields
}

function Convert-Field($Value) {
    if ($null -eq $Value) { return $null }
    if ($Value -is [Ast]) {
        $kind = $Value.GetType().Name
        if (!$inventory.Contains($kind)) { throw "Unmapped AST kind: $kind" }
        return [ordered]@{
            kind = $kind
            extent = Get-Extent $Value.Extent
            fields = Get-Fields $Value $inventory[$kind].Keys
        }
    }
    if ($Value -is [IScriptExtent]) { return Get-Extent $Value }
    if ($Value -is [Token]) {
        return [ordered]@{
            kind = $Value.Kind.ToString()
            flags = $Value.TokenFlags.ToString()
            extent = Get-Extent $Value.Extent
            nested = if ($Value -is [StringExpandableToken]) { Convert-Field $Value.NestedTokens }
        }
    }
    if ($Value -is [ITypeName]) {
        $typeName = [ordered]@{
            name = $Value.Name
            fullName = $Value.FullName
            assemblyName = $Value.AssemblyName
            extent = Get-Extent $Value.Extent
        }
        if ($Value -is [GenericTypeName]) {
            $typeName.typeName = Convert-Field $Value.TypeName
            $typeName.arguments = Convert-Field $Value.GenericArguments
        } elseif ($Value -is [ArrayTypeName]) {
            $typeName.element = Convert-Field $Value.ElementType
            $typeName.rank = $Value.Rank
        }
        return $typeName
    }
    if ($Value -is [System.Management.Automation.VariablePath]) { return $Value.UserPath }
    if ($Value -is [ScriptRequirements]) {
        return Get-Fields $Value @('RequiredApplicationId', 'RequiredPSVersion', 'RequiredPSEditions',
            'RequiredModules', 'RequiredAssemblies', 'IsElevationRequired')
    }
    if ($Value -is [Microsoft.PowerShell.Commands.ModuleSpecification]) {
        return Get-Fields $Value @('Name', 'Guid', 'Version', 'MaximumVersion', 'RequiredVersion')
    }
    if ($Value -is [DynamicKeyword]) { return $Value.Keyword }
    if ($Value -is [string] -or $Value -is [bool]) { return $Value }
    if ($Value -is [enum] -or $Value -is [version] -or $Value -is [guid]) { return $Value.ToString() }
    if ($Value -is [System.Runtime.CompilerServices.ITuple]) {
        return Get-Fields $Value @('Item1', 'Item2')
    }
    if ($Value -is [System.Collections.IDictionary]) {
        $fields = [ordered]@{}
        foreach ($key in $Value.Keys | Sort-Object -Culture en-US) {
            $fields[$key] = Convert-Field $Value[$key]
        }
        return $fields
    }
    if ($Value -is [System.Collections.IEnumerable]) {
        # Suppress pipeline unrolling, including empty and singleton collections.
        return ,@(foreach ($item in $Value) { Convert-Field $item })
    }
    if ($Value -is [System.IFormattable]) {
        # Preserve numeric type and precision even for integers outside JSON's safe range.
        return [ordered]@{
            type = $Value.GetType().Name
            value = $Value.ToString($null, [cultureinfo]::InvariantCulture)
        }
    }
    throw "Unexpected field type: $($Value.GetType().FullName)"
}

function Get-Projection([string] $source) {
    $tokens = $errors = $null
    $tree = [Parser]::ParseInput($source, [ref]$tokens, [ref]$errors)
    $result = [ordered]@{
        source = $source
        ast = Convert-Field $tree
        tokens = Convert-Field $tokens
        errors = @(foreach ($e in $errors) {
            [ordered]@{
                id = $e.ErrorId
                extent = Get-Extent $e.Extent
                incompleteInput = $e.IncompleteInput
            }
        })
    }
    if ($Probe) {
        $result.trace = Get-Trace $tree
    }
    return $result
}

# Read-only probe for comparisons between runtimes. Fixture generation
# always checks the pin and cannot be combined with this parameter set.
if ($Probe) {
    $metadata = @{
        version = $PSVersionTable.PSVersion.ToString()
        commit = $PSVersionTable.GitCommitId
        assemblySha256 = (Get-FileHash -LiteralPath ([Parser].Assembly.Location)).Hash
        inventory = $inventory
        cases = @(& "$PSScriptRoot/audit-inputs.ps1")
    }
    [Console]::WriteLine((ConvertTo-Json -InputObject $metadata -Depth 8 -Compress))
    while ($null -ne ($line = [Console]::ReadLine())) {
        $source = ConvertFrom-Json -InputObject $line -DateKind String
        $result = Get-Projection $source
        [Console]::WriteLine((ConvertTo-Json -InputObject $result -Depth 100 -Compress))
    }
    return
}

$result = Get-Projection ([IO.File]::ReadAllText($Path))
$json = ConvertTo-Json -InputObject $result -Depth 100 -Compress
if ($OutPath) {
    [IO.File]::WriteAllText($OutPath, "$json`n")
} else {
    $json
}
