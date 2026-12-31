//! Pinned PowerShell 7.7.1 Type and reflection probes.
use pwsh_engine::run_with_streams;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

type Record = Result<Value, &'static str>;

fn events(source: &str) -> Vec<Record> {
    let mut session = Session::default();
    let mut records = Vec::new();
    let state = run_with_streams(&mut session, source, |event| {
        records.push(
            event
                .map(|r| r.value().clone())
                .map_err(|e| e.stream_record().unwrap().0),
        );
        Continue(())
    })
    .unwrap();
    assert_eq!(state, Continue(()));
    assert_eq!(session.live_objects(), 0);
    records
}

fn text(s: &str) -> Record {
    Ok(Value::String(s.into()))
}
fn number(n: i32) -> Record {
    Ok(Value::Int32(n))
}
fn boolean(b: bool) -> Record {
    Ok(Value::Boolean(b))
}

#[test]
fn type_identity_shape_and_closed_metadata() {
    assert_eq!(
        events(
            r#"
        $t = 'abc'.GetType()
        $t.AsType().Equals([string])
        $t.GetTypeInfo().FullName
        $t.Clone().Name
        $t.get_Namespace()
        $t.get_IsValueType()
        [int].get_IsPrimitive()
        [int].BaseType.FullName
        [int].get_Assembly().GetType().FullName
        [int].get_Module().Name
        [int].get_GUID().ToString()
        [int].get_Attributes().ToString()
        [int].get_MetadataToken()
        [int].IsSubclassOf([ValueType])
        [object].IsAssignableFrom([string])
        [int].IsAssignableTo([IComparable])
        [string].IsInstanceOfType("x")
        [string].IsInstanceOfType(42)
        [int].IsEquivalentTo([long])
        [int].GetInterfaces().Length
        [int].GetInterface('icomparable',$true).FullName
        [int].GetInterfaceMap([IComparable]).TargetMethods[0].Name
        "#
        ),
        [
            boolean(true),
            text("System.String"),
            text("String"),
            text("System"),
            boolean(false),
            boolean(true),
            text("System.ValueType"),
            text("System.Reflection.RuntimeAssembly"),
            text("System.Private.CoreLib.dll"),
            text("5db9eac5-81e2-3fa9-b4c4-497f5ed36dfa"),
            text("Public, SequentialLayout, Sealed, Serializable, BeforeFieldInit"),
            number(33554750),
            boolean(true),
            boolean(true),
            boolean(true),
            boolean(true),
            boolean(false),
            boolean(false),
            number(32),
            text("System.IComparable"),
            text("CompareTo")
        ]
    );
}

#[test]
fn reflection_preserves_member_identity_order_and_parameter_types() {
    assert_eq!(
        events(
            r#"
        [int].GetMembers().Length
        [int].GetMethods().Length
        [string].GetMethods().Length
        [string].GetMembers().Length
        [string].get_DeclaredMembers().Length
        [string].GetMember('Substring').GetType().FullName
        $m=[string].GetMethod('Substring',[type[]]@([int]))
        $m.ToString()
        $m.ReturnType.Name
        $m.GetType().FullName
        $m.DeclaringType.Name
        [string].GetMemberWithSameMetadataDefinitionAs($m).Equals($m)
        [string].GetDefaultMembers()[0].Name
        [string].GetProperty('Chars').ToString()
        [string].GetConstructors().Count
        [string].GetConstructor([type[]]@([char],[int])).ToString()
        [int].GetField('maxvalue','Static, Public, IgnoreCase').Name
        [int].GetField('MaxValue').FieldType.Name
        [string].GetCustomAttributes($false).Count
        [string].GetCustomAttributesData().Count
        [string].IsDefined([SerializableAttribute],$false)
        [string].GetMethod('Substring')
        [string].GetMethod.Invoke('Substring')
        "#
        ),
        [
            number(60),
            number(58),
            number(210),
            number(222),
            number(319),
            text("System.Reflection.MemberInfo[]"),
            text("System.String Substring(Int32)"),
            text("String"),
            text("System.Reflection.RuntimeMethodInfo"),
            text("String"),
            boolean(true),
            text("Chars"),
            text("Char Chars [Int32]"),
            number(9),
            text("Void .ctor(Char, Int32)"),
            text("MaxValue"),
            text("Int32"),
            number(6),
            number(6),
            boolean(true),
            Err("AmbiguousMatchException"),
            Err("DotNetMethodException"),
        ]
    );
}

#[test]
fn type_construction_and_enum_values_remain_typed() {
    assert_eq!(
        events(
            r#"
        [int].MakeArrayType(2).GetArrayRank()
        [int].MakeArrayType(1).IsSZArray
        [int].MakeArrayType().IsSZArray
        [int].MakeArrayType(3).GetElementType().Name
        [int].MakePointerType().IsPointer
        [int].MakeByRefType().IsByRef
        [int].MakeFunctionPointerType([type[]]@([string])).GetFunctionPointerReturnType().Name
        [int].MakeFunctionPointerType([type[]]@([string])).GetFunctionPointerParameterTypes()[0].Name
        [TypeCode].GetEnumNames().Length
        [TypeCode].GetEnumName(9)
        [TypeCode].GetEnumValues().GetType().FullName
        [TypeCode].GetEnumValues()[9].ToString()
        [TypeCode].GetEnumUnderlyingType().FullName
        [TypeCode].IsEnumDefined('Int32')
        [int].GetArrayRank()
        [int].MakeArrayType(0)
        [int].GetGenericTypeDefinition()
        [int].GetEnumValues()
        [int].GetFunctionPointerReturnType()
        [int].FindInterfaces($null,$null)
        "#
        ),
        [
            number(2),
            boolean(false),
            boolean(true),
            text("Int32"),
            boolean(true),
            boolean(true),
            text("Int32"),
            text("String"),
            number(18),
            text("Int32"),
            text("System.TypeCode[]"),
            text("Int32"),
            text("System.Int32"),
            boolean(true),
            Err("ArgumentException"),
            Err("IndexOutOfRangeException"),
            Err("InvalidOperationException"),
            Err("ArgumentException"),
            Err("InvalidOperationException"),
            Err("ArgumentNullException"),
        ]
    );
}

#[test]
fn invoke_member_calls_only_available_native_adapters() {
    assert_eq!(
        events(
            r#"
        [string].InvokeMember('Substring','InvokeMethod',$null,'hello',@(1,3))
        [string].InvokeMember('Length','GetProperty',$null,'hello',$null)
        [int].InvokeMember('MaxValue','GetField',$null,$null,$null)
        [int].InvokeMember('Missing','InvokeMethod',$null,1,$null)
        "#
        ),
        [
            text("ell"),
            number(5),
            number(i32::MAX),
            Err("MissingMethodException")
        ]
    );
}

#[test]
fn arrays_synthesize_shape_specific_methods_and_constructors() {
    assert_eq!(
        events(
            r#"
        [int[]].GetMethods().Length
        [int[]].GetMembers().Length
        [int[]].GetConstructors().Length
        [string[,]].GetConstructors().Length
        [string[,]].GetMethod('Get').ToString()
        [string[,]].GetMethod('Address').ReturnType.IsByRef
        [int[]].GetCustomAttributes($true).Length
        [int[]].GetCustomAttributesData().Count
        [string].MakeArrayType().IsAssignableFrom([string].MakeArrayType(1))
        [string].get_DeclaredNestedTypes().GetType().FullName
        [string].GetDeclaredMethods('Substring').GetType().FullName
        [string].GetCustomAttributesData().GetType().Name
        "#
        ),
        [
            number(39),
            number(47),
            number(1),
            number(2),
            text("System.String Get(Int32, Int32)"),
            boolean(true),
            number(0),
            number(1),
            boolean(false),
            text("System.Reflection.TypeInfo+<get_DeclaredNestedTypes>d__22"),
            text("System.Reflection.TypeInfo+<GetDeclaredMethods>d__10"),
            text("ReadOnlyCollection`1"),
        ]
    );
}

#[test]
fn generic_arguments_and_overload_conversions_follow_type_identity() {
    assert_eq!(
        events(
            r#"
        $d=[string].GetInterface('System.Collections.Generic.IEnumerable`1').GetGenericTypeDefinition()
        $p=$d.GetGenericArguments()[0]
        $p.IsGenericParameter
        $p.GenericParameterPosition
        $p.DeclaringType.Equals($d)
        $p.GetGenericParameterConstraints().Length
        $d.MakeGenericType([double]).GetGenericArguments()[0].Name
        [string].GetMethod('Substring',[type[]]@([byte])).ToString()
        [string].GetProperty('Chars',[type[]]@([byte])).ToString()
        [int].GetInterface('icomparable',1).Name
        [string].IsAssignableFrom('notatype')
        [int].GetMember('GetHashCode','notaflag')
        [datetimekind].GetEnumName('1')
        [datetimekind].GetEnumName($true)
        [datetimekind].GetEnumName(1.0)
        "#
        ),
        [
            boolean(true),
            number(0),
            boolean(true),
            number(0),
            text("Double"),
            text("System.String Substring(Int32)"),
            text("Char Chars [Int32]"),
            text("IComparable"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("ArgumentException"),
            Err("ArgumentException"),
            Err("ArgumentException"),
        ]
    );
}

#[test]
fn filters_modifiers_and_typed_attributes_preserve_reflection_contracts() {
    assert_eq!(
        events(
            r#"
 [string].GetMethod('ToString',[type]::EmptyTypes).ToString()
 [string].FindMembers(8,28,[type]::FilterName,'Sub*').Length
 [string].FindMembers(8,28,[type]::FilterNameIgnoreCase,'subsTRing').Length
 [string].FindMembers(8,28,[type]::FilterAttribute,16).Length
 [string].FindMembers(8,28,[type]::FilterName,123).Length
 [int].GetCustomAttributes([SerializableAttribute],$false).GetType().Name
 [int[]].GetMembers(60).Length
 [StringComparison].GetMembers(60).Length
 [int].GetMethod('CompareTo',[type[]]@([byte])).ToString()
 [string].GetMethod('Substring',[type[]]@([int]),@(-1))
 [int].GetMember('GetHashCode','Bad','Public,Instance')
 [dayofweek].GetEnumValues().Length
 [int].MakeFunctionPointerType([type[]]@([int]),$true).ToString()
 "#
        ),
        [
            text("System.String ToString()"),
            number(2),
            number(2),
            number(70),
            Err("InvalidFilterCriteriaException"),
            text("SerializableAttribute[]"),
            number(67),
            number(36),
            text("Int32 CompareTo(Int32)"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            number(7),
            text("System.Int32(System.Int32)")
        ]
    );
}

#[test]
fn type_casts_preserve_clr_diagnostics_and_array_storage_compatibility() {
    assert_eq!(
        events(
            r#"
        ([type]' StringComparison[ , ] ').FullName
        ([type]'System.int32, mscorlib').FullName
        ([type]'System.Uri, System.Private.Uri').FullName
        [type]'System.Int32, Fake.Assembly'
        [type]'notARealType'
        [type[]]@('int','bad')
        [type][StringComparison]::Ordinal
        [System.Type][Reflection.BindingFlags]::Public
        [type][TypeCode]::Int32
        [type]@([int])
        [uint[]].IsAssignableFrom([int[]])
        [int].MakeArrayType(1).IsAssignableFrom([uint[]])
        [int[]].IsAssignableFrom([int].MakeArrayType(1))
        [uint[][]].IsAssignableFrom([int[][]])
        [object[][]].IsAssignableFrom([int[][]])
        [object[]].IsAssignableFrom([int[][]])
        [object[]].IsAssignableFrom([int[]])
        [string].GetMethod('Substring',[type[]]@([int])).ToString()
        [string].Equals([object][string])
        "#
        ),
        [
            text("System.StringComparison[,]"),
            text("System.Int32"),
            text("System.Uri"),
            Err("InvalidCastFromStringToType"),
            Err("InvalidCastFromStringToType"),
            Err("InvalidCastFromStringToType"),
            Err("InvalidCastIConvertible"),
            Err("InvalidCastIConvertible"),
            Err("InvalidCastIConvertible"),
            Err("ConvertToFinalInvalidCastException"),
            boolean(true),
            boolean(true),
            boolean(false),
            boolean(true),
            boolean(false),
            boolean(true),
            boolean(false),
            text("System.String Substring(Int32)"),
            boolean(true),
        ]
    );
}

#[test]
fn generic_construction_checks_arguments_and_definition_constraints() {
    assert_eq!(
        events(
            r#"
        $d = [Nullable[int]].GetGenericTypeDefinition()
        $d.MakeGenericType([int]).Equals([Nullable[int]])
        $d.MakeGenericType([double]).GetNullableUnderlyingType().Name
        $d.MakeGenericType([string])
        $d.MakeGenericType([Nullable[int]])
        $d.MakeGenericType([void])
        $d.MakeGenericType([int].MakePointerType())
        $d.MakeGenericType([int].MakeByRefType())
        $d.MakeGenericType([int].MakeFunctionPointerType([type[]]@()))
        $d.MakeGenericType([type[]]@([int],[int]))
        $d.MakeGenericType($null)
        $d.MakeGenericType('unknown')
        $d=[int].GetInterface('System.Numerics.IAdditionOperators`3').GetGenericTypeDefinition()
        $d.MakeGenericType([int],[int],[int]).Name
        $d.MakeGenericType([int],[string],[int])
        "#
        ),
        [
            boolean(true),
            text("Double"),
            Err("ArgumentException"),
            Err("ArgumentException"),
            Err("ArgumentException"),
            Err("ArgumentException"),
            Err("ArgumentException"),
            Err("ArgumentException"),
            Err("ArgumentException"),
            Err("ArgumentNullException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            text("IAdditionOperators`3"),
            Err("ArgumentException"),
        ]
    );
}

#[test]
fn generic_assignability_respects_variance_and_value_type_invariance() {
    assert_eq!(
        events(
            r#"
        $d = [string].GetInterface('System.Collections.Generic.IEnumerable`1').GetGenericTypeDefinition()
        $d.MakeGenericType([object]).IsAssignableFrom([string[]])
        $d.MakeGenericType([object]).IsAssignableFrom([int[]])
        $d.MakeGenericType([string]).IsAssignableFrom([string[]])
        $d.MakeGenericType([object]).IsAssignableFrom([Collections.Generic.List[uri]])
        [Collections.Generic.IList[object]].IsAssignableFrom([Collections.Generic.List[string]])
        [Collections.Generic.IEnumerable[object]].IsAssignableFrom([Collections.Generic.IEnumerable[string]])
        [IComparable[string]].IsAssignableFrom([IComparable[object]])
        [IComparable[object]].IsAssignableFrom([IComparable[string]])
        [IComparable[int]].IsAssignableFrom([IComparable[object]])
        "#
        ),
        [
            boolean(true),
            boolean(false),
            boolean(true),
            boolean(true),
            boolean(false),
            boolean(true),
            boolean(true),
            boolean(false),
            boolean(false)
        ]
    );
    let mut source = String::from(
        "$d = [Collections.Generic.IEnumerable[string]].GetGenericTypeDefinition(); $a=[string]; $b=[object];",
    );
    for _ in 0..96 {
        source.push_str("$a=$d.MakeGenericType($a);$b=$d.MakeGenericType($b);");
    }
    source.push_str("$b.IsAssignableFrom($a);$a.IsAssignableFrom($b)");
    assert_eq!(events(&source), [boolean(true), boolean(false)]);
}

#[test]
fn module_scoped_tokens_and_compound_names_use_the_original_type() {
    assert_eq!(
        events(
            r#"
        $converter = [System.Runtime.Serialization.FormatterConverter]
        $converter.GetMemberWithSameMetadataDefinitionAs([uri].GetMethod('CheckSchemeName'))
        $converter.GetMemberWithSameMetadataDefinitionAs([uri].GetMethod('GetType')).Name
        [Collections.Generic.List[int]].GetMemberWithSameMetadataDefinitionAs([Collections.Generic.List[string]].GetMethod('Add')).Name
        [int[]].GetMemberWithSameMetadataDefinitionAs([string[]].GetMethod('Get')).Name
        [int[]].GetMemberWithSameMetadataDefinitionAs([uri[]].GetMethod('Get'))
        [ref].MakePointerType().Module.Name
        [uri].MakeByRefType().Module.Name
        [ref].MakeArrayType(2).Module.Name
        $t = [string].GetInterface('System.Collections.Generic.IEnumerable`1')
        $t.MakeArrayType().Name
        $t.MakePointerType().Name
        $t.MakeArrayType(2).MakeByRefType().Name
        [int[]].FindMembers(8,20,[type]::FilterAttribute,16).Length
        [int[]].FindMembers(8,22,[type]::FilterAttribute,6).Length
        [int[]].FindMembers(1,22,[type]::FilterAttribute,16).Length
        [int[]].FindMembers(1,22,[type]::FilterAttribute,6).Length
        "#
        ),
        [
            Err("ArgumentException"),
            text("GetType"),
            text("Add"),
            text("Get"),
            Err("ArgumentException"),
            text("System.Management.Automation.dll"),
            text("System.Private.Uri.dll"),
            text("System.Management.Automation.dll"),
            text("IEnumerable`1[]"),
            text("IEnumerable`1*"),
            text("IEnumerable`1[,]&"),
            number(0),
            number(3),
            number(0),
            number(1)
        ]
    );
}

#[test]
fn optional_calendars_expose_their_concrete_metadata() {
    assert_eq!(
        events(
            r#"
        [cultureinfo]::new('he-IL').OptionalCalendars[1].GetType().BaseType.Name
        [cultureinfo]::new('he-IL').OptionalCalendars[2].GetType().GetMethods().Length
        [cultureinfo]::new('ja-JP').OptionalCalendars[1].GetType().GetMethods().Length
        [cultureinfo]::new('ko-KR').OptionalCalendars[1].GetType().BaseType.Name
        [cultureinfo]::new('zh-TW').OptionalCalendars[1].GetType().BaseType.Name
        "#
        ),
        [
            text("Calendar"),
            number(50),
            number(48),
            text("Calendar"),
            text("Calendar")
        ]
    );
}

#[test]
fn vector_interfaces_and_closed_value_types_follow_clr_assignability() {
    assert_eq!(
        events(
            r#"
        $t = [Collections.Generic.IEnumerable[uint]]
        $t.IsAssignableFrom([int[]])
        $t.IsAssignableFrom([int[,]])
        $t.IsAssignableFrom([Collections.Generic.IEnumerable[int]])
        $t.IsAssignableFrom([Collections.Generic.List[int]])
        [Collections.Generic.IList[uint]].IsAssignableFrom([int[]])
        [Collections.Generic.IReadOnlyList[uint]].IsAssignableFrom([int[]])
        [ValueType].IsAssignableFrom([Nullable[double]])
        [Nullable[double]].BaseType.Name
        [Nullable[double]].MakePointerType().BaseType
        "#
        ),
        [
            boolean(true),
            boolean(false),
            boolean(false),
            boolean(false),
            boolean(true),
            boolean(true),
            boolean(true),
            text("ValueType"),
            Ok(Value::Null)
        ]
    );
}

#[test]
fn generic_definition_identity_and_open_compound_types() {
    assert_eq!(
        events(
            r#"
        $d = [Collections.Generic.List[int]].GetGenericTypeDefinition()
        $p = $d.GetGenericArguments()[0]
        $d.MakeGenericType($p).FullName
        $d.MakeGenericType($p).IsGenericTypeDefinition
        $d.MakeGenericType($p).Equals($d)
        $e = [Collections.Generic.IEnumerable[int]].GetGenericTypeDefinition()
        $g = $e.MakeGenericType($p)
        $g.IsGenericTypeDefinition
        $g.ContainsGenericParameters
        $g.ToString()
        $g.FullName
        $g.AssemblyQualifiedName
        $g.GetGenericArguments()[0].Equals($p)
        $g.MakeArrayType().ContainsGenericParameters
        $p.MakeByRefType().ContainsGenericParameters
        $p.MakePointerType().ContainsGenericParameters
        $p.MakeArrayType().Name
        $d.MakeArrayType().FullName
        $d.MakeGenericType($g).ContainsGenericParameters
        $d.MakeGenericType([uri]).MakeArrayType().ContainsGenericParameters
    "#
        ),
        [
            text("System.Collections.Generic.List`1"),
            boolean(true),
            boolean(true),
            boolean(false),
            boolean(true),
            text("System.Collections.Generic.IEnumerable`1[T]"),
            Ok(Value::Null),
            Ok(Value::Null),
            boolean(true),
            boolean(true),
            boolean(true),
            boolean(true),
            text("T[]"),
            text("System.Collections.Generic.List`1[]"),
            boolean(true),
            boolean(false)
        ]
    );
}

#[test]
fn runtime_generic_members_match_and_report_substituted_signatures() {
    assert_eq!(
        events(
            r#"
        $list=[Collections.Generic.List[uri]]
        $m=$list.GetMethod('Add',[type[]]@([uri]))
        $m.ToString()
        $m.DeclaringType.Equals($list)
        $m.ReflectedType.Equals($list)
        $list.GetMethod('Add',[type[]]@([string]))
        $list.GetDeclaredMethod('Add').ToString()
        $list.GetMethod('ToArray').ReturnType.FullName
        $list.GetMethod('GetEnumerator').ReturnType.ToString()
        $list.GetMethod('FindAll').ReturnType.Equals($list)
        $list.GetMethod('System.Collections.Generic.IEnumerable<T>.GetEnumerator',[Reflection.BindingFlags]'NonPublic, Instance').ToString()
        $list.GetMethod('get_Item').ReturnType.Equals([uri])
        $list.GetProperty('Item',[uri]).PropertyType.Equals([uri])
        $list.GetMember('Add')[0].ToString()
        $list.GetMethod('AddRange',[type[]]@([Collections.Generic.IEnumerable[uri]])).ToString()
        $list.GetConstructor([type[]]@([Collections.Generic.IEnumerable[uri]])).ToString()
        $list.GetMemberWithSameMetadataDefinitionAs([Collections.Generic.List[int]].GetMethod('Add')).ToString()
        [Collections.Generic.List[int]].GetMethod('Add').ToString()
        [Collections.Generic.List[Collections.Generic.List[uri]]].GetMethod('Add').ToString()
    "#
        ),
        [
            text("Void Add(System.Uri)"),
            boolean(true),
            boolean(true),
            Ok(Value::Null),
            text("Void Add(System.Uri)"),
            text("System.Uri[]"),
            text("System.Collections.Generic.List`1+Enumerator[System.Uri]"),
            boolean(true),
            text(
                "System.Collections.Generic.IEnumerator`1[System.Uri] System.Collections.Generic.IEnumerable<T>.GetEnumerator()"
            ),
            boolean(true),
            boolean(true),
            text("Void Add(System.Uri)"),
            text("Void AddRange(System.Collections.Generic.IEnumerable`1[System.Uri])"),
            text("Void .ctor(System.Collections.Generic.IEnumerable`1[System.Uri])"),
            text("Void Add(System.Uri)"),
            text("Void Add(Int32)"),
            text("Void Add(System.Collections.Generic.List`1[System.Uri])")
        ]
    );
}

#[test]
fn reflection_rejects_metadata_as_enum_values_and_concatenates_null_strings() {
    assert_eq!(
        events(
            r#"
        [TypeCode].GetEnumName([int].GetMethod('GetHashCode'))
        [TypeCode].GetEnumName(9)
        [TypeCode].GetEnumName([TypeCode]::Int32)
        [string].InvokeMember('Concat','InvokeMethod',$null,$null,@([NullString]::Value,'x'))
    "#
        ),
        [
            Err("ArgumentException"),
            text("Int32"),
            text("Int32"),
            text("x")
        ]
    );
}

#[test]
fn method_parameters_stay_open_after_substituting_the_receiver() {
    for arg in ["uri", "int"] {
        let script = r#"
            $result=[Collections.Generic.List[ARG]].GetMethod('ConvertAll').ReturnType
            $result.FullName
            $result.ContainsGenericParameters
            $result.ToString()
            $p=$result.GetGenericArguments()[0]
            $p.Name
            $p.IsGenericMethodParameter
            $p.IsGenericTypeParameter
            $p.GenericParameterPosition
            $p.DeclaringMethod.Name
        "#
        .replace("ARG", arg);
        assert_eq!(
            events(&script),
            [
                Ok(Value::Null),
                boolean(true),
                text("System.Collections.Generic.List`1[TOutput]"),
                text("TOutput"),
                boolean(true),
                boolean(false),
                number(0),
                text("ConvertAll")
            ]
        );
    }
}

#[test]
fn function_pointer_components_keep_their_types_and_calling_conventions() {
    assert_eq!(
        events(
            r#"
        $a=[int].MakeFunctionPointerType([type[]]@([string]),$true)
        $b=[int].MakeFunctionPointerType([type[]]@([string]),$false)
        $c=$a.MakeFunctionPointerType([type[]]@($a,$b))
        $c.GetFunctionPointerReturnType().IsUnmanagedFunctionPointer
        $c.GetFunctionPointerParameterTypes()[1].IsUnmanagedFunctionPointer
        $c.GetFunctionPointerParameterTypes().Length
        $c.ToString()
        $c.MakeArrayType().Name
        $c.MakePointerType().GetElementType().Equals($c)
        $a.Equals($b)
        $a.IsAssignableFrom($a)
        $c.IsFunctionPointer
        $c.IsUnmanagedFunctionPointer
        $h=@{}; $h[$a]=41; $h[$b]=42; $h.Count
        $h[[int].MakeFunctionPointerType([type[]]@([string]),$true)]
    "#
        ),
        [
            boolean(true),
            boolean(false),
            number(2),
            text(
                "System.Int32(System.String)(System.Int32(System.String), System.Int32(System.String))"
            ),
            text("[]"),
            boolean(true),
            boolean(false),
            boolean(true),
            boolean(true),
            boolean(false),
            number(2),
            number(41)
        ]
    );
}

#[test]
fn signatures_keep_array_assignability_and_generic_identity() {
    assert_eq!(
        events(
            r#"
        $r=[int].MakeFunctionPointerType([type[]]@([int])).MakeArrayType()
        [object].IsAssignableFrom($r)
        $r.IsAssignableTo([object])
        [array].IsAssignableFrom($r)
        $r.IsAssignableTo([array])
        $r.GetInterfaces()
        $t=[Collections.Generic.IAlternateEqualityComparer[string,string]]
        $d=$t.GetGenericTypeDefinition()
        $a=$d.MakeGenericType([string],[string])
        $a.Equals($t)
        $a.Name
        $a.ToString()
        $a.FullName.Length
        [string]$a
        $d.MakeGenericType($a,$a).GetGenericArguments()[1].Equals($t)
    "#
        ),
        [
            boolean(true),
            boolean(true),
            boolean(true),
            boolean(true),
            Err("ArgumentException"),
            boolean(true),
            text("IAlternateEqualityComparer`2"),
            text(
                "System.Collections.Generic.IAlternateEqualityComparer`2[System.String,System.String]"
            ),
            number(272),
            text("System.Collections.Generic.IAlternateEqualityComparer[string,string]"),
            boolean(true)
        ]
    );
}

#[test]
fn shared_type_array_covariance_checks_rank_and_element_kind() {
    let cases = [
        (
            "$t.MakeArrayType()",
            [true, true, false, false, false, false, true],
        ),
        (
            "$t.MakeArrayType(1)",
            [false, true, false, false, false, false, false],
        ),
        (
            "$t.MakeArrayType(2)",
            [false, false, true, false, false, false, false],
        ),
        (
            "$t.MakeArrayType().MakeArrayType()",
            [true, true, false, true, true, false, true],
        ),
        ("$p.MakeArrayType()", [false; 7]),
        (
            "$p.MakeArrayType().MakeArrayType()",
            [true, true, false, false, true, false, true],
        ),
    ];
    let targets = [
        "[object[]]",
        "[object].MakeArrayType(1)",
        "[object[,]]",
        "[object[][]]",
        "[array[]]",
        "[string[]]",
        "[Collections.Generic.IEnumerable[object]]",
    ];
    for (source, expected) in cases {
        let mut script = format!(
            "$t=[Collections.Generic.IAlternateEqualityComparer[string,string]]; $p=[int].MakeFunctionPointerType([type[]]@()); $a={source};"
        );
        for t in targets {
            script.push_str(&format!(
                "$b={t}; $b.IsAssignableFrom($a); $a.IsAssignableTo($b);"
            ));
        }
        let outputs = expected
            .into_iter()
            .flat_map(|b| [boolean(b), boolean(b)])
            .collect::<Vec<_>>();
        assert_eq!(events(&script), outputs, "{source}");
    }
}

#[test]
fn vectors_implement_interfaces_closed_over_shared_elements() {
    assert_eq!(
        events(
            r#"
        $t=[Collections.Generic.IAlternateEqualityComparer[string,string]]
        $d=[Collections.Generic.IEnumerable[string]].GetGenericTypeDefinition()
        $a=$t.MakeArrayType()
        $b=$d.MakeGenericType($t)
        $a.IsAssignableTo($b)
        $b.IsAssignableFrom($a)
        $t.MakeArrayType(1).IsAssignableTo($b)
        $t.MakeArrayType(2).IsAssignableTo($b)
        $a.IsAssignableTo($t.MakeArrayType(1))
        $t.MakeArrayType(1).IsAssignableTo($a)
    "#
        ),
        [true, true, false, false, true, false].map(boolean)
    );
}

#[test]
fn shared_generic_interfaces_preserve_closed_arguments() {
    assert_eq!(
        events(
            r#"
        $arg=[Collections.Generic.IAlternateEqualityComparer[string,string]]
        $t=[Collections.Generic.List[Collections.Generic.IAlternateEqualityComparer[string,string]]]
        $interfaces=$t.GetInterfaces()
        $interfaces.Length
        $interfaces[0].GetGenericArguments()[0].Equals($arg)
        $interfaces[2].ContainsGenericParameters
        $t.GetInterface('IEnumerable`1').Equals($interfaces[2])
        $t.GetInterface('System.Collections.Generic.IList`1').Equals($interfaces[0])
        $t.GetInterface('ienumerable`1',$true).GetGenericArguments()[0].Equals($arg)
        $t.MakeArrayType().GetInterface('IList`1').GetGenericArguments()[0].Equals($t)
        "#
        ),
        [
            number(8),
            boolean(true),
            boolean(false),
            boolean(true),
            boolean(true),
            boolean(true),
            boolean(true),
        ]
    );
}

#[test]
fn shared_generic_assignability_includes_implemented_interfaces() {
    assert_eq!(
        events(
            r#"
        $t=[Collections.Generic.List[Collections.Generic.IAlternateEqualityComparer[string,string]]]
        $i=[Collections.Generic.IEnumerable[Collections.Generic.IAlternateEqualityComparer[string,string]]]
        [Collections.IEnumerable].IsAssignableFrom($t)
        $t.IsAssignableTo([Collections.IEnumerable])
        $i.IsAssignableFrom($t)
        $t.IsAssignableTo($i)
        [Collections.Generic.IEnumerable[object]].IsAssignableFrom($t)
        [Collections.Generic.IList[object]].IsAssignableFrom($t)
        $i.GetGenericTypeDefinition().IsAssignableFrom($t)
        $t.IsSubclassOf([Collections.IEnumerable])
        $t.IsAssignableFrom($i)
        $i.MakePointerType().IsAssignableFrom($t.MakePointerType())
        $i.MakeArrayType().IsAssignableFrom($t.MakeArrayType())
        "#
        ),
        [
            true, true, true, true, true, false, false, false, false, true, true
        ]
        .map(boolean)
    );
}

#[test]
fn reflecting_interfaces_keeps_deep_argument_graphs_shared() {
    let source = format!(
        "$d=[Collections.Generic.IAlternateEqualityComparer[string,string]].GetGenericTypeDefinition(); $arg=[string]; {}
         $t=[Collections.Generic.List[string]].GetGenericTypeDefinition().MakeGenericType($arg);
         $i=$t.GetInterface('IEnumerable`1');
         $i.GetGenericArguments()[0].Equals($arg); $i.IsAssignableFrom($t); $t.GetInterfaces()[2].Equals($i);
         $map=$t.GetInterfaceMap($i); $map.TargetType.Equals($t); $map.InterfaceType.Equals($i);
         $map.TargetMethods[0].DeclaringType.Equals($t);
         $map.InterfaceMethods[0].ReturnType.GetGenericArguments()[0].Equals($arg);
         $map.InterfaceMethods[0].Name.Equals('GetEnumerator')",
        "$arg=$d.MakeGenericType($arg,$arg);".repeat(14)
    );
    let mut session = Session::default();
    session.set_execution_limits(pwsh_engine::ExecutionLimits {
        heap_bytes: Some(32_768),
        string_units: Some(1024),
        ..Default::default()
    });
    let mut results = Vec::new();
    let flow = pwsh_engine::run(&mut session, &source, |record| {
        results.push(record.value().clone());
        Continue(())
    })
    .unwrap();
    assert_eq!(flow, Continue(()));
    assert_eq!(results, [true; 8].map(Value::Boolean));
}

#[test]
fn shared_interface_maps_keep_the_closed_owner_and_method_tokens() {
    assert_eq!(
        events(
            r#"
        $t=[Collections.Generic.List[Collections.Generic.IAlternateEqualityComparer[string,string]]]
        $i=$t.GetInterface('IEnumerable`1')
        $m=$t.GetInterfaceMap($i)
        $m.GetType().Name
        $m.TargetType.Equals($t)
        $m.InterfaceType.Equals($i)
        $m.TargetMethods[0].Name
        $m.InterfaceMethods[0].Name
        $m.TargetMethods[0].DeclaringType.Equals($t)
        $m.InterfaceMethods[0].ToString()
        $t.IsSubclassOf($i)
        $t.IsSubclassOf($t)
        "#
        ),
        [
            text("InterfaceMapping"),
            boolean(true),
            boolean(true),
            text("System.Collections.Generic.IEnumerable<T>.GetEnumerator"),
            text("GetEnumerator"),
            boolean(true),
            text(
                "System.Collections.Generic.IEnumerator`1[System.Collections.Generic.IAlternateEqualityComparer`2[System.String,System.String]] GetEnumerator()"
            ),
            boolean(false),
            boolean(false),
        ]
    );
}

#[test]
fn shared_modifiers_distinguish_vector_rank_one_and_terminal_by_ref() {
    assert_eq!(
        events(
            r#"
        $t = [Collections.Generic.IAlternateEqualityComparer[string,string]]
        $v = $t.MakeArrayType()
        $a = $t.MakeArrayType(1)
        $v.IsSZArray
        $a.IsVariableBoundArray
        $a.GetArrayRank()
        $a.Equals($v)
        $a.IsAssignableFrom($v)
        $v.IsAssignableFrom($a)
        $t.MakeArrayType(2).GetMethod('Address').ReturnType.Equals($t.MakeByRefType())
        $p = [int].MakeFunctionPointerType([type[]]@([string]), $true)
        $r = $p.MakePointerType().MakeArrayType(32).MakeByRefType()
        $r.IsByRef
        $r.GetElementType().GetArrayRank()
        $r.GetElementType().GetElementType().IsPointer
        $r.GetElementType().GetElementType().GetElementType().IsUnmanagedFunctionPointer
        $t.MakeArrayType(0)
        $p.MakeArrayType(33)
        $r.MakeArrayType()
        $r.MakePointerType()
        $r.MakeByRefType()
        "#
        ),
        [
            boolean(true),
            boolean(true),
            number(1),
            boolean(false),
            boolean(true),
            boolean(false),
            boolean(true),
            boolean(true),
            number(32),
            boolean(true),
            boolean(true),
            Err("IndexOutOfRangeException"),
            Err("TypeLoadException"),
            Err("TypeLoadException"),
            Err("TypeLoadException"),
            Err("TypeLoadException"),
        ]
    );
}

#[test]
fn function_pointer_arrays_retain_the_return_module_for_synthetic_members() {
    assert_eq!(
        events(
            r#"
        $p = [System.Uri].MakeFunctionPointerType(@())
        $w = $p.MakeArrayType(2)
        $w.Assembly.FullName.Equals([System.Uri].Assembly.FullName)
        $w.Module.Name
        $w.HasSameMetadataDefinitionAs([System.Uri[]])
        $w.HasSameMetadataDefinitionAs([int[]])
        $get = $w.GetMethod('Get')
        [int].MakeArrayType(2).GetMemberWithSameMetadataDefinitionAs($get)
        [System.Uri].MakeArrayType(2).GetMemberWithSameMetadataDefinitionAs($get).Name
        "#
        ),
        [
            boolean(true),
            text("System.Private.Uri.dll"),
            boolean(true),
            boolean(false),
            Err("ArgumentException"),
            text("Get"),
        ]
    );
}

#[test]
fn nested_type_arguments_keep_their_identity_across_reflection_boundaries() {
    assert_eq!(
        events(
            r#"
        $x = [Collections.Generic.List[uri]]
        $callback = $x.MakeFunctionPointerType(@($x))
        $callback.GetFunctionPointerReturnType().Equals($x)
        $callback.GetFunctionPointerParameterTypes()[0].Equals($x)
        $pair = [Collections.Generic.IAlternateEqualityComparer[string,string]].GetGenericTypeDefinition().MakeGenericType($x,$x)
        $pair.GetGenericArguments()[0].Equals($x)
        $pair.GetGenericArguments()[1].GetGenericArguments()[0].Equals([uri])
        $x.MakeArrayType().GetElementType().Equals($x)
        "#
        ),
        vec![boolean(true); 5]
    );
}

#[test]
fn literal_array_shapes_check_the_innermost_element() {
    assert_eq!(
        events(
            r#"
        [void[]]
        [System.Void[,][]]
        [Collections.Generic.List[void[]]]
        [int].MakeFunctionPointerType(@([void[]]))
        [void].MakePointerType().MakeArrayType().ToString()
        [int[,][]].GetElementType().GetArrayRank()
        [Collections.Generic.List[uri][,][]].GetElementType().GetArrayRank()
        "#
        ),
        [
            Err("System.TypeLoadException"),
            Err("System.TypeLoadException"),
            Err("System.TypeLoadException"),
            Err("System.TypeLoadException"),
            text("System.Void*[]"),
            number(2),
            number(2)
        ]
    );
}

#[test]
fn bigint_modifiers_keep_the_numerics_assembly() {
    assert_eq!(
        events(
            r#"
        [bigint[]].Equals([bigint].MakeArrayType())
        [bigint].MakePointerType().ToString()
        [bigint].MakeFunctionPointerType(@([bigint[]])).Module.Name
        [bigint[]].Module.Name
        "#
        ),
        [
            boolean(true),
            text("System.Numerics.BigInteger*"),
            text("System.Runtime.Numerics.dll"),
            text("System.Runtime.Numerics.dll")
        ]
    );
}

#[test]
fn string_type_conversion_rejects_malformed_array_suffixes() {
    assert_eq!(
        events(
            r#"
        [type]'int[*]'
        [type]'int[bogus]'
        [type]'int[,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,,]'
        [type]'int[&]'
        [type]'int[[]]'
        [type]'void[]'
        ([type]'int [ , ]').GetArrayRank()
        "#
        ),
        [
            Err("InvalidCastFromStringToType"),
            Err("InvalidCastFromStringToType"),
            Err("InvalidCastFromStringToType"),
            Err("InvalidCastFromStringToType"),
            Err("InvalidCastFromStringToType"),
            Err("InvalidCastFromStringToType"),
            number(2)
        ]
    );
}

#[test]
fn inherited_generic_interfaces_equal_the_interned_literal() {
    assert_eq!(
        events(
            r#"
    $i=[Collections.Generic.List[char]].GetInterface('IEnumerable`1')
    $j=[Collections.Generic.IEnumerable[char]]
    $i.Equals($j)
    $j.Equals($i)
    $i.IsEquivalentTo($j)
    $i.MakeArrayType().Equals($j.MakeArrayType())
    [Collections.Generic.List[int]].GetGenericTypeDefinition().MakeGenericType($i).Equals([Collections.Generic.List[Collections.Generic.IEnumerable[char]]])
    $i.IsAssignableTo($j)
    "#
        ),
        vec![boolean(true); 6]
    );
}

#[test]
fn arrays_expose_generic_interfaces_but_reject_their_interface_maps() {
    assert_eq!(
        events(
            r#"
    $a=[int[]]
    $a.GetInterfaceMap($a.GetInterface('IEnumerable`1'))
    $a.GetInterfaceMap([Collections.IEnumerable]).InterfaceType.Equals([Collections.IEnumerable])
    $b=[Collections.Generic.IAlternateEqualityComparer[uri,string]].MakeArrayType()
    $b.GetInterfaceMap($b.GetInterface('IEnumerable`1'))
    "#
        ),
        [
            Err("ArgumentException"),
            boolean(true),
            Err("ArgumentException")
        ]
    );
}

#[test]
fn shared_contravariant_siblings_are_checked_once_per_ordered_pair() {
    // All three contravariant slots repeat the same child. Without
    // memoization the successful direction needs 3^40 comparisons.
    let source=format!(r#"
        $d=[Func[string,string,string,object]].GetGenericTypeDefinition()
        $d.IsGenericTypeDefinition
        $d.GetGenericArguments().Length -eq 4
        $a=[string]
        $b=[object]
        {}
        $a.IsAssignableTo($b)
        $b.IsAssignableTo($a)
        $b.IsAssignableFrom($a)
        $a.TypeHandle.Equals($b.TypeHandle)
        $b.TypeHandle.Equals($b.TypeHandle)
    "#, "$next=$d.MakeGenericType($b,$b,$b,[object]);$b=$d.MakeGenericType($a,$a,$a,[object]);$a=$next;".repeat(40));
    assert_eq!(
        events(&source),
        [true, true, true, false, true, false, true].map(boolean)
    );
}

#[test]
fn type_handles_retain_arguments_modifiers_and_calling_conventions() {
    assert_eq!(
        events(
            r#"
        $a=[Collections.Generic.IAlternateEqualityComparer[string,string]]
        $b=[Collections.Generic.IAlternateEqualityComparer[int,int]]
        $a.TypeHandle.Equals($b.TypeHandle)
        $a.TypeHandle.Equals($a.get_TypeHandle())
        $a.MakeArrayType().TypeHandle.Equals($b.MakeArrayType().TypeHandle)
        $a.TypeHandle.Equals($a.MakeArrayType().TypeHandle)
        $p=[int].MakeFunctionPointerType(@(),$true)
        $q=[int].MakeFunctionPointerType(@(),$false)
        $p.TypeHandle.Equals($q.TypeHandle)
        $p.TypeHandle.Equals([int].MakeFunctionPointerType(@(),$true).TypeHandle)
        $p.TypeHandle.ToString()
    "#
        ),
        [
            boolean(false),
            boolean(true),
            boolean(false),
            boolean(false),
            boolean(false),
            boolean(true),
            text("System.RuntimeTypeHandle")
        ]
    );
}

#[test]
fn variance_stops_at_a_pointer_used_as_an_element() {
    assert_eq!(
        events(
            r#"
        $a=[Func[string,string,string,uri]]
        $b=[Func[string,string,string,object]]
        $x=$a.MakePointerType()
        $y=$b.MakePointerType()
        $x.IsAssignableTo($y)
        $x.MakeArrayType().IsAssignableTo($y.MakeArrayType())
        $x.MakePointerType().IsAssignableTo($y.MakePointerType())
        $x.MakeByRefType().IsAssignableTo($y.MakeByRefType())
        $a.MakeArrayType().MakePointerType().IsAssignableTo($b.MakeArrayType().MakePointerType())
        $x.MakeArrayType().IsAssignableTo($x.MakeArrayType())
        $x.MakeArrayType().IsAssignableTo($x.MakeArrayType(1))
        $v=$a.MakeArrayType().MakePointerType()
        $r=$a.MakeArrayType(1).MakePointerType()
        $v.MakeArrayType().IsAssignableTo($r.MakeArrayType())
        $v.MakeByRefType().IsAssignableTo($r.MakeByRefType())
    "#
        ),
        [true, false, false, false, true, true, true, false, false].map(boolean)
    )
}

#[test]
fn type_handle_owners_are_private_to_the_handle() {
    assert_eq!(
        events(
            r#"
        $a=[Func[string,string,string,uri]].TypeHandle
        $b=[int].TypeHandle
        $null -eq $a.ReflectedType
        $null -eq $a.TargetType
        $null -eq $b.ReflectedType
        $null -eq $b.TargetType
    "#
        ),
        vec![boolean(true); 4]
    );
}

#[test]
fn member_signatures_supply_complete_definition_tables_and_maps() {
    assert_eq!(
        events(
            r#"
        $t=[System.Action[int]]
        $t.GetMethods().Length
        $t.GetMethod('Invoke').ToString()
        $t.GetMethod('Invoke',[type[]]@([int])).ToString()
        $t.GetMethod('Invoke',[type[]]@([string])) -eq $null
        $t.GetMethod('Clone').DeclaringType.FullName
        $t.GetMethod('Clone').ReflectedType.Equals($t)
        $t.DeclaredMethods.Count
        $m=$t.GetInterfaceMap([System.ICloneable])
        $m.TargetMethods.Count
        $m.TargetMethods[0].Name
        $m.TargetMethods[0].ReflectedType.Equals($t)
        $m.TargetMethods[0].DeclaringType.FullName
        $m.InterfaceMethods[0].Name
        $p=[System.Collections.Generic.KeyValuePair[string,int]]
        $p.GetProperty('Key').ToString()
        $p.GetProperty('Key').PropertyType.Equals([string])
        $p.GetProperty('Value').PropertyType.Equals([int])
        $p.DeclaredProperties.Count
        $p.GetMethod('get_Value').ReturnType.Equals([int])
        "#
        ),
        [
            number(14),
            text("Void Invoke(Int32)"),
            text("Void Invoke(Int32)"),
            boolean(true),
            text("System.Delegate"),
            boolean(true),
            number(3),
            number(1),
            text("Clone"),
            boolean(true),
            text("System.Delegate"),
            text("Clone"),
            text("System.String Key"),
            boolean(true),
            boolean(true),
            number(2),
            boolean(true),
        ]
    );
}
