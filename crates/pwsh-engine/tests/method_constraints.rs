//! Method generic parameters are open CLR types carrying their own constraints.
//! These reflection probes are checked against the pinned PowerShell 7.7.1.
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
fn nullable_requires_a_non_nullable_value_constraint_on_the_method_parameter() {
    assert_eq!(
        records(
            r#"
        $d=[Nullable[int]].GetGenericTypeDefinition()
        $e=[enum].GetMethod('GetValues',[type[]]@()).ReturnType.GetElementType()
        $e.Name
        $e.IsGenericMethodParameter
        $d.MakeGenericType($e).ToString()
        $d.MakeGenericType($e).GetGenericArguments()[0].Equals($e)
        $i=[single].GetMethod('ConvertToInteger').ReturnType
        $d.MakeGenericType($i)
    "#
        ),
        [
            Ok(Value::String("TEnum".into())),
            Ok(Value::Boolean(true)),
            Ok(Value::String("System.Nullable`1[TEnum]".into())),
            Ok(Value::Boolean(true)),
            Err("ArgumentException"),
        ]
    );
}

#[test]
fn self_constraints_include_inherited_interfaces_but_exclude_stronger_requirements() {
    assert_eq!(
        records(
            r#"
        $i=[single].GetMethod('ConvertToInteger').ReturnType
        $i.Name
        $i.IsGenericMethodParameter
        $b=[int].GetInterface('INumberBase`1').GetGenericTypeDefinition()
        $number=[int].GetInterface('INumber`1').GetGenericTypeDefinition()
        $p=$number.GetGenericArguments()[0]
        $b.MakeGenericType($p).GetGenericArguments()[0].Equals($p)
        $b.MakeGenericType($i).GetGenericArguments()[0].Equals($i)
        $bit=[int].GetInterface('IBinaryInteger`1').GetGenericTypeDefinition()
        $bit.MakeGenericType($i).GetGenericArguments()[0].Equals($i)
        $bit.MakeGenericType($p)
    "#
        ),
        [
            Ok(Value::String("TInteger".into())),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Err("ArgumentException"),
        ]
    );
}

#[test]
fn nested_open_applications_retain_the_method_parameter_of_a_constructed_receiver() {
    assert_eq!(
        records(
            r#"
        $list=[Collections.Generic.List[int]]
        $t=$list.GetMethod('ConvertAll').ReturnType.GetGenericArguments()[0]
        $def=$list.GetGenericTypeDefinition()
        $open=$def.MakeGenericType($t)
        $outer=$def.MakeGenericType($open)
        $outer.ToString()
        $outer.ContainsGenericParameters
        $null -eq $outer.FullName
        $outer.GetGenericArguments()[0].GetGenericArguments()[0].Equals($t)
        $outer.GetGenericArguments()[0].GetGenericArguments()[0].DeclaringMethod.Name
    "#
        ),
        [
            Ok(Value::String(
                "System.Collections.Generic.List`1[System.Collections.Generic.List`1[TOutput]]"
                    .into()
            )),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Ok(Value::String("ConvertAll".into())),
        ]
    );
}

#[test]
fn inherited_comparison_requires_the_original_operand_and_boolean_result() {
    assert_eq!(
        records(
            r#"
            $i=[single].GetMethod('ConvertToInteger').ReturnType
            $number=[int].GetInterface('INumber`1').GetGenericTypeDefinition()
            $p=$number.GetGenericArguments()[0]
            $comp=[int].GetInterface('IComparisonOperators`3').GetGenericTypeDefinition()
            $comp.MakeGenericType($i,$i,[bool]).ToString()
            $comp.MakeGenericType($p,$p,[bool]).ToString()
            $comp.MakeGenericType($i,$p,[bool])
            $comp.MakeGenericType($i,$i,[int])
        "#
        ),
        [
            Ok(Value::String(
                "System.Numerics.IComparisonOperators`3[TInteger,TInteger,System.Boolean]".into()
            )),
            Ok(Value::String(
                "System.Numerics.IComparisonOperators`3[TSelf,TSelf,System.Boolean]".into()
            )),
            Err("ArgumentException"),
            Err("ArgumentException"),
        ]
    );
}

#[test]
fn method_parameter_metadata_tracks_clr_flags_constraint_order_and_open_identity() {
    assert_eq!(
        records(
            r#"
            $e=[enum].GetMethod('GetValues',[type[]]@()).ReturnType.GetElementType()
            $e.GenericParameterAttributes.ToString()
            $e.get_GenericParameterAttributes().Equals($e.GenericParameterAttributes)
            $e.IsValueType
            $e.IsClass
            $e.BaseType.Equals([ValueType])
            $constraints=$e.GetGenericParameterConstraints()
            $constraints.Length
            $constraints[0].Equals([enum])
            $constraints[1].Equals([ValueType])
            $i=[single].GetMethod('ConvertToInteger').ReturnType
            $i.GenericParameterAttributes.ToString()
            $i.IsValueType
            $i.IsClass
            $i.BaseType.Equals([object])
            $c=$i.GetGenericParameterConstraints()
            $c.Length
            $c[0].ToString()
            $c[0].GetGenericArguments()[0].Equals($i)
            $t=[Collections.Generic.List[int]].GetMethod('ConvertAll').ReturnType.GetGenericArguments()[0]
            $t.GetGenericParameterConstraints().Length
        "#
        ),
        [
            Ok(Value::String(
                "NotNullableValueTypeConstraint, DefaultConstructorConstraint".into()
            )),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(2)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Ok(Value::String("None".into())),
            Ok(Value::Boolean(false)),
            Ok(Value::Boolean(true)),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(1)),
            Ok(Value::String(
                "System.Numerics.IBinaryInteger`1[TInteger]".into()
            )),
            Ok(Value::Boolean(true)),
            Ok(Value::Int32(0)),
        ]
    );
}

#[test]
fn delegate_parameters_retain_their_class_constraint_and_interfaces() {
    for source in ["$t", "$t.GetGenericTypeDefinition()"] {
        assert_eq!(
            records(&format!(
                r#"
            $t=[Delegate].GetMethod('EnumerateInvocationList').ReturnType
            $p={source}.GetGenericArguments()[0]
            $p.BaseType.Equals([Delegate])
            $p.GetInterfaces().Length
            $p.IsAssignableTo([Delegate])
            $p.IsAssignableTo([ICloneable])
            $p.GetGenericParameterConstraints()[0].Equals([Delegate])
            $r=[Runtime.CompilerServices.CallSite[string]].GetGenericTypeDefinition()
            $r.MakeGenericType($p).GetGenericArguments()[0].Equals($p)
            $d=$t.GetGenericTypeDefinition()
            $d.MakeGenericType([Action[int]]).GetGenericArguments()[0].Equals([Action[int]])
            $d.MakeGenericType([string])
        "#
            )),
            [
                Ok(Value::Boolean(true)),
                Ok(Value::Int32(2)),
                Ok(Value::Boolean(true)),
                Ok(Value::Boolean(true)),
                Ok(Value::Boolean(true)),
                Ok(Value::Boolean(true)),
                Ok(Value::Boolean(true)),
                Err("ArgumentException"),
            ]
        );
    }
}
