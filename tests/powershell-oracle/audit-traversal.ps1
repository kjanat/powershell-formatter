using namespace System.Management.Automation.Language
using namespace System.Collections.Generic

# Record object identity, not just kinds. Siblings can share both kind and extent.
[CmdletBinding()]
param([Parameter(Mandatory)] [string] $Root)

Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
Add-Type -TypeDefinition @'
using System.Collections.Generic;
using System.Management.Automation.Language;

public sealed class OracleVisitor : AstVisitor2 {
    public readonly List<Ast> Nodes = new List<Ast>();
    public override AstVisitAction DefaultVisit(Ast ast) {
        Nodes.Add(ast);
        return AstVisitAction.Continue;
    }
}
'@

function Get-ChildRole([Ast] $Node) {
    $parent = $Node.Parent
    if ($null -eq $parent) { return $null }
    # The method wrapper is private. ConvertExpression exposes the same child twice.
    if ($parent -is [FunctionMemberAst] -and $Node -is [FunctionDefinitionAst]) { return 'Definition' }
    if ($parent -is [ConvertExpressionAst] -and $Node -is [TypeConstraintAst]) { return 'TypeConstraint' }

    foreach ($property in $parent.GetType().GetProperties('Public,Instance')) {
        if ($property.Name -in 'Parent', 'StaticType', 'Extent') { continue }
        if ($property.PropertyType.Name -notmatch 'Ast$|Collection|Dictionary') { continue }
        $value = $property.GetValue($parent)
        if ($value -is [Collections.IDictionary]) { $value = $value.Values }
        foreach ($item in $value) {
            if ([object]::ReferenceEquals($Node, $item)) { return $property.Name }
            if ($item -is [Runtime.CompilerServices.ITuple] -and
                ($Node -eq $item.Item1 -or $Node -eq $item.Item2)) { return $property.Name }
        }
    }
    throw "No role for $($Node.GetType().Name) on $($parent.GetType().Name)"
}

function Write-SourceTree([string] $Name, [string] $Source) {
    $errors = $null
    $tree = [Parser]::ParseInput($Source, [ref]$null, [ref]$errors)
    $origin = if ($errors.Count) { 'malformed' } else { 'valid' }
    Write-Tree $Name $tree $origin
}

function Write-Tree([string] $Name, [Ast] $Tree, [string] $Origin) {
    $visitor = [OracleVisitor]::new()
    $Tree.Visit($visitor)
    $ids = [Dictionary[Ast,int]]::new()
    foreach ($node in $visitor.Nodes) { $ids.Add($node, $ids.Count) }
    $rows = @(foreach ($node in $visitor.Nodes) {
        @{
            kind = $node.GetType().Name
            parent = if ($null -ne $node.Parent) { $ids[$node.Parent] }
            role = Get-ChildRole $node
            # Keep structural edges even when the visitor omits their subtrees.
            omitted = @(
                if ($node -is [DataStatementAst]) {
                    foreach ($command in $node.CommandsAllowed) {
                        if (!$ids.ContainsKey($command)) { 'CommandsAllowed' }
                    }
                }
                if ($node -is [ForEachStatementAst] -and $null -ne $node.ThrottleLimit -and
                    !$ids.ContainsKey($node.ThrottleLimit)) { 'ThrottleLimit' }
            )
        }
    })
    $record = @{
        origin = $Origin
        rows = $rows
        all = @($Tree.FindAll({ $true }, $true) | ForEach-Object { $ids[$_] })
        skip = @($Tree.FindAll({ $true }, $false) | ForEach-Object { $ids[$_] })
    }
    [IO.File]::WriteAllText("$Root/trees/$Name.json", ($record | ConvertTo-Json -Compress -Depth 6))
}

[void][IO.Directory]::CreateDirectory("$Root/trees")
$directories = @{ audit = "$Root/inputs"; fixture = "$PSScriptRoot/ast/inputs" }
foreach ($prefix in $directories.Keys) {
    foreach ($file in Get-ChildItem $directories[$prefix] -Filter *.ps1 -File) {
        $source = [IO.File]::ReadAllText($file.FullName)
        Write-SourceTree "$prefix-$($file.BaseName)" $source
    }
}

# Exercise combinations where source order differs from visitor order.
$examples = @(
    'trap [Exception] {break}; function f($p) {return 1}; & { 2 }'
    'class C { [Obsolete()][int] $x = 1; C() {} [int] M([int]$p){return 1} }'
    'using namespace System; param([int]$x) dynamicparam {} begin {} process {} end {} clean {}'
    'if (1) { 2 } elseif (3) {4} else {5}; for ($i=0;$i -lt 3;$i++) {continue}'
    'data -SupportedCommand ConvertFrom-StringData { ConvertFrom-StringData "x=y" }'
    'foreach -parallel -throttlelimit 2 ($x in $y) { $x }'
    'try {throw 1} catch [Exception] {exit 2} finally {3}'
    'do {1} while (2); do {3} until (4); while(1){break}'
    '1 ? 2 : 3; foo && bar; @($x,$y); $a.b(1,2); $a[2]'
    'switch -Regex ($x) {"a" {break} default {return}}'
    '$x = @{a=1;b=2}; [string]$x; Write-Output -InputObject:2 2>&1 >foo'
    '& { $using:x }; [int]::Parse("1"); $x.p; enum Color {Red; Green}'
    'filter f { trap {1}; process { 3 } }; $x++'
)
for ($i = 0; $i -lt $examples.Count; $i++) {
    Write-SourceTree "visitor-$i" $examples[$i]
}

# Construct the four classes absent from the parsed samples using public APIs.
$tokens = $null
$sample = [Parser]::ParseInput('parallel { break }; [int]$x', [ref]$tokens, [ref]$null)
$extent = $sample.Extent
$block = [Parser]::ParseInput('if(1){break}', [ref]$null, [ref]$null).EndBlock.Statements[0].Clauses[0].Item2.Copy()
$convert = $sample.Find({ param($n) $n -is [ConvertExpressionAst] }, $true)
$name = [StringConstantExpressionAst]::new($extent, 'sample', [StringConstantType]::BareWord)
$body = [ScriptBlockExpressionAst]::new($extent, [Parser]::ParseInput('1', [ref]$null, [ref]$null))
$extra = @(
    [AttributedExpressionAst]::new($extent, $convert.Type.Copy(), $convert.Child.Copy())
    [DynamicKeywordStatementAst]::new($extent, [CommandElementAst[]]@($name.Copy(), $convert.Child.Copy()))
    [ConfigurationDefinitionAst]::new($extent, $body, [ConfigurationType]::Resource, $name.Copy())
    [BlockStatementAst]::new($extent, $tokens[0], $block)
)
foreach ($tree in $extra) { Write-Tree $tree.GetType().Name $tree 'constructed' }
