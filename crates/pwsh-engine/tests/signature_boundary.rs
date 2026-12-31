//! PowerShell 7.7.1 probes for conversion to and from System.Type[].
use pwsh_engine::run_with_streams;
use pwsh_runtime::Session;
use pwsh_runtime::Value;
use std::ops::ControlFlow::Continue;

fn records(source: &str) -> Vec<Result<Value, &'static str>> {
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

#[test]
fn function_pointer_arguments_convert_before_validation() {
    assert_eq!(
        records(
            r#"
            [void].MakeFunctionPointerType($null).ToString()
            [int].MakeFunctionPointerType('string').ToString()
            [int].MakeFunctionPointerType(@('string', [int], 'byte[]')).ToString()
            [int].MakeFunctionPointerType(@($null))
            [int].MakeFunctionPointerType('void')
            [int].MakeFunctionPointerType('unknown')
            [int].MakeFunctionPointerType(@([int], 1))
            [int].MakeFunctionPointerType(@([int], @{}))
            [int].MakeFunctionPointerType(@($null, 'unknown'))
            $d=[Nullable[int]].GetGenericTypeDefinition()
            [int].MakeFunctionPointerType(@($d))
            $d.MakeFunctionPointerType(@())
            "#
        ),
        [
            Ok(Value::String("System.Void()".into())),
            Ok(Value::String("System.Int32(System.String)".into())),
            Ok(Value::String(
                "System.Int32(System.String, System.Int32, System.Byte[])".into()
            )),
            Err("ArgumentNullException"),
            Err("ArgumentException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("ArgumentException"),
            Err("InvalidOperationException"),
        ]
    );
}

#[test]
fn scalar_char_and_enum_bind_to_the_type_array_length_constructor() {
    assert_eq!(
        records(
            r#"
            [int].MakeFunctionPointerType([char]0).GetFunctionPointerParameterTypes().Length
            [int].MakeFunctionPointerType([DayOfWeek]::Sunday).GetFunctionPointerParameterTypes().Length
            [int].MakeFunctionPointerType([char]1)
            [int].MakeFunctionPointerType([DayOfWeek]::Monday)
            [int].MakeFunctionPointerType($false)
            "#
        ),
        [
            Ok(Value::Int32(0)),
            Ok(Value::Int32(0)),
            Err("ArgumentNullException"),
            Err("ArgumentNullException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
        ]
    );
}

#[test]
fn generic_arguments_distinguish_bad_conversions_from_invalid_types() {
    assert_eq!(
        records(
            r#"
            $d=[Collections.Generic.IAlternateEqualityComparer[string,string]].GetGenericTypeDefinition()
            $d.MakeGenericType('string', $null)
            $d.MakeGenericType(@('string', 'unknown'))
            $d.MakeGenericType(@('string', @{}))
            $d.MakeGenericType('int', 1)
            $d.MakeGenericType([int].MakeFunctionPointerType(@()), 'int')
            "#
        ),
        [
            Err("ArgumentNullException"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("MethodArgumentConversionInvalidCastArgument"),
            Err("ArgumentException"),
        ]
    );
}

#[test]
fn type_array_conversion_reports_the_invalid_element() {
    for (receiver, method, parameter) in [
        ("[int]", "MakeFunctionPointerType", "parameterTypes"),
        (
            "[Collections.Generic.IAlternateEqualityComparer[string,string]].GetGenericTypeDefinition()",
            "MakeGenericType",
            "typeArguments",
        ),
    ] {
        let source = format!("{receiver}.{method}(@('string', 'unknown'))");
        let mut session = Session::default();
        let error = pwsh_engine::run(&mut session, &source, |_| panic!("{source}")).unwrap_err();
        let (id, message) = error.stream_record().unwrap();
        assert_eq!(id, "MethodArgumentConversionInvalidCastArgument");
        assert_eq!(
            message,
            format!(
                r#"Cannot convert argument "{parameter}", with value: "System.Object[]", for "{method}" to type "System.Type[]": "Cannot convert the "unknown" value of type "System.String" to type "System.Type".""#
            )
        );
    }
}

#[test]
fn signatures_display_generic_parameter_names_and_keep_their_identity() {
    assert_eq!(
        records(
            r#"
            $d=[Collections.Generic.IAlternateEqualityComparer[string,string]].GetGenericTypeDefinition()
            $a=$d.GetGenericArguments()[0]
            $p=[int].MakeFunctionPointerType(@($a))
            $p.ToString()
            $p.GetFunctionPointerParameterTypes()[0].Equals($a)
            $a.MakeFunctionPointerType(@([int])).ToString()
            $d.MakeGenericType($a,'int').ToString()
            $list=[Collections.Generic.List[int]].GetGenericTypeDefinition()
            $seq=[Collections.Generic.IEnumerable[int]].GetGenericTypeDefinition()
            $left=[int].MakeFunctionPointerType($list.GetGenericArguments())
            $right=[int].MakeFunctionPointerType($seq.GetGenericArguments())
            $left.ToString().Equals($right.ToString())
            $left.Equals($right)
            "#
        ),
        [
            Ok(Value::String("System.Int32(TAlternate)".into())),
            Ok(Value::Boolean(true)),
            Ok(Value::String("TAlternate(System.Int32)".into())),
            Ok(Value::String(
                "System.Collections.Generic.IAlternateEqualityComparer`2[TAlternate,System.Int32]"
                    .into()
            )),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(false)),
        ]
    );
}

#[test]
fn shared_generic_types_and_function_pointers_round_trip_as_types() {
    assert_eq!(
        records(
            r#"
            $name='Collections.Generic.IAlternateEqualityComparer[string,string]'
            $t=[type]$name
            $d=$t.GetGenericTypeDefinition()
            $g=$d.MakeGenericType($name, 'int')
            $g.GetGenericArguments()[0].Equals($t)
            $g.GenericTypeArguments[1].Equals([int])
            $pair=$d.MakeGenericType($g, $g)
            $p=$pair.MakeFunctionPointerType(@($name, $g, $pair), $true)
            $p.GetFunctionPointerReturnType().Equals($pair)
            $params=$p.GetFunctionPointerParameterTypes()
            $params.GetType().Equals([type[]])
            $params[0].Equals($t)
            $params[2].GetGenericArguments()[1].Equals($params[1])
            $pair.MakeFunctionPointerType($params, $true).Equals($p)
            $outer=$d.MakeGenericType(@($p.MakeArrayType(), $pair))
            $args2=$outer.GetGenericArguments()
            $args2[0].GetElementType().IsUnmanagedFunctionPointer
            $args2[0].GetElementType().Equals($p)
            $d.MakeGenericType($args2).Equals($outer)
            "#
        ),
        vec![Ok(Value::Boolean(true)); 10]
    );
}

#[test]
fn function_pointer_arrays_use_the_return_assembly_and_preserve_open_parameters() {
    assert_eq!(
        records(
            r#"
            $d=[Collections.Generic.List[int]].GetGenericTypeDefinition()
            $p=[uri].MakeFunctionPointerType([type[]]@([int]))
            $p=$p.MakeFunctionPointerType([type[]]@([string]))
            $g=$d.MakeGenericType($p.MakeArrayType())
            $expected=$d.FullName + '[[System.Uri(System.Int32)(System.String)[], ' + [uri].Assembly.FullName + ']]'
            $g.FullName.Equals($expected)
            $g.GetInterfaces()[0].GetGenericArguments()[0].GetElementType().Equals($p)
            $a=[int].MakeFunctionPointerType($d.GetGenericArguments())
            $h=$d.MakeGenericType($a.MakeArrayType())
            $h.ContainsGenericParameters
            $null -eq $h.FullName
            $other=[Collections.Generic.IAlternateEqualityComparer[string,string]].GetGenericTypeDefinition()
            $open=$d.MakeGenericType($other.GetGenericArguments()[0])
            [int].MakeFunctionPointerType($open).ContainsGenericParameters
            "#
        ),
        vec![Ok(Value::Boolean(true)); 5]
    );
}

#[test]
fn wrapping_shared_function_pointer_arrays_never_requires_the_display_name() {
    let source = format!(
        "$d=[Collections.Generic.List[int]].GetGenericTypeDefinition(); $p=[int]; {}
         $g=$d.MakeGenericType($p.MakeArrayType());
         $i=$g.GetInterfaces()[0];
         $i.IsAssignableFrom($g);
         $i.GetGenericArguments()[0].GetElementType().Equals($p)",
        "$p=$p.MakeFunctionPointerType([type[]]@($p,$p));".repeat(64)
    );
    let mut session = Session::default();
    session.set_execution_limits(pwsh_engine::ExecutionLimits {
        string_units: Some(0),
        ..Default::default()
    });
    let mut results = Vec::new();
    let flow = pwsh_engine::run(&mut session, &source, |record| {
        results.push(record.value().clone());
        Continue(())
    })
    .unwrap();
    assert_eq!(flow, Continue(()));
    assert_eq!(results, [Value::Boolean(true), Value::Boolean(true)]);
}

#[test]
fn shared_type_comparisons_bind_string_operands_before_reflection() {
    assert_eq!(
        records(
            r#"
            $name='Collections.Generic.IAlternateEqualityComparer[string,string]'
            $t=[type]$name
            $t.IsEquivalentTo($name)
            $t.IsAssignableFrom($name)
            $t.IsAssignableFrom('Collections.Generic.IAlternateEqualityComparer[int,string]')
            $t.IsAssignableFrom($null)
            $t.IsAssignableFrom('unknown')
            "#
        ),
        [
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(false)),
            Err("MethodArgumentConversionInvalidCastArgument"),
        ]
    );
}

#[test]
fn pointer_array_interface_enumeration_distinguishes_getters_from_properties() {
    assert_eq!(
        records(
            r#"
            $a = [int].MakeFunctionPointerType(@()).MakeArrayType()
            $null -eq $a.ImplementedInterfaces
            $a.get_ImplementedInterfaces()
            $a.GetInterfaces()
            $a.GetInterface('IEnumerable')
            $a.GetInterface('ilist`1', $true)
            $a.MakeArrayType().ImplementedInterfaces[-1].GetGenericArguments()[0].Equals($a)
            "#
        ),
        [
            Ok(Value::Boolean(true)),
            Err("ArgumentException"),
            Err("ArgumentException"),
            Err("ArgumentException"),
            Err("ArgumentException"),
            Ok(Value::Boolean(true)),
        ]
    );
}
