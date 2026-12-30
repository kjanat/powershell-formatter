# Development only. Capture the CLR metadata of the native adapter's operand
# types. The native reflection adapter reads the generated tables offline.
$ErrorActionPreference = 'Stop'
$pin = & "$PSScriptRoot/../../tests/powershell-oracle/require-version.ps1"
$roots = [type[]]@(
	[object], [type], [void], [array], [string], [bool], [char], [byte], [sbyte],
	[int16], [uint16], [int], [uint], [long], [ulong], [float], [double], [decimal],
	[datetime], [uri], [dayofweek], [guid], [stringcomparison], [stringsplitoptions], [typecode],
	[text.rune], [text.normalizationform], [cultureinfo], [stringcomparer],
	[hashtable], [Collections.Specialized.OrderedDictionary], [Collections.ArrayList],
	[Collections.DictionaryEntry], [Collections.ObjectModel.Collection[string]],
	[Management.Automation.PSMemberTypes], [Management.Automation.ActionPreference],
	[Management.Automation.Language.NullString], [Management.Automation.PSReference],
	[Runtime.Serialization.SerializationInfo], [Runtime.Serialization.StreamingContext],
	[Runtime.Serialization.SerializationEntry], [Runtime.Serialization.SerializationInfoEnumerator],
	[Runtime.Serialization.StreamingContextStates], [datetimekind], [timespan], [DateOnly], [TimeOnly],
	[Globalization.DateTimeFormatInfo], [Globalization.NumberFormatInfo], [Globalization.Calendar],
	[Globalization.GregorianCalendar], [Globalization.ThaiBuddhistCalendar], [Globalization.PersianCalendar],
	[Globalization.UmAlQuraCalendar], [Runtime.Serialization.FormatterConverter], [Reflection.BindingFlags],
	[Reflection.MemberTypes], [Reflection.CallingConventions], [Reflection.TypeAttributes],
	[Reflection.MemberInfo], [Reflection.MethodInfo], [Reflection.PropertyInfo],
	[Reflection.FieldInfo], [Reflection.ConstructorInfo], [Reflection.EventInfo],
	[Reflection.Assembly], [Reflection.Module], [Attribute], [SerializableAttribute],
	[ObsoleteAttribute], [FlagsAttribute], [CLSCompliantAttribute],
	[Collections.IEnumerable], [Collections.ICollection], [Collections.IList],
	[IComparable], [IConvertible], [IFormattable], [IDisposable], [ValueType], [Enum],
	[Collections.Generic.List[int]], [Collections.Generic.List[string]], [Nullable[int]],
	[int].GetType(), [string].Assembly.GetType(), [string].Module.GetType(),
	[stringcomparer]::Ordinal.GetType(), [stringcomparer]::OrdinalIgnoreCase.GetType(),
	[stringcomparer]::InvariantCulture.GetType(), [ref]::new(1).GetType(),
	@{}.Keys.GetType(), @{}.Values.GetType(), ([ordered]@{}).Keys.GetType(),
	@{}.GetEnumerator().GetType(), ([ordered]@{}).GetEnumerator().GetType(),
	@(1, 2).GetEnumerator().GetType(), 'a'.GetEnumerator().GetType(), 'a'.EnumerateRunes().GetType(),
	[Collections.ArrayList]::new().GetEnumerator().GetType(),
	[Collections.ArrayList]::new().GetEnumerator(0, 0).GetType(),
	'a'.ToString.OverloadDefinitions.GetEnumerator().GetType(), 'a'.Chars.GetType(),
	[string].GetMethods()[0].GetType(), [string].GetProperties()[0].GetType(),
	[string].GetConstructors()[0].GetType(), [string].GetFields()[0].GetType()
)
# One table of interned member definitions. An ordered list of indices on
# each type retains CLR reflection order, including inherited definitions.
$lines = [Collections.Generic.List[string]]::new()
$ids = [Collections.Generic.Dictionary[string, int]]::new([StringComparer]::Ordinal)
$names = [Collections.Generic.HashSet[string]]::new([StringComparer]::Ordinal)
$all = [Reflection.BindingFlags]'Public,NonPublic,Instance,Static,FlattenHierarchy'
$flags = [type].GetProperties().Where({ $_.PropertyType -eq [bool] }).Name
[Array]::Sort($flags, [StringComparer]::Ordinal)
if ($flags.Length -gt 64) { throw 'Type flags no longer fit in a u64' }
$lines.Add("F`t" + ($flags -join "`t"))
function Join-Types([type[]] $types) {
	if (!$types) { return "" }
	($types | ForEach-Object { if ($_.FullName) { $_.FullName } else { $_.ToString() } }) -join '|'
}
$referenced = [Collections.Generic.HashSet[type]]::new()
$methodParameters = [Collections.Generic.List[string]]::new()
function Write-TypeIdentity([type] $t, [string] $kind) {
	$bits = [uint64]0
	foreach ($flag in $flags) {
		$bits = ($bits -shl 1) -bor [uint64]$t.$flag
	}
	$definition = if ($t.IsGenericType) { $t.GetGenericTypeDefinition().FullName }
	$identity = @(
		$kind, $t.FullName, $t.BaseType.FullName, $t.Assembly.FullName, $t.Module.Name,
		$t.GUID.ToString(), $t.MetadataToken, [int]$t.Attributes, $t.Attributes.ToString(),
		$bits, $t.DeclaringType.FullName, (Join-Types $t.GetInterfaces()), $definition,
		(Join-Types $t.GetGenericArguments()), $t.StructLayoutAttribute.Value,
		$t.StructLayoutAttribute.CharSet, $t.StructLayoutAttribute.Pack, $t.StructLayoutAttribute.Size
	)
	if ($kind -eq 'D') {
		$identity += [int]($null -ne $t.GetConstructor([type]::EmptyTypes))
	}
	$lines.Add($identity -join "`t")
}
function Write-TypeParameters([type] $t) {
	if ($t.IsGenericTypeDefinition) {
		foreach ($param in $t.GetGenericArguments()) {
			$lines.Add(@('P', $param.Name, $param.MetadataToken, [int]$param.GenericParameterAttributes,
					$param.GenericParameterAttributes.ToString(), (Join-Types $param.GetGenericParameterConstraints())) -join "`t")
		}
	}
}
function Add-TypeMetadata([type] $t) {
	if (!$t -or !$names.Add($t.FullName)) { return }
	Write-TypeIdentity $t 'T'
	[void]$referenced.Add($t)
	if ($t.IsEnum) {
		$lines.Add("E`t" + $t.GetEnumUnderlyingType().FullName + "`t" + ($t.GetEnumNames() -join '|') + "`t" + ($t.GetEnumValuesAsUnderlyingType() -join '|'))
	}
	foreach ($a in $t.GetCustomAttributesData()) {
		[void]$referenced.Add($a.AttributeType)
		$lines.Add(@('A', $a.AttributeType.FullName, $a.ToString()) -join "`t")
	}
	# CustomAttributeData includes pseudo-attributes that the object-returning
	# overload omits. Keep the two object orders independently of the data.
	foreach ($inherit in $false, $true) {
		$attributes = foreach ($attribute in $t.GetCustomAttributes($inherit)) {
			$attribute.GetType().FullName
		}
		$lines.Add(@('B', [int]$inherit, ($attributes -join '|')) -join "`t")
	}
	Write-TypeParameters $t
	if (!$t.IsInterface) {
		$kind = if ($t.ContainsGenericParameters) { 'J' } else { 'I' }
		foreach ($interface in $t.GetInterfaces()) {
			$map = $t.GetInterfaceMap($interface)
			$source = $map.InterfaceMethods.MetadataToken -join ','
			$target = $map.TargetMethods.MetadataToken -join ','
			$lines.Add(@($kind, ($interface.FullName ?? $interface.ToString()), $source, $target) -join "`t")
		}
	}
	$defaults = $t.GetDefaultMembers()
	$indices = [Collections.Generic.List[int]]::new()
	foreach ($m in $t.GetMembers($all)) {
		$parameters = $null
		$result = $null
		$generic = 0
		$accessor = $m
		if ($m -is [Reflection.MethodBase]) {
			$parameters = $m.GetParameters()
			$result = $m.ReturnType
			if ($m.IsGenericMethod) { $generic = $m.GetGenericArguments().Length }
		}
		elseif ($m -is [Reflection.PropertyInfo]) {
			$parameters = $m.GetIndexParameters()
			$result = $m.PropertyType
			$accessor = $m.GetMethod ?? $m.SetMethod
		}
		elseif ($m -is [Reflection.EventInfo]) {
			$result = $m.EventHandlerType
			$accessor = $m.AddMethod
		}
		elseif ($m -is [Reflection.FieldInfo]) {
			$result = $m.FieldType
		}
		elseif ($m -is [type]) {
			$result = $m
		}
		[void]$referenced.Add($m.GetType())
		[void]$referenced.Add($m.DeclaringType)
		[void]$referenced.Add($result)
		foreach ($param in $parameters) { [void]$referenced.Add($param.ParameterType) }
		$mask = if ($accessor.IsPublic -or $m.IsNestedPublic) { 16 } else { 32 }
		$mask += if ($accessor.IsStatic) { 8 } else { 4 }
		if ($m -in $defaults) { $mask += 64 }
		# Private virtual interface implementations remain visible on derived types.
		if ($accessor.IsPrivate -and !($m -is [Reflection.MethodInfo] -and $m.IsVirtual)) { $mask += 128 }
		$variadic = $parameters.Count -gt 0 -and $parameters[-1].IsDefined([ParamArrayAttribute], $false)
		$required = $parameters.Count - [int]$variadic
		while ($required -gt 0 -and $parameters[$required - 1].IsOptional) { $required-- }
		# Open return types have a null FullName. Keep the type template for
		# substitution of both declaring-type and method parameters.
		$resultName = if (($t.IsGenericTypeDefinition -or $generic) -and $result -and !$result.FullName) {
			'@open:' + $result.ToString()
		}
		else { $result.FullName }
		$row = @(
			'M', [int]$m.MemberType, $m.MetadataToken, $m.Name, $m.DeclaringType.FullName,
			$mask, $m.ToString(), $resultName, (Join-Types $parameters.ParameterType),
			$generic, $m.GetType().FullName, ($parameters.Name -join '|'), $required, [int]$variadic, [int]$m.Attributes
		) -join "`t"
		if (!$ids.ContainsKey($row)) {
			$ids.Add($row, $ids.Count)
			$lines.Add($row)
			if ($generic) {
				foreach ($param in $m.GetGenericArguments()) {
					[void]$referenced.Add($param)
					$methodParameters.Add(@('G', $ids[$row], $param.Name, [int]$param.GenericParameterAttributes,
							(Join-Types $param.GetGenericParameterConstraints())) -join "`t")
				}
			}
		}
		$indices.Add($ids[$row])
	}
	$lines.Add("R`t" + ($indices -join ','))
}
foreach ($t in $roots) {
	Add-TypeMetadata $t
	if ($t.IsGenericType) { Add-TypeMetadata $t.GetGenericTypeDefinition() }
	for ($base = $t.BaseType; $base; $base = $base.BaseType) { Add-TypeMetadata $base }
}
foreach ($t in $roots) {
	foreach ($interface in $t.GetInterfaces()) {
		Add-TypeMetadata $interface
		if ($interface.IsGenericType) { Add-TypeMetadata $interface.GetGenericTypeDefinition() }
	}
}
# Intern each batch independently, reusing earlier ordinals. Adding a
# leaf type must not renumber the first batch's interned strings.
$pool = [Collections.Generic.Dictionary[string, string]]::new([StringComparer]::Ordinal)
$output = [Collections.Generic.List[string]]::new()
function Write-MetadataBatch {
	$text = ($lines -join "`n") + "`n"
	$text = $text.Replace(', ' + [object].Assembly.FullName, '@C').Replace(', ' + [psobject].Assembly.FullName, '@P')
	# Intern repeated strings (type names, parameter lists, signatures) on
	# first use. Ordinal keys keep names with distinct casing separate.
	$counts = [Collections.Generic.Dictionary[string, int]]::new([StringComparer]::Ordinal)
	# Open interface maps reuse existing strings without renumbering
	# the pool captured from closed types.
	foreach ($line in $text.Split("`n")) {
		if ($line.StartsWith("J`t", [StringComparison]::Ordinal)) { continue }
		foreach ($part in $line.Split("`t")) {
			if ($part.Length -gt 6) { $counts[$part]++ }
		}
	}
	foreach ($line in $text.TrimEnd("`n").Split("`n")) {
		$fields = $line.Split("`t")
		if ($fields[0] -eq 'J') { $fields[0] = 'I' }
		for ($i = 1; $i -lt $fields.Count; $i++) {
			$part = $fields[$i]
			if ($part.StartsWith('#', [StringComparison]::Ordinal)) { throw "Reserved prefix in $part" }
			# Keep open templates inline without renumbering existing pool entries.
			if ($fields[0] -eq 'M' -and $i -eq 7 -and $part.StartsWith('@open:', [StringComparison]::Ordinal)) {
				$fields[$i] = $part.Substring(6)
				continue
			}
			$count = $counts[$part]
			if ($pool.ContainsKey($part) -or ($count -gt 1 -and $part.Length * ($count - 1) -gt $count * 5 + 4)) {
				if (!$pool.ContainsKey($part)) {
					$pool.Add($part, '#' + $pool.Count)
					$output.Add("S`t$part")
				}
				$fields[$i] = $pool[$part]
			}
		}
		if ($fields[-1] -eq '') { $fields[-1] = '#-' }
		$output.Add($fields -join "`t")
	}
	$lines.Clear()
}
Write-MetadataBatch
# Append leaf types after the existing root and interface tables so their
# member ordinals remain stable. Calendar is already a root.
foreach ($t in [Nullable], [Globalization.HebrewCalendar], [Globalization.HijriCalendar],
	[Globalization.JapaneseCalendar], [Globalization.KoreanCalendar], [Globalization.TaiwanCalendar]) {
	Add-TypeMetadata $t
}
Write-MetadataBatch
# Keep the comparer bases so closed receivers can inherit their
# contravariant IComparer<T> and IEqualityComparer<T> interfaces.
Add-TypeMetadata ([Collections.Generic.Comparer[object]].GetGenericTypeDefinition())
Add-TypeMetadata ([Collections.Generic.EqualityComparer[object]].GetGenericTypeDefinition())
# BigInteger is a native scalar accelerator and lives in System.Runtime.Numerics.
Add-TypeMetadata ([bigint])
Write-MetadataBatch
# Every generic definition reachable through a member signature can become
# the receiver of a constructed type. Emit its full member table, including
# interface maps with open templates. Iterate in ordinal batches until all
# definitions introduced by the new member signatures have been covered.
$seen = [Collections.Generic.HashSet[type]]::new()
$extra = [Collections.Generic.SortedDictionary[string, type]]::new([StringComparer]::Ordinal)
do {
	$queue = [Collections.Generic.Queue[type]]::new($referenced)
	$referenced.Clear()
	while ($queue.Count) {
		$t = $queue.Dequeue()
		if (!$t -or !$seen.Add($t)) { continue }
		if ($t.HasElementType) {
			$queue.Enqueue($t.GetElementType())
			continue
		}
		if ($t.IsGenericParameter) {
			foreach ($c in $t.GetGenericParameterConstraints()) { $queue.Enqueue($c) }
			continue
		}
		if ($t.IsGenericType) {
			$queue.Enqueue($t.GetGenericTypeDefinition())
			foreach ($arg in $t.GetGenericArguments()) { $queue.Enqueue($arg) }
		}
		if (!$t.FullName) { continue }
		$queue.Enqueue($t.BaseType)
		$queue.Enqueue($t.DeclaringType)
		foreach ($interface in $t.GetInterfaces()) { $queue.Enqueue($interface) }
		if (!$names.Contains($t.FullName)) { $extra.Add($t.AssemblyQualifiedName, $t) }
	}
	$definitions = @($extra.Values.Where({ $_.IsGenericTypeDefinition }))
	foreach ($t in $definitions) {
		# Inherited methods refer to their declaring type by metadata token.
		for ($owner = $t; $owner; $owner = $owner.BaseType) {
			[void]$extra.Remove($owner.AssemblyQualifiedName)
			Add-TypeMetadata $owner
			# The interface half of each map also needs a member table.
			# Generic interfaces are covered by the definition queue.
			foreach ($interface in $owner.GetInterfaces()) {
				if (!$interface.IsGenericType) {
					[void]$extra.Remove($interface.AssemblyQualifiedName)
					Add-TypeMetadata $interface
				}
			}
		}
	}
} while ($definitions.Count)
Write-MetadataBatch
foreach ($t in $extra.Values) {
	Write-TypeIdentity $t 'D'
	Write-TypeParameters $t
	$lines.Add("R`t")
}
Write-MetadataBatch
# Attach generic parameter metadata to the interned member rows. Inherited
# methods reuse their original definition, including names and constraints.
$lines.AddRange($methodParameters)
Write-MetadataBatch
$text = ($output -join "`n") + "`n"
$path = Join-Path $PSScriptRoot 'src/members/reflection/types.tsv'
[IO.File]::WriteAllText($path, $text, [Text.UTF8Encoding]::new($false))
