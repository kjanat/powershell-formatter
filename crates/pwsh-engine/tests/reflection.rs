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
