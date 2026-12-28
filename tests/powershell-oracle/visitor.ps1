using namespace System.Management.Automation.Language
using namespace System.Collections.Generic

# Record object identity, not just kinds. Siblings can share both kind and extent.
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

function Get-Trace([Ast] $Tree) {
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
    return @{
        rows = $rows
        all = @($Tree.FindAll({ $true }, $true) | ForEach-Object { $ids[$_] })
        skip = @($Tree.FindAll({ $true }, $false) | ForEach-Object { $ids[$_] })
    }
}
