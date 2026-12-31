# Opt-in reference capture. Only literal operands and operators reviewed in
# this file can enter a script block. There is no input path or source argument.
[CmdletBinding()]
param([switch] $Refresh)
Set-StrictMode -Version 3
$ErrorActionPreference = 'Stop'
$WarningPreference = 'Stop'
Add-Type -Path "$PSScriptRoot/Worker.cs"
$environment = & "$PSScriptRoot/../powershell-oracle/require-version.ps1" -Provenance
$values = @(
	'$null', '$true', '1y', '1uy', '1s', '1us', '2', '(-1)', '0', '2u', '2L', '2ul',
	'[single]1.5', '1.5', '1.5d', "[char]'A'", "'a'", "'2'", '(1,2)', '@{a=1}', '[ordered]@{a=1}'
)
$binary = '+', '-', '*', '/', '%', '..', '-eq', '-ne', '-lt', '-le', '-gt', '-ge', '-ceq', '-cne', '-clt', '-cle', '-cgt', '-cge'
$unary = '+', '-', '!', '-not'

function ConvertTo-OperandRecord($Value) {
	if ($null -eq $Value) { return , @('Null') }
	$typeName = $Value.GetType().Name
	if ($Value -is [Collections.IDictionary]) {
		if ($Value -is [hashtable] -and $Value.Count -gt 1) { throw 'Unordered key order is unstable' }
		$items = @(foreach ($key in $Value.Keys) {
				, @((ConvertTo-OperandRecord $key), (ConvertTo-OperandRecord $Value[$key]))
			})
		return , @($typeName, $items)
	}
	if ($Value -is [array]) {
		$items = @(foreach ($item in $Value) { ConvertTo-OperandRecord $item })
		return , @($typeName, $items)
	}
	$culture = [cultureinfo]::InvariantCulture
	$text = if ($Value -is [char]) { ([int]$Value).ToString($culture) }
	elseif ($Value -is [double] -or $Value -is [single]) { $Value.ToString('R', $culture) }
	else { [Convert]::ToString($Value, $culture) }
	return , @($typeName, $text)
}

function Measure-Operand([string] $Expression) {
	$block = [scriptblock]::Create($Expression)
	try {
		$output = @(& $block)
	}
	catch {
		return , @(, @('Error', $_.FullyQualifiedErrorId, $_.Exception.Message))
	}
	return , @(foreach ($item in $output) { ConvertTo-OperandRecord $item })
}

# One line per row keeps the diff local when an operator changes.
$lines = [Collections.Generic.List[string]]::new()
$header = [ordered]@{ environment = $environment; producer = [Worker]::Fingerprint($PSCommandPath); operands = $values; binary = $binary; unary = $unary }
$lines.Add((ConvertTo-Json -InputObject $header -Compress))
foreach ($op in $binary) {
	foreach ($left in $values) {
		$row = @(foreach ($right in $values) { Measure-Operand "($left) $op ($right)" })
		$lines.Add((ConvertTo-Json -InputObject $row -Compress -Depth 16))
	}
}
foreach ($op in $unary) {
	$row = @(foreach ($value in $values) { Measure-Operand "$op ($value)" })
	$lines.Add((ConvertTo-Json -InputObject $row -Compress -Depth 16))
}
$path = "$PSScriptRoot/operands.jsonl"
$data = ($lines -join "`n") + "`n"
if ($Refresh) {
	. "$PSScriptRoot/Publish.ps1"
	Publish-Recording $path $data validate-operands
}
elseif (![string]::Equals([IO.File]::ReadAllText($path), $data, [StringComparison]::Ordinal)) {
	throw 'Operand recording differs. Review the pin and run make refresh-operands.'
}
