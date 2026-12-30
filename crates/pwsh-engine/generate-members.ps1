# Development only. Regenerate the native member catalog from the pinned
# adapter's public metadata. No PowerShell process is used by the engine.
$ErrorActionPreference = 'Stop'
$pin = & "$PSScriptRoot/../../tests/powershell-oracle/require-version.ps1"

$receivers = [ordered]@{
	String = 'text'; Boolean = $true; Char = [char]'a'
	Byte = [byte]1; SByte = [sbyte]1; Int16 = [short]1; UInt16 = [ushort]1
	Int32 = 1; UInt32 = [uint]1; Int64 = [long]1; UInt64 = [ulong]1
	Single = [float]1; Double = [double]1; Decimal = [decimal]1
	Hashtable = @{}; Ordered = [ordered]@{}; Array = (1, 2)
	Entry = [Collections.DictionaryEntry]::new("x", 1); Entries = [Collections.ArrayList]::new()
	View = @{}.Keys; OrderedView = ([ordered]@{}).Keys
	Type = 'a'.GetType(); StringCollection = 'a'.ToUpper.OverloadDefinitions
	Method = 'a'.ToUpper; Property = 'a'.Chars; MemberType = 'a'.ToUpper.MemberType
	CharCursor = 'a'.GetEnumerator(); RuneCursor = 'a'.EnumerateRunes()
	ArrayCursor = (1, 2).GetEnumerator(); HashCursor = @{}.GetEnumerator()
	OrderedCursor = ([ordered]@{}).GetEnumerator()
	ListCursor    = [Collections.ArrayList]::new().GetEnumerator()
	RangeCursor   = [Collections.ArrayList]::new().GetEnumerator(0, 0)
	StringCursor  = 'a'.ToString.OverloadDefinitions.GetEnumerator()
	Reference     = [ref]1
	Serialization = [Runtime.Serialization.SerializationInfo]::new([int], [Runtime.Serialization.FormatterConverter]::new())
	TypeCode      = [TypeCode]::Int32
	DateTime      = [datetime]::MinValue
	Rune          = [Text.Rune]::new(97)
	Culture       = [cultureinfo]::InvariantCulture
	Comparison    = [StringComparison]::Ordinal
	Options       = [StringSplitOptions]::None
	Normalization = [Text.NormalizationForm]::FormC
	Comparer      = [StringComparer]::Ordinal
	Context       = [Runtime.Serialization.StreamingContext]::new(1)
	Converter     = [Runtime.Serialization.FormatterConverter]::new()
	NullString    = [System.Management.Automation.Language.NullString]::Value
}
# GetEnumerator exposes two additional return types on SerializationInfo.
$info = $receivers.Serialization
$info.AddValue('value', 1)
$cursor = $info.GetEnumerator()
$null = $cursor.MoveNext()
$adapters = [ordered]@{} + $receivers
$adapters.FieldCursor = $cursor
$adapters.Field = $cursor.Current
# Share entries when both name and ordered overload lists match.
$core = ', ' + [object].Assembly.FullName
$automation = ', ' + [psobject].Assembly.FullName
$specialized = ', ' + [Collections.Specialized.OrderedDictionary].Assembly.FullName
$counts = [ordered]@{}
$groups = [Collections.Generic.SortedDictionary[string, object]]::new([StringComparer]::Ordinal)
foreach ($pair in $adapters.GetEnumerator()) {
	$value = $pair.Value
	$counts[$pair.Key] = 0
	$members = Get-Member -InputObject $value -Force -MemberType Method, ParameterizedProperty
	foreach ($member in $members) {
		$name = $member.Name
		$full = $value.$name.GetType().FullName.Replace($core, '@C').Replace($automation, '@P')
		$signatures = $value.$name.OverloadDefinitions
		$counts[$pair.Key] += $signatures.Count
		$key = $name.ToUpperInvariant() + ':' + ($signatures -join '|') + ':' + $full
		if (!$groups.ContainsKey($key)) {
			$groups.Add($key, @{
					Name       = $name
					Full       = $full
					Signatures = $signatures
					Types      = [Collections.Generic.List[string]]::new()
				})
		}
		$groups[$key].Types.Add($pair.Key)
	}
}

# Decode display syntax at generation time. The runtime binds typed
# parameters and keeps the original signature solely for introspection.
function Get-Operation([string] $name) {
	$name -creplace '^get_', 'Read' -creplace '^set_', 'Write'
}
function Get-Overload([string] $signature) {
	if ($signature -notmatch '\(([^)]*)\)') { throw "Missing parameter list in $signature" }
	$required = 0
	$variadic = 'false'
	$parameters = foreach ($part in ($Matches[1] -split ', ')) {
		if (!$part) { continue }
		if ($variadic -eq 'true') { throw "Argument after ParamArray in $signature" }
		$param = $part
		if ($param.StartsWith('Params ', [StringComparison]::Ordinal)) {
			$variadic = 'true'
			$param = $param.Substring(7)
		}
		elseif (!$param.Contains(' = ')) { $required++ }
		$byRef = $param.StartsWith('[ref] ', [StringComparison]::Ordinal)
		if ($byRef) { $param = $param.Substring(6) }
		$typeName = ($param -split ' ')[0]
		$kind = switch -CaseSensitive ($typeName) {
			'System.Span[byte]' { 'ByteSpan' }
			'System.Span[char]' { 'CharSpan' }
			'System.ReadOnlySpan[char]' { 'ReadChars' }
			'System.TypeCode' { 'TypeCode' }
			'System.Object' { 'Object' }
			'System.Object[]' { 'ObjectArray' }
			'System.Enum' { 'Enum' }
			'cultureinfo' { 'Culture' }
			'datetime' { 'DateTime' }
			'timespan' { 'TimeSpan' }
			'uint' { 'UInt' }
			'ulong' { 'ULong' }
			'ushort' { 'UShort' }
			'sbyte' { 'SByte' }
			default {
				$short = $typeName.Split('.')[-1].Replace('[]', 'Array')
				$short.Substring(0, 1).ToUpperInvariant() + $short.Substring(1)
			}
		}
		if ($byRef) { $kind = 'Ref' + $kind }
		$type = [type]$typeName
		if ($types.ContainsKey($kind) -and $types[$kind] -ne $type) {
			throw "Conflicting parameter kind $kind for $signature"
		}
		$types[$kind] = $type
		"Param::$kind"
	}
	'Overload {{ params: &[{0}], required: {1}, variadic: {2} }}' -f ($parameters -join ', '), $required, $variadic
}

# Conversion order is versioned PowerShell data. Capture the full relation
# between parameter types, including pairs used to break overload ties.
$language = [System.Management.Automation.LanguagePrimitives]
$rank = $language.GetMethod('GetConversionRank', [Reflection.BindingFlags]'Static,NonPublic')
$types = [Collections.Generic.SortedDictionary[string, type]]::new([StringComparer]::Ordinal)
$types['Null'] = $language.GetNestedType('Null', 'NonPublic')
$types['Reference'] = [ref]
$types['DateOnly'] = [System.DateOnly]
$types['TimeOnly'] = [System.TimeOnly]
$types['StringComparer'] = [StringComparer]
$types['RuntimeType'] = [int].GetType()
$types['Hashtable'] = [hashtable]
$types['OrderedDictionary'] = [Collections.Specialized.OrderedDictionary]
$types['DictionaryEntry'] = [Collections.DictionaryEntry]
$types['ArrayList'] = [Collections.ArrayList]
$types['StringCollection'] = [Collections.ObjectModel.Collection[string]]
foreach ($group in $groups.Values) {
	$group.Overloads = @($group.Signatures | ForEach-Object { Get-Overload $_ } | Select-Object -Unique)
}

# Native lookup can fold a name in a fixed-size stack buffer because
# every catalog key is ASCII. Validate this whenever the pin changes.
if ($groups.Values.Name -match '[^\x00-\x7F]') { throw 'Expected ASCII member names' }
$longest = ($groups.Values.Name | Measure-Object -Property Length -Maximum).Maximum
# Bound members retain the operation itself across frame and engine boundaries.
$operations = @(
	"//! Generated by crates/pwsh-engine/generate-members.ps1 with PowerShell $pin."
	'/// An adapted PowerShell operation, independent of receiver and overload.'
	'#[derive(Clone, Copy, Debug, Eq, PartialEq)]'
	'pub enum Operation {'
	foreach ($name in ($groups.Values.Name | Sort-Object -Unique -Culture en-US)) {
		'    {0},' -f (Get-Operation $name)
	}
	'}'
	''
	'impl Operation {'
	'    pub fn name(self) -> &''static str {'
	'        match self {'
	foreach ($name in ($groups.Values.Name | Sort-Object -Unique -Culture en-US)) {
		'            Self::{0} => "{1}",' -f (Get-Operation $name), $name
	}
	'        }'
	'    }'
	'    pub fn kind(self) -> super::MemberKind {'
	'        match self {'
	'            Self::Chars | Self::Item => super::MemberKind::ParameterizedProperty,'
	'            _ => super::MemberKind::Method,'
	'        }'
	'    }'
	'}'
	''
)
[IO.File]::WriteAllText((Join-Path $PSScriptRoot '../pwsh-runtime/src/operation.rs'), ($operations -join "`n"))
# These properties belong to secondary values that do not expose a
# get_ method through the native method catalog.
function Get-PropertyVariant([string] $name) {
	switch -CaseSensitive ($name) {
		'value__' { 'EnumValue' }
		'GUID' { 'Guid' }
		'LCID' { 'Lcid' }
		'PropertyType' { 'ReflectedPropertyType' }
		default { $name }
	}
}
$properties = @(
	'value__'
	'DayNumber'
	'NumberDecimalSeparator'
	'NumberGroupSeparator'
	'LongDatePattern'
	'LongTimePattern'
	'MonthDayPattern'
	'DateSeparator'
	'ShortDatePattern'
	'ShortTimePattern'
	'YearMonthPattern'
	'TwoDigitYearMax'
	'CultureName'
	'Days'
	'Hours'
	'Minutes'
	'Seconds'
	'Milliseconds'
	'Microseconds'
	'Nanoseconds'
	'TotalDays'
	'TotalHours'
	'TotalMinutes'
	'TotalSeconds'
	'TotalMilliseconds'
	'TotalMicroseconds'
	'TotalNanoseconds'
	'TargetMethods'
	'IsGenericMethod'
	'PropertyType'
	'Pack'
	'AttributeType'
	'Size'
	'InterfaceMethods'
	'TargetType'
	'FieldType'
	'IsGenericMethodDefinition'
	'CharSet'
	'InterfaceType'
	'IsStatic'
	'IsConstructor'
	'EventHandlerType'
	'ReturnType'
)
$getters = $groups.Values.Name | Where-Object { $_.StartsWith('get_') } | Sort-Object -Unique -Culture en-US
$properties += $getters | ForEach-Object { $_.Substring(4) }
$properties = $properties | Sort-Object -Unique -Culture en-US
# Record the framework interfaces implemented by each scalar, including
# closed generic arguments. A numeric conversion cannot satisfy a constraint.
$scalar = @{}
foreach ($entry in $types.GetEnumerator()) {
	if ($entry.Key.StartsWith("Ref")) { continue }
	if ($entry.Value.IsPrimitive -or $entry.Value -eq [string] -or $entry.Value -eq [object]) {
		$scalar[$entry.Value] = $entry.Key
	}
}
$conversion = @(
	"//! PowerShell $pin conversion ranks, generated by generate-members.ps1."
	'pub const CORE_ASSEMBLY: &str ='
	'    "{0}";' -f [object].Assembly.FullName
	''
	'#[derive(Clone, Copy, Debug, Eq, PartialEq)]'
	'pub enum Param {'
	foreach ($kind in $types.Keys) { "    $kind," }
	'}'
	''
	"pub const IDENTITY: u16 = $([int]$rank.ReturnType::Identity);"
	"pub const ASSIGNABLE: u16 = $([int]$rank.ReturnType::Assignable);"
	"pub const NULL_TO_REF: u16 = $([int]$rank.ReturnType::NullToRef);"
	"pub const NUMERIC_IMPLICIT: u16 = $([int]$rank.ReturnType::NumericImplicit);"
	"pub const NULL_TO_VALUE: u16 = $([int]$rank.ReturnType::NullToValue);"
	"pub const UNRELATED_ARRAYS: u16 = $([int]$rank.ReturnType::UnrelatedArrays);"
	"pub const IMPLICIT_CAST: u16 = $([int]$rank.ReturnType::ImplicitCast);"
	'#[rustfmt::skip]'
	"pub static RANKS: [[u16; $($types.Count)]; $($types.Count)] = ["
	foreach ($from in $types.GetEnumerator()) {
		$row = foreach ($to in $types.Values) {
			[int]$rank.Invoke($null, [type[]]@($from.Value, $to))
		}
		"    [$($row -join ', ')], // $($from.Key)"
	}
	'];'
	''
)
$conversion += @(
	'#[rustfmt::skip]'
	'pub(crate) fn implements(ty: Param, name: &str, args: &[Param]) -> bool {'
	'    use Param::*;'
	'    matches!((ty, name, args),'
	foreach ($entry in $types.GetEnumerator()) {
		if ($scalar[$entry.Value] -ne $entry.Key) { continue }
		foreach ($interface in ($entry.Value.GetInterfaces() | Sort-Object FullName -Culture en-US)) {
			$params = $interface.GetGenericArguments()
			if ($params.Where({ !$scalar.ContainsKey($_) }).Count) { continue }
			$name = if ($interface.IsGenericType) { $interface.GetGenericTypeDefinition().FullName } else { $interface.FullName }
			$kinds = $params | ForEach-Object { $scalar[$_] }
			'        | ({0}, "{1}", [{2}])' -f $entry.Key, $name, ($kinds -join ', ')
		}
	}
	'    )'
	'}'
	''
)
[IO.File]::WriteAllText((Join-Path $PSScriptRoot '../pwsh-runtime/src/conversion.rs'), ($conversion -join "`n"))

$source = @(
	"//! Generated by crates/pwsh-engine/generate-members.ps1 with PowerShell $pin."
	'//! Array Get, Set and Address signatures are specialized at lookup time.'
	'use super::Receiver;'
	'use super::Receiver::*;'
	'use super::binding::Overload;'
	'pub(super) const MAX_NAME: usize = {0};' -f $longest
	'pub(super) const CORE: &str ='
	'    "{0}";' -f $core
	'pub(super) const AUTOMATION: &str = "{0}";' -f $automation
	'pub(super) const SPECIALIZED: &str = "{0}";' -f $specialized
	''
	'#[cfg(test)]'
	'pub(super) const SIGNATURE_COUNTS: &[(Receiver, usize)] = &['
	foreach ($pair in $counts.GetEnumerator()) { '    ({0}, {1}),' -f $pair.Key, $pair.Value }
	'];'
	''
	'pub(super) use pwsh_runtime::Operation;'
	'pub(super) use pwsh_runtime::conversion::*;'
	''
	'#[derive(Clone, Copy, Debug, Eq, PartialEq)]'
	'pub(super) enum Property {'
	foreach ($property in $properties) { '    {0},' -f (Get-PropertyVariant $property) }
	'    Other,'
	'}'
	''
	'#[rustfmt::skip]'
	'impl Property {'
	'    pub(super) fn from_key(key: &str) -> Self {'
	'        match key {'
	foreach ($property in $properties) {
		'            "{0}" => Self::{1},' -f $property.ToUpperInvariant(), (Get-PropertyVariant $property)
	}
	'            _ => Self::Other,'
	'        }'
	'    }'
	'    pub(super) fn getter(op: Operation) -> Option<Self> {'
	'        match op {'
	foreach ($getter in $getters) {
		'            Operation::{0} => Some(Self::{1}),' -f (Get-Operation $getter), (Get-PropertyVariant $getter.Substring(4))
	}
	'            _ => None,'
	'        }'
	'    }'
	'}'
	''
	'pub(super) fn lookup(receiver: Receiver, key: &str) -> Option<&''static super::Member> {'
	'    let operation = match key {'
	foreach ($name in ($groups.Values.Name | Sort-Object -Unique -Culture en-US)) {
		'        "{0}" => Operation::{1},' -f $name.ToUpperInvariant(), (Get-Operation $name)
	}
	'        _ => return None,'
	'    };'
	'    lookup_operation(receiver, operation)'
	'}'
	''
	'#[rustfmt::skip]'
	"pub(super) fn lookup_operation(receiver: Receiver, operation: Operation) -> Option<&'static super::Member> {"
	'    Some(match (receiver, operation) {'
	foreach ($group in $groups.Values) {
		$types = if ($group.Types.Count -eq $adapters.Count) { '_' } else { $group.Types -join ' | ' }
		if ($group.Types.Contains('Hashtable') -and $group.Name -cin 'GetType', 'GetHashCode', 'Equals', 'ToString' -and $types -ne '_') {
			$types += ' | Secondary'
		}
		$overloads = $group.Overloads
		'        ({0}, Operation::{1}) => &super::Member {{ operation: Operation::{1}, overloads: &[{2}], signatures: &[' -f $types, (Get-Operation $group.Name), ($overloads -join ', ')
		foreach ($sig in $group.Signatures) {
			'            "{0}",' -f $sig.Replace('\', '\\').Replace('"', '\"')
		}
		'        ], full_type: "{0}" }},' -f $group.Full
	}
	'        _ => return None,'
	'    })'
	'}'
	''
	'#[cfg(test)]'
	'#[rustfmt::skip]'
	'pub(super) const NAMES: &[&str] = &['
	foreach ($name in ($groups.Values.Name | Sort-Object -Unique -Culture en-US)) {
		'    "{0}",' -f $name.ToUpperInvariant()
	}
	'];'
	''
)
[IO.File]::WriteAllText((Join-Path $PSScriptRoot 'src/members/catalog.rs'), ($source -join "`n"))
